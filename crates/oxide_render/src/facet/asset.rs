//! Asset di Facet: il file `.facet` (con le pagine del `.facet_pages`) e il
//! componente che lo disegna.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;

use super::core::format::{FacetFile, FormatError, MeshData, verify_page};

/// Un file `.facet` caricato, con tutte le pagine in memoria (lo streaming
/// arriverà con la fase M8).
#[derive(Asset, TypePath, Clone)]
pub struct FacetAsset {
    pub meshes: Vec<Arc<MeshData>>,
    pub streaming: Arc<Vec<u8>>,
}

impl FacetAsset {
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

    /// Parole di una pagina (radice o di streaming).
    pub fn page_words(&self, mesh: u32, page: u32) -> &[u32] {
        let m = &self.meshes[mesh as usize];
        let entry = &m.pages[page as usize];
        if entry.root == 1 {
            &m.root_page_data[page as usize]
        } else {
            bytemuck::cast_slice(&self.streaming[entry.offset as usize..(entry.offset + entry.bytes as u64) as usize])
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
pub struct FacetLoader;

#[derive(Debug, thiserror::Error)]
pub enum FacetLoadError {
    #[error("lettura: {0}")]
    Io(#[from] std::io::Error),
    #[error("lettura delle pagine: {0}")]
    Pages(#[from] bevy::asset::ReadAssetBytesError),
    #[error("{0}")]
    Format(#[from] FormatError),
    #[error("le pagine di streaming hanno {found} byte, il .facet ne indica {expected}")]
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
        let pages_path = format!("{}_pages", load_context.path().path().to_string_lossy().replace('\\', "/"));
        let streaming = load_context.read_asset_bytes(pages_path).await?;
        if streaming.len() as u64 != streaming_bytes {
            return Err(FacetLoadError::PagesSize { found: streaming.len() as u64, expected: streaming_bytes });
        }
        let asset = FacetAsset { meshes: meshes.into_iter().map(Arc::new).collect(), streaming: Arc::new(streaming) };
        // Nessuna pagina con offset fuori posto deve arrivare alla GPU.
        for (m, mesh) in asset.meshes.iter().enumerate() {
            for (p, entry) in mesh.pages.iter().enumerate() {
                verify_page(asset.page_words(m as u32, p as u32), entry.clusters)?;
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
    waiting: Vec<(Entity, Handle<FacetAsset>, String)>,
}

/// Quando una primitiva glTF ha la sua versione Facet, sostituisce `Mesh3d`
/// con [`FacetMesh3d`]. Il materiale resta.
pub(crate) fn replace_gltf_meshes(
    mut commands: Commands,
    sources: Option<Res<FacetSources>>,
    added: Query<(Entity, &Mesh3d), Added<Mesh3d>>,
    asset_server: Res<AssetServer>,
    assets: Res<Assets<FacetAsset>>,
    mut pending: ResMut<PendingReplacements>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    // `--facet-off`: mesh normali anche dove c'è Facet, per confrontare.
    let off = std::env::args().any(|a| a == "--facet-off");
    let fallback = std::env::args().any(|a| a == "--facet-fallback");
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
            pending.waiting.push((entity, handle, label.to_owned()));
        }
    }
    let mut still_waiting = Vec::new();
    for (entity, handle, label) in pending.waiting.drain(..) {
        match assets.get(&handle) {
            Some(asset) => {
                if let Some(mesh) = asset.mesh_index(&label)
                    && let Ok(mut e) = commands.get_entity(entity)
                {
                    if fallback {
                        // `--facet-fallback`: la mesh di ripiego al posto dell'originale,
                        // per vederla (e confrontarla con Facet).
                        e.insert(Mesh3d(meshes.add(asset.fallback_mesh(mesh))));
                    } else {
                        e.remove::<Mesh3d>().insert(FacetMesh3d { asset: handle, mesh });
                    }
                }
            }
            None if asset_server.load_state(&handle).is_failed() => {
                warn!("Facet: caricamento fallito, resta la mesh normale");
            }
            None => still_waiting.push((entity, handle, label)),
        }
    }
    pending.waiting = still_waiting;
}
