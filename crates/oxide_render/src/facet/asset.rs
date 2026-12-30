//! Facet asset: the `.facet` file (the streaming pages stay in the
//! `.facet_pages` and are read in ranges when needed) and the component
//! that draws it.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::core::format::{FacetFile, FormatError, MeshData, verify_page};

/// Range reading of the asset files: provided by whoever knows the
/// project (the runtime, from the processed folder or from the `.oxpak`).
pub trait FacetPageReader: Send + Sync + 'static {
    /// `len` bytes from byte `offset` of the file with logical path `path`.
    fn read_range(&self, path: &str, offset: u64, len: u64) -> std::io::Result<Vec<u8>>;
}

/// The range reader to use for the streaming pages. Without it, the
/// `.facet_pages` is loaded whole into memory.
#[derive(Resource, Clone)]
pub struct FacetPageSource(pub Arc<dyn FacetPageReader>);

/// Where the streaming pages come from.
#[derive(Clone)]
pub enum PageData {
    /// All in memory.
    Memory(Arc<Vec<u8>>),
    /// Read in ranges from the file `path` when needed.
    File { reader: Arc<dyn FacetPageReader>, path: String },
}

/// A loaded `.facet` file.
#[derive(Asset, TypePath, Clone)]
pub struct FacetAsset {
    pub meshes: Vec<Arc<MeshData>>,
    pub pages: PageData,
}

impl FacetAsset {
    pub fn new(meshes: Vec<Arc<MeshData>>, pages: PageData) -> Self {
        Self { meshes, pages }
    }

    /// With the streaming pages in memory (for assets built at runtime).
    pub fn in_memory(meshes: Vec<Arc<MeshData>>, streaming: Vec<u8>) -> Self {
        Self::new(meshes, PageData::Memory(Arc::new(streaming)))
    }

    pub fn mesh_index(&self, name: &str) -> Option<u32> {
        self.meshes.iter().position(|m| m.name == name).map(|i| i as u32)
    }

    /// In a browser nobody can build virtualized geometry, nor draw it: the mesh stays as it is.
    #[cfg(target_arch = "wasm32")]
    pub fn from_mesh(_: &Mesh, _: bool) -> Option<Self> {
        None
    }

    /// The virtualized geometry of a mesh that does not have it from the import. It takes a
    /// while: not in a frame. `solid`: it is the skin of something, as the import takes it from
    /// a material that is not double sided, and a piece that goes leaves a hole
    /// ([`SourceMesh::solid`](super::core::dag::SourceMesh::solid)); leaves and grass are not.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_mesh(mesh: &Mesh, solid: bool) -> Option<Self> {
        use super::core::{dag, encode, hierarchy};
        use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues as Values};
        if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
            return None;
        }
        let positions: Vec<[f32; 3]> = mesh.attribute(Mesh::ATTRIBUTE_POSITION)?.as_float3()?.to_vec();
        let normals = mesh.attribute(Mesh::ATTRIBUTE_NORMAL).and_then(|v| v.as_float3()).map(<[_]>::to_vec).unwrap_or_default();
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(Values::Float32x2(uvs)) => uvs.clone(),
            _ => Vec::new(),
        };
        let colors = match mesh.attribute(Mesh::ATTRIBUTE_COLOR) {
            Some(Values::Float32x4(colors)) if colors.iter().flatten().any(|&v| v < 0.999) => colors.clone(),
            _ => Vec::new(),
        };
        let indices: Vec<u32> = match mesh.indices() {
            Some(Indices::U16(i)) => i.iter().map(|&i| i as u32).collect(),
            Some(Indices::U32(i)) => i.clone(),
            None => (0..positions.len() as u32).collect(),
        };
        let indices = indices.chunks_exact(3).filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2]).flatten().copied().collect();
        let mut source = dag::SourceMesh { positions, normals, uvs, colors, indices, detail_floor: 0.0, solid };
        source.validate().ok()?;
        if source.normals.is_empty() {
            source.normals = dag::smooth_normals(&source.positions, &source.indices);
        }
        let dag = dag::build(&mut source);
        let hierarchy = hierarchy::build(&dag);
        let precision = encode::effective_precision(&source, encode::DEFAULT_POSITION_PRECISION);
        let encoded = encode::encode("mesh", &source, &dag, &hierarchy, precision);
        Some(Self::in_memory(vec![Arc::new(encoded.mesh)], encoded.streaming))
    }

    /// Fallback mesh of the mesh `mesh` (DAG cut of at most ~1/16 of the
    /// triangles) as a Bevy `Mesh`: for ray tracing, distance fields,
    /// capture of the GI cards or approximate collisions.
    pub fn fallback_mesh(&self, mesh: u32) -> Mesh {
        use bevy::asset::RenderAssetUsages;
        use bevy::mesh::{Indices, PrimitiveTopology};
        let f = &self.meshes[mesh as usize].fallback;
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, f.positions.clone())
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, f.normals.clone())
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, f.uvs.clone())
            .with_inserted_indices(Indices::U32(f.indices.clone()))
    }

    /// Words of a page: the roots and the pages in memory without copies,
    /// those on file read (and verified) now.
    pub fn page_words(&self, mesh: u32, page: u32) -> std::io::Result<Cow<'_, [u32]>> {
        let m = &self.meshes[mesh as usize];
        let entry = &m.pages[page as usize];
        if entry.root == 1 {
            return Ok(Cow::Borrowed(&m.root_page_data[page as usize]));
        }
        match &self.pages {
            PageData::Memory(bytes) => Ok(Cow::Borrowed(bytemuck::cast_slice(
                &bytes[entry.offset as usize..(entry.offset + entry.bytes as u64) as usize],
            ))),
            PageData::File { reader, path } => {
                let bytes = reader.read_range(path, entry.offset, entry.bytes as u64)?;
                let words: Vec<u32> =
                    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                verify_page(&words, entry.clusters).map_err(std::io::Error::other)?;
                Ok(Cow::Owned(words))
            }
        }
    }
}

/// Draws the mesh `mesh` (index in the file) of a Facet asset.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
#[require(Transform, Visibility)]
pub struct FacetMesh3d {
    pub asset: Handle<FacetAsset>,
    pub mesh: u32,
}

#[derive(Default, TypePath)]
pub struct FacetLoader {
    pub(crate) reader: Option<Arc<dyn FacetPageReader>>,
}

#[derive(Debug, thiserror::Error)]
pub enum FacetLoadError {
    #[error("cannot read the file: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot read the pages: {0}")]
    Pages(#[from] bevy::asset::ReadAssetBytesError),
    #[error("{0}")]
    Format(#[from] FormatError),
    #[error("the streaming pages have {found} bytes, the .facet says {expected}")]
    PagesSize { found: u64, expected: u64 },
}

impl AssetLoader for FacetLoader {
    type Asset = FacetAsset;
    type Settings = ();
    type Error = FacetLoadError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<FacetAsset, FacetLoadError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let (meshes, streaming_bytes) = FacetFile::read_meta(&bytes)?;
        let meshes: Vec<Arc<MeshData>> = meshes.into_iter().map(Arc::new).collect();
        let pages_path = format!("{}_pages", load_context.path().path().to_string_lossy().replace('\\', "/"));
        let asset = match &self.reader {
            // Streaming from file: we only check that the file is long
            // enough; each page is verified when it is read.
            Some(reader) => {
                if streaming_bytes > 0 {
                    reader.read_range(&pages_path, streaming_bytes - 1, 1)?;
                }
                FacetAsset::new(meshes, PageData::File { reader: reader.clone(), path: pages_path })
            }
            None => {
                let streaming = load_context.read_asset_bytes(pages_path).await?;
                if streaming.len() as u64 != streaming_bytes {
                    return Err(FacetLoadError::PagesSize { found: streaming.len() as u64, expected: streaming_bytes });
                }
                FacetAsset::in_memory(meshes, streaming)
            }
        };
        // No page with misplaced offsets must reach the GPU.
        for (m, mesh) in asset.meshes.iter().enumerate() {
            for (p, entry) in mesh.pages.iter().enumerate() {
                if entry.root == 1 || matches!(asset.pages, PageData::Memory(_)) {
                    verify_page(&asset.page_words(m as u32, p as u32)?, entry.clusters)?;
                }
            }
        }
        Ok(asset)
    }

    fn extensions(&self) -> &[&str] {
        &["facet"]
    }
}

/// glTFs (logical paths) that have the virtualized geometry next to them: whoever
/// knows the manifest (the runtime) fills it in. Their primitives are
/// drawn by Facet instead of the normal mesh.
#[derive(Resource, Default, Clone, Debug)]
pub struct FacetSources(pub HashSet<String>);

impl FacetAsset {
    /// The vertices and the triangles of a mesh at full detail. It reads all its pages:
    /// from the disk, those that stream.
    pub fn leaves(&self, mesh: u32) -> std::io::Result<super::core::leaves::Leaves> {
        super::core::leaves::read(&self.meshes[mesh as usize], |page| self.page_words(mesh, page))
    }
}

impl FacetSources {
    /// True when `mesh` is a primitive of one of these glTFs.
    fn has_mesh(&self, mesh: &Handle<Mesh>) -> bool {
        let Some(path) = mesh.path() else { return false };
        if path.label().is_none() {
            return false;
        }
        let source = path.path().to_string_lossy().replace('\\', "/");
        self.0.contains(logical_path(&source))
    }
}

/// Whether Facet draws in this game, and which models. Everybody who treats a mesh in
/// another way because Facet will take its place asks here.
#[derive(SystemParam)]
pub struct FacetUse<'w> {
    sources: Option<Res<'w, FacetSources>>,
    /// Not there on a dedicated server, which has no graphics card to ask.
    support: Option<Res<'w, super::FacetSupport>>,
}

impl FacetUse<'_> {
    /// No on a graphics card without what Facet needs, and with `--facet-off`: then
    /// everything is drawn as normal meshes.
    pub fn is_on(&self) -> bool {
        !facet_off() && self.support.as_ref().is_none_or(|support| support.supported())
    }

    /// Whether the model at this logical path is drawn by Facet.
    pub fn draws(&self, path: &str) -> bool {
        self.is_on() && self.sources.as_ref().is_some_and(|sources| sources.0.contains(path))
    }

    /// Where Facet does not draw: the file with the light version of `mesh`
    /// ([`FacetAsset::fallback_mesh`]) and the name of the mesh in it.
    pub fn light_version(&self, mesh: &Handle<Mesh>) -> Option<(String, String)> {
        let has_one = !self.is_on() && self.sources.as_ref().is_some_and(|sources| sources.has_mesh(mesh));
        let path = mesh.path().filter(|_| has_one)?;
        Some((format!("{}.facet", path.path().to_string_lossy().replace('\\', "/")), path.label()?.to_owned()))
    }

    /// True when `mesh` is a glTF primitive that [`replace_gltf_meshes`] is about to
    /// swap for a [`FacetMesh3d`] (or fallback mesh under `--facet-fallback`).
    ///
    /// Patina uses this to skip building transient full-resolution SDFs and RT BLASes
    /// during the brief window between glTF load and Facet replacement.
    pub fn will_replace(&self, mesh: &Handle<Mesh>) -> bool {
        self.is_on() && self.sources.as_ref().is_some_and(|sources| !sources.0.is_empty() && sources.has_mesh(mesh))
    }
}

fn facet_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| std::env::args().any(|a| a == "--facet-off"))
}

/// `@3/rocks/boulder.glb` → `rocks/boulder.glb`. The runtime loads an asset
/// reloaded from disk with its version in front of the path; [`FacetSources`]
/// holds logical paths.
fn logical_path(path: &str) -> &str {
    path.strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .filter(|(version, _)| !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
        .map_or(path, |(_, rest)| rest)
}

/// Replacements waiting for the `.facet` to be loaded.
#[derive(Resource, Default)]
pub(crate) struct PendingReplacements {
    assets: HashMap<String, Handle<FacetAsset>>,
    waiting: Vec<(Entity, Handle<FacetAsset>, String, AssetId<Mesh>)>,
}

/// On a glTF primitive with a Facet version that stays a [`Mesh3d`]: its material is one
/// that Facet does not draw, or the file could not be read.
#[derive(Component, Clone, Copy, Debug)]
pub struct StaysMesh;

/// Whether a primitive with a graph material can enter Facet.
enum GraphCheck {
    /// No graph, or one that Facet draws.
    Facet,
    /// The graph is still compiling.
    Wait,
    /// A graph that Facet does not draw (translucent): it stays a normal mesh.
    Regular,
}

/// When a glTF primitive has its Facet version, it replaces `Mesh3d`
/// with [`FacetMesh3d`]. The material stays. With a graph material we
/// wait for the graph to be compiled: it enters Facet if it is opaque or Masked,
/// even with World Position Offset (with an error it takes the error
/// material, which Facet draws).
#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_gltf_meshes(
    mut commands: Commands,
    facet: FacetUse,
    added: Query<(Entity, &Mesh3d), Added<Mesh3d>>,
    graph_materials: Query<(
        &crate::material_graph::GraphMaterial,
        Option<&MeshMaterial3d<crate::material_graph::GraphMaterialAsset>>,
    )>,
    graph_assets: Option<Res<Assets<crate::material_graph::GraphMaterialAsset>>>,
    graph_state: Option<Res<crate::material_graph::GraphMaterials>>,
    users: Query<&Mesh3d>,
    asset_server: Res<AssetServer>,
    assets: Res<Assets<FacetAsset>>,
    mut pending: ResMut<PendingReplacements>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let fallback = std::env::args().any(|a| a == "--facet-fallback");
    let check = |entity: Entity| -> GraphCheck {
        let Ok((source, material)) = graph_materials.get(entity) else { return GraphCheck::Facet };
        if let Some(material) = material {
            return match graph_assets.as_ref().and_then(|a| a.get(material.id())) {
                Some(asset) if asset.extension.facet_shader.is_some() => GraphCheck::Facet,
                Some(_) => GraphCheck::Regular,
                None => GraphCheck::Wait,
            };
        }
        match graph_state.as_ref().and_then(|s| s.status(&source.material)) {
            Some(status) if status.state == crate::material_graph::MaterialState::Failed => GraphCheck::Facet,
            _ => GraphCheck::Wait,
        }
    };
    for (entity, mesh) in &added {
        if !facet.will_replace(&mesh.0) {
            continue;
        }
        let Some(path) = mesh.0.path() else { continue };
        let Some(label) = path.label() else { continue };
        // The path may carry the version of a reload (`@1/rocks/boulder.glb`): the
        // lookup uses the logical path, the load keeps the version so the
        // `.facet` comes fresh from disk too.
        let source = path.path().to_string_lossy().replace('\\', "/");
        let handle = pending
            .assets
            .entry(source.clone())
            .or_insert_with(|| asset_server.load(format!("{source}.facet")))
            .clone();
        pending.waiting.push((entity, handle, label.to_owned(), mesh.0.id()));
    }
    let mut still_waiting = Vec::new();
    // How many entities still use each mesh: the original is removed from
    // memory only when the last one has moved to Facet (one with a graph that
    // Facet does not draw keeps it).
    let mut remaining: Option<HashMap<AssetId<Mesh>, usize>> = None;
    for (entity, handle, label, original) in std::mem::take(&mut pending.waiting) {
        match assets.get(&handle) {
            Some(asset) => {
                match check(entity) {
                    GraphCheck::Facet => {}
                    GraphCheck::Wait => {
                        still_waiting.push((entity, handle, label, original));
                        continue;
                    }
                    GraphCheck::Regular => {
                        info!("Facet: {label} has a graph material that Facet cannot draw (translucent): it stays a regular mesh");
                        commands.entity(entity).try_insert(StaysMesh);
                        continue;
                    }
                }
                let Some(mesh) = asset.mesh_index(&label) else {
                    // The import left it out: a face that changes expression, a line.
                    commands.entity(entity).try_insert(StaysMesh);
                    continue;
                };
                if let Ok(mut e) = commands.get_entity(entity) {
                    if fallback {
                        // `--facet-fallback`: the fallback mesh in place of the original,
                        // to see it (and compare it with Facet).
                        e.insert(Mesh3d(meshes.add(asset.fallback_mesh(mesh))));
                    } else {
                        e.remove::<Mesh3d>().insert(FacetMesh3d { asset: handle, mesh });
                        // The original mesh is no longer needed: no copy in RAM or on the GPU.
                        // The other entities with the same primitive are replaced in the
                        // same way (the lookup uses the path, not the data).
                        let counts = remaining.get_or_insert_with(|| {
                            let mut counts = HashMap::new();
                            for mesh in &users {
                                *counts.entry(mesh.id()).or_insert(0usize) += 1;
                            }
                            counts
                        });
                        let count = counts.entry(original).or_insert(1);
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            meshes.remove(original);
                        }
                    }
                }
            }
            None if asset_server.load_state(&handle).is_failed() => {
                warn!("Facet: loading failed, keeping the regular mesh");
                commands.entity(entity).try_insert(StaysMesh);
            }
            None => still_waiting.push((entity, handle, label, original)),
        }
    }
    pending.waiting = still_waiting;
}

#[cfg(test)]
mod tests {
    use super::logical_path;

    #[test]
    fn a_reloaded_path_is_found_by_its_logical_path() {
        assert_eq!(logical_path("@1/models/rock.glb"), "models/rock.glb");
        assert_eq!(logical_path("@12/a/b.gltf"), "a/b.gltf");
        assert_eq!(logical_path("models/rock.glb"), "models/rock.glb");
        assert_eq!(logical_path("@x/models/rock.glb"), "@x/models/rock.glb");
        assert_eq!(logical_path("@/models/rock.glb"), "@/models/rock.glb");
    }

    #[test]
    fn will_replace_matches_labeled_gltf_primitives_only() {
        let mut sources = super::FacetSources::default();
        sources.0.insert("models/rock.glb".into());
        assert!(!sources.has_mesh(&bevy::asset::Handle::default()));
    }

    #[test]
    fn a_card_without_the_features_keeps_the_normal_meshes() {
        use super::super::{FacetPlugin, FacetSupport};
        use super::*;
        use bevy::render::settings::WgpuFeatures;
        let mut app = App::new();
        app.add_plugins((bevy::app::TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<FacetAsset>()
            .init_resource::<PendingReplacements>()
            .insert_resource(FacetSources(HashSet::from(["models/rock.glb".to_owned()])))
            .add_systems(Update, replace_gltf_meshes);
        let mesh: Handle<Mesh> = app.world().resource::<AssetServer>().load("models/rock.glb#Mesh0/Primitive0");
        let other: Handle<Mesh> = app.world().resource::<AssetServer>().load("models/tree.glb#Mesh0/Primitive0");
        let card = |missing| FacetSupport {
            adapter: String::new(),
            missing,
            max_buffer_size: 0,
            max_storage_buffer_binding_size: 0,
            max_compute_workgroups_per_dimension: 0,
            max_binding_array_elements: super::super::material::MAX_ALPHA_TEXTURES,
        };
        // Its asset is on its way for the whole test: the files are not there, and one that cannot
        // be read is not waited for.
        let coming = app.world().resource::<Assets<FacetAsset>>().reserve_handle();
        app.world_mut().resource_mut::<PendingReplacements>().assets.insert("models/rock.glb".to_owned(), coming);
        let cases = [
            (Some(card(WgpuFeatures::TEXTURE_INT64_ATOMIC)), 0),
            (Some(FacetSupport { max_binding_array_elements: 0, ..card(WgpuFeatures::empty()) }), 0),
            (Some(card(WgpuFeatures::empty())), 1),
            // A dedicated server.
            (None, 1),
        ];
        assert!(!FacetPlugin::required_features().is_empty());
        for (support, waiting) in cases {
            app.world_mut().remove_resource::<FacetSupport>();
            if let Some(support) = support {
                app.insert_resource(support);
            }
            app.world_mut().resource_mut::<PendingReplacements>().waiting.clear();
            app.world_mut().spawn(Mesh3d(mesh.clone()));
            app.world_mut().spawn(Mesh3d(other.clone()));
            app.update();
            assert_eq!(app.world().resource::<PendingReplacements>().waiting.len(), waiting);
        }
    }
}
