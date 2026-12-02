//! Distance field delle mesh, lato mondo principale: bake in background con
//! cache su disco ed elenco delle istanze da estrarre nel render world.
//!
//! Il bake parte la prima volta che una mesh compare in un mondo con almeno una
//! camera Patina. Il risultato si salva in
//! `%LOCALAPPDATA%\OxideEngine\patina-cache\<chiave>.psdf`, con la chiave dal
//! contenuto della mesh: la seconda volta si legge da disco.
//!
//! La specifica fa il bake all'import; qui avviene al primo uso perché
//! l'identità delle mesh nel glTF processato non è ancora esposta
//! dall'import. Vedi `docs/patina.md`.

use std::path::PathBuf;
use std::sync::Arc;

use bevy::asset::AssetId;
use bevy::camera::visibility::InheritedVisibility;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::RenderApp;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};

use super::core::mesh_sdf::{self, MeshSdf, MeshSdfSettings};
use super::settings::Patina;

/// Stato del distance field di ogni mesh vista finora.
#[derive(Resource, Default)]
pub struct MeshSdfLibrary {
    entries: HashMap<AssetId<Mesh>, Entry>,
    /// Cresce quando una mesh diventa pronta: il render world carica le nuove.
    pub revision: u64,
}

enum Entry {
    Baking(Task<Option<Arc<MeshSdf>>>),
    Ready(Arc<MeshSdf>),
    /// Mesh non adatta (niente triangoli, posizioni non disponibili).
    Unsupported,
}

impl MeshSdfLibrary {
    pub fn get(&self, id: AssetId<Mesh>) -> Option<&Arc<MeshSdf>> {
        match self.entries.get(&id) {
            Some(Entry::Ready(sdf)) => Some(sdf),
            _ => None,
        }
    }

    pub fn pending(&self) -> usize {
        self.entries.values().filter(|e| matches!(e, Entry::Baking(_))).count()
    }

    pub fn ready(&self) -> impl Iterator<Item = (AssetId<Mesh>, &Arc<MeshSdf>)> {
        self.entries.iter().filter_map(|(id, e)| match e {
            Entry::Ready(sdf) => Some((*id, sdf)),
            _ => None,
        })
    }
}

/// Le istanze con distance field, copiate nel render world ogni frame.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SdfSceneSnapshot {
    /// Le mesh pronte (condivise, nessuna copia dei dati).
    pub meshes: Vec<(AssetId<Mesh>, Arc<MeshSdf>)>,
    pub library_revision: u64,
    pub instances: Vec<SdfInstance>,
    /// Cambia quando le istanze o le loro trasformazioni cambiano.
    pub instances_revision: u64,
    /// Almeno una camera usa Patina.
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SdfInstance {
    pub mesh: AssetId<Mesh>,
    pub world_from_local: Mat4,
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<MeshSdfLibrary>()
        .init_resource::<SdfSceneSnapshot>()
        .add_systems(PostUpdate, (request_bakes, collect_bakes, snapshot).chain().after(TransformSystems::Propagate));
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("OxideEngine").join("patina-cache"))
}

fn mesh_triangles(mesh: &Mesh) -> Option<(Vec<[f32; 3]>, Vec<u32>)> {
    if mesh.primitive_topology() != PrimitiveTopology::TriangleList {
        return None;
    }
    let positions = match mesh.attribute(Mesh::ATTRIBUTE_POSITION)? {
        VertexAttributeValues::Float32x3(values) => values.clone(),
        _ => return None,
    };
    let indices: Vec<u32> = match mesh.indices() {
        Some(Indices::U16(i)) => i.iter().map(|&v| v as u32).collect(),
        Some(Indices::U32(i)) => i.clone(),
        None => (0..positions.len() as u32).collect(),
    };
    (indices.len() >= 3).then_some((positions, indices))
}

fn request_bakes(
    mut library: ResMut<MeshSdfLibrary>,
    meshes: Res<Assets<Mesh>>,
    instances: Query<&Mesh3d>,
    cameras: Query<(), With<Patina>>,
) {
    if cameras.is_empty() {
        return;
    }
    let pool = AsyncComputeTaskPool::get();
    for mesh3d in &instances {
        let id = mesh3d.id();
        if library.entries.contains_key(&id) {
            continue;
        }
        let Some(mesh) = meshes.get(id) else { continue };
        let Some((positions, indices)) = mesh_triangles(mesh) else {
            library.entries.insert(id, Entry::Unsupported);
            continue;
        };
        let task = pool.spawn(async move {
            let settings = MeshSdfSettings::default();
            let key = mesh_sdf::content_key(&positions, &indices, &settings);
            let path = cache_dir().map(|dir| dir.join(format!("{key:016x}.psdf")));
            if let Some(path) = &path
                && let Ok(bytes) = std::fs::read(path)
                && let Some(sdf) = MeshSdf::from_bytes(&bytes)
            {
                return Some(Arc::new(sdf));
            }
            let started = std::time::Instant::now();
            let sdf = mesh_sdf::bake(&positions, &indices, &settings)?;
            debug!(
                "patina: distance field di {} triangoli in {:.0} ms ({} brick)",
                indices.len() / 3,
                started.elapsed().as_secs_f64() * 1000.0,
                sdf.brick_count()
            );
            if let Some(path) = &path {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                // Scrittura atomica: un gioco chiuso a metà non lascia file rotti.
                let temp = path.with_extension("tmp");
                if std::fs::write(&temp, sdf.to_bytes()).is_ok() {
                    let _ = std::fs::rename(&temp, path);
                }
            }
            Some(Arc::new(sdf))
        });
        library.entries.insert(id, Entry::Baking(task));
    }
}

fn collect_bakes(mut library: ResMut<MeshSdfLibrary>) {
    let mut changed = false;
    for entry in library.entries.values_mut() {
        if let Entry::Baking(task) = entry
            && let Some(result) = block_on(future::poll_once(task))
        {
            *entry = match result {
                Some(sdf) => Entry::Ready(sdf),
                None => Entry::Unsupported,
            };
            changed = true;
        }
    }
    if changed {
        library.revision += 1;
    }
}

fn snapshot(
    library: Res<MeshSdfLibrary>,
    mut snapshot: ResMut<SdfSceneSnapshot>,
    cameras: Query<(), With<Patina>>,
    instances: Query<(&Mesh3d, &GlobalTransform, &InheritedVisibility)>,
) {
    snapshot.active = !cameras.is_empty();
    if snapshot.library_revision != library.revision {
        snapshot.meshes = library.ready().map(|(id, sdf)| (id, sdf.clone())).collect();
        snapshot.library_revision = library.revision;
    }
    let current: Vec<SdfInstance> = instances
        .iter()
        .filter(|(mesh, _, visibility)| visibility.get() && library.get(mesh.id()).is_some())
        .map(|(mesh, transform, _)| SdfInstance { mesh: mesh.id(), world_from_local: transform.to_matrix() })
        .collect();
    if current != snapshot.instances {
        snapshot.instances = current;
        snapshot.instances_revision += 1;
    }
}
