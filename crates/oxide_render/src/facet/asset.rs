//! Asset di Facet: il file `.facet` (le pagine di streaming restano nel
//! `.facet_pages` e si leggono a intervalli quando servono) e il componente
//! che lo disegna.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;

use super::core::format::{FacetFile, FormatError, MeshData, verify_page};

/// Lettura a intervalli dei file degli asset: la fornisce chi conosce il
/// progetto (il runtime, dalla cartella dei processati o dall'`.oxpak`).
pub trait FacetPageReader: Send + Sync + 'static {
    /// `len` byte dal byte `offset` del file con percorso logico `path`.
    fn read_range(&self, path: &str, offset: u64, len: u64) -> std::io::Result<Vec<u8>>;
}

/// Il lettore a intervalli da usare per le pagine di streaming. Senza, il
/// `.facet_pages` si carica intero in memoria.
#[derive(Resource, Clone)]
pub struct FacetPageSource(pub Arc<dyn FacetPageReader>);

/// Da dove arrivano le pagine di streaming.
#[derive(Clone)]
pub enum PageData {
    /// Tutte in memoria.
    Memory(Arc<Vec<u8>>),
    /// Lette a intervalli dal file `path` quando servono.
    File { reader: Arc<dyn FacetPageReader>, path: String },
}

/// Un file `.facet` caricato.
#[derive(Asset, TypePath, Clone)]
pub struct FacetAsset {
    pub meshes: Vec<Arc<MeshData>>,
    pub pages: PageData,
}

impl FacetAsset {
    pub fn new(meshes: Vec<Arc<MeshData>>, pages: PageData) -> Self {
        Self { meshes, pages }
    }

    /// Con le pagine di streaming in memoria (per asset costruiti a runtime).
    pub fn in_memory(meshes: Vec<Arc<MeshData>>, streaming: Vec<u8>) -> Self {
        Self::new(meshes, PageData::Memory(Arc::new(streaming)))
    }

    pub fn mesh_index(&self, name: &str) -> Option<u32> {
        self.meshes.iter().position(|m| m.name == name).map(|i| i as u32)
    }

    /// Mesh di ripiego della mesh `mesh` (taglio del DAG da al più ~1/16 dei
    /// triangoli) come `Mesh` di Bevy: per ray tracing, campi di distanza,
    /// cattura delle card della GI o collisioni approssimate.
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

    /// Parole di una pagina: le radici e le pagine in memoria senza copie,
    /// quelle su file lette (e verificate) ora.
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

/// Disegna la mesh `mesh` (indice nel file) di un asset Facet.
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
            // Streaming da file: si controlla solo che il file sia lungo
            // abbastanza; ogni pagina si verifica quando la si legge.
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
        // Nessuna pagina con offset fuori posto deve arrivare alla GPU.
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

/// glTF (percorsi logici) che hanno la geometria virtualizzata accanto: chi
/// conosce il manifest (il runtime) la riempie. Le loro primitive vengono
/// disegnate da Facet al posto della mesh normale.
#[derive(Resource, Default, Clone, Debug)]
pub struct FacetSources(pub HashSet<String>);

/// Sostituzioni in attesa che il `.facet` sia caricato.
#[derive(Resource, Default)]
pub(crate) struct PendingReplacements {
    assets: HashMap<String, Handle<FacetAsset>>,
    waiting: Vec<(Entity, Handle<FacetAsset>, String, AssetId<Mesh>)>,
}

/// Se una primitiva con un materiale a grafo può entrare in Facet.
enum GraphCheck {
    /// Nessun grafo, o uno che Facet disegna.
    Facet,
    /// Il grafo si sta ancora compilando.
    Wait,
    /// Un grafo che Facet non disegna (mascherato, trasparente, con World
    /// Position Offset): resta una mesh normale.
    Regular,
}

/// Quando una primitiva glTF ha la sua versione Facet, sostituisce `Mesh3d`
/// con [`FacetMesh3d`]. Il materiale resta. Con un materiale a grafo si
/// aspetta che il grafo sia compilato: entra in Facet se è opaco e senza
/// World Position Offset (con un errore prende il materiale d'errore, che
/// Facet disegna).
#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_gltf_meshes(
    mut commands: Commands,
    sources: Option<Res<FacetSources>>,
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
    // `--facet-off`: mesh normali anche dove c'è Facet, per confrontare.
    let off = std::env::args().any(|a| a == "--facet-off");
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
    if let Some(sources) = sources.filter(|s| !s.0.is_empty() && !off) {
        for (entity, mesh) in &added {
            let Some(path) = mesh.0.path() else { continue };
            let Some(label) = path.label() else { continue };
            let source = path.path().to_string_lossy().replace('\\', "/");
            if !sources.0.contains(&source) {
                continue;
            }
            let handle = pending
                .assets
                .entry(source.clone())
                .or_insert_with(|| asset_server.load(format!("{source}.facet")))
                .clone();
            pending.waiting.push((entity, handle, label.to_owned(), mesh.0.id()));
        }
    }
    let mut still_waiting = Vec::new();
    // Quante entità usano ancora ogni mesh: l'originale si toglie dalla
    // memoria solo quando l'ultima è passata a Facet (una con un grafo che
    // Facet non disegna la tiene).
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
                        info!("Facet: {label} has a graph material that Facet cannot draw (masked, translucent or with World Position Offset): it stays a regular mesh");
                        continue;
                    }
                }
                if let Some(mesh) = asset.mesh_index(&label)
                    && let Ok(mut e) = commands.get_entity(entity)
                {
                    if fallback {
                        // `--facet-fallback`: la mesh di ripiego al posto dell'originale,
                        // per vederla (e confrontarla con Facet).
                        e.insert(Mesh3d(meshes.add(asset.fallback_mesh(mesh))));
                    } else {
                        e.remove::<Mesh3d>().insert(FacetMesh3d { asset: handle, mesh });
                        // La mesh originale non serve più: niente copia in RAM né in GPU.
                        // Le altre entità con la stessa primitiva vengono sostituite allo
                        // stesso modo (la ricerca usa il percorso, non i dati).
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
            }
            None => still_waiting.push((entity, handle, label, original)),
        }
    }
    pending.waiting = still_waiting;
}
