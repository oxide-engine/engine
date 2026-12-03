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
use std::sync::mpsc::{Receiver, TryRecvError};

use super::core::cards::{self, Card, CardSettings};
use super::core::chunks;
use rayon::prelude::*;
use super::core::mesh_sdf::{self, MeshSdf, MeshSdfSettings};
use super::settings::Patina;
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;
use bevy::ecs::system::SystemParam;

/// Stato del distance field di ogni mesh vista finora.
#[derive(Resource, Default)]
pub struct MeshSdfLibrary {
    entries: HashMap<AssetId<Mesh>, Entry>,
    /// Cresce quando una mesh diventa pronta: il render world carica le nuove.
    pub revision: u64,
}

/// Un pezzo di una mesh (o la mesh intera): distance field e card.
pub struct ChunkData {
    pub sdf: MeshSdf,
    pub cards: Vec<Card>,
}

impl ChunkData {
    /// Le distanze nei brick sono in voxel: basta cambiare le misure del volume.
    fn rescale(&mut self, factor: f32) {
        self.sdf.volume_min = self.sdf.volume_min.map(|x| x * factor);
        self.sdf.voxel_size *= factor;
        for card in &mut self.cards {
            card.center = card.center.map(|x| x * factor);
            card.extent = card.extent.map(|x| x * factor);
        }
    }
}

/// I dati di Patina di una mesh. Le mesh grandi sono divise in pezzi
/// (`core::chunks`), ognuno un oggetto di Patina; le piccole hanno un pezzo.
pub struct MeshData {
    pub chunks: Vec<ChunkData>,
}

impl MeshData {
    /// Le card di tutti i pezzi, nell'ordine in cui le tiene la surface cache.
    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.chunks.iter().flat_map(|c| c.cards.iter())
    }
}

enum Entry {
    Baking(std::sync::Mutex<Receiver<Option<Arc<MeshData>>>>),
    Ready(Arc<MeshData>),
    /// Mesh non adatta (niente triangoli, posizioni non disponibili).
    Unsupported,
}

impl MeshSdfLibrary {
    pub fn get(&self, id: AssetId<Mesh>) -> Option<&Arc<MeshData>> {
        match self.entries.get(&id) {
            Some(Entry::Ready(sdf)) => Some(sdf),
            _ => None,
        }
    }

    pub fn pending(&self) -> usize {
        self.entries.values().filter(|e| matches!(e, Entry::Baking(_))).count()
    }

    pub fn ready(&self) -> impl Iterator<Item = (AssetId<Mesh>, &Arc<MeshData>)> {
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
    pub meshes: Vec<(AssetId<Mesh>, Arc<MeshData>)>,
    pub library_revision: u64,
    pub instances: Vec<SdfInstance>,
    /// Cambia quando le istanze o le loro trasformazioni cambiano.
    pub instances_revision: u64,
    /// Almeno una camera usa Patina.
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SdfInstance {
    pub entity: Entity,
    pub mesh: AssetId<Mesh>,
    pub world_from_local: Mat4,
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<MeshSdfLibrary>()
        .init_resource::<SdfSceneSnapshot>()
        .add_systems(PostUpdate, (request_bakes, collect_bakes, snapshot).chain().after(TransformSystems::Propagate));
}

/// I materiali della scena, per sapere quali entità sono traslucide.
///
/// Le superfici traslucide (vetri, decal di sporco) non stanno nella scena della
/// GI: non scrivono il G-buffer, quindi le loro card restano vuote, e i raggi
/// che le colpiscono tornano neri. Su Sponza i decal di sporco coprono quasi
/// tutte le pareti e le rendevano nere.
#[derive(SystemParam)]
pub(super) struct SceneMaterials<'w, 's> {
    standard: Res<'w, Assets<StandardMaterial>>,
    custom: Option<Res<'w, Assets<CustomMaterial>>>,
    graph: Option<Res<'w, Assets<GraphMaterialAsset>>>,
    handles: Query<
        'w,
        's,
        (
            Option<&'static MeshMaterial3d<StandardMaterial>>,
            Option<&'static MeshMaterial3d<CustomMaterial>>,
            Option<&'static MeshMaterial3d<GraphMaterialAsset>>,
        ),
    >,
}

impl SceneMaterials<'_, '_> {
    /// `false` anche per i materiali non ancora caricati.
    pub(super) fn is_translucent(&self, entity: Entity) -> bool {
        let Ok((standard, custom, graph)) = self.handles.get(entity) else { return false };
        let mode = standard
            .and_then(|m| self.standard.get(m.id()).map(|m| m.alpha_mode))
            .or_else(|| custom.and_then(|m| self.custom.as_ref()?.get(m.id()).map(Material::alpha_mode)))
            .or_else(|| graph.and_then(|m| self.graph.as_ref()?.get(m.id()).map(Material::alpha_mode)));
        mode.is_some_and(translucent_mode)
    }
}

/// I modi che Bevy disegna nella passata dei traslucidi, senza G-buffer.
fn translucent_mode(mode: AlphaMode) -> bool {
    matches!(mode, AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply)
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

/// Quanto è grande in scena un'unità della mesh, quando è molto meno di un metro.
/// I modelli di Megascans sono in centimetri, con scala 0,01: presa in metri,
/// un'aloe diventava un edificio di 100 m e da sola riempiva gli atlas.
fn meters_per_unit(scales: impl Iterator<Item = Vec3>) -> f32 {
    let largest = scales.map(|scale| scale.abs().max_element()).fold(0.0, f32::max);
    if largest > 1e-6 && largest < 0.5 { largest } else { 1.0 }
}

fn request_bakes(
    mut library: ResMut<MeshSdfLibrary>,
    meshes: Res<Assets<Mesh>>,
    materials: Res<Assets<StandardMaterial>>,
    instances: Query<(Entity, &Mesh3d, Option<&MeshMaterial3d<StandardMaterial>>)>,
    transforms: Query<(&Mesh3d, &GlobalTransform)>,
    scene_materials: SceneMaterials,
    cameras: Query<(), With<Patina>>,
) {
    if cameras.is_empty() {
        return;
    }
    let mut pending: Vec<(AssetId<Mesh>, Vec<[f32; 3]>, Vec<u32>, bool)> = Vec::new();
    for (entity, mesh3d, material) in &instances {
        let id = mesh3d.id();
        if library.entries.contains_key(&id)
            || pending.iter().any(|(p, ..)| *p == id)
            || scene_materials.is_translucent(entity)
        {
            continue;
        }
        let Some(mesh) = meshes.get(id) else { continue };
        let Some((positions, indices)) = mesh_triangles(mesh) else {
            library.entries.insert(id, Entry::Unsupported);
            continue;
        };
        // Doppia faccia (vegetazione): solo le card esterne, come nella specifica.
        let two_sided = material
            .and_then(|m| materials.get(m.id()))
            .is_some_and(|m| m.double_sided || m.cull_mode.is_none());
        pending.push((id, positions, indices, two_sided));
    }
    // Prima le mesh piccole: le grandi non devono far aspettare tutta la scena.
    pending.sort_by_key(|(_, _, indices, _)| indices.len());
    for (id, positions, indices, two_sided) in pending {
        let unit = meters_per_unit(transforms.iter().filter(|(mesh, _)| mesh.id() == id).map(|(_, t)| t.scale()));
        let (sender, receiver) = std::sync::mpsc::channel();
        bake_pool().spawn(move || {
            let started = std::time::Instant::now();
            // Pezzi, voxel e card si decidono in metri, poi tornano nelle unità della mesh.
            let mut positions = positions;
            if unit != 1.0 {
                positions.iter_mut().flatten().for_each(|x| *x *= unit);
            }
            let parts = chunks::split(&positions, &indices);
            let baked: Option<Vec<ChunkData>> = parts
                .par_iter()
                .map(|part| bake_chunk(&part.positions, &part.indices, two_sided, parts.len() > 1))
                .collect();
            let result = baked.filter(|c| !c.is_empty()).map(|mut chunks| {
                if unit != 1.0 {
                    chunks.iter_mut().for_each(|chunk| chunk.rescale(1.0 / unit));
                }
                debug!(
                    "patina: {} triangoli, {} pezzi, {} brick, {} card in {:.0} ms",
                    indices.len() / 3,
                    chunks.len(),
                    chunks.iter().map(|c| c.sdf.brick_count()).sum::<usize>(),
                    chunks.iter().map(|c| c.cards.len()).sum::<usize>(),
                    started.elapsed().as_secs_f64() * 1000.0
                );
                Arc::new(MeshData { chunks })
            });
            let _ = sender.send(result);
        });
        library.entries.insert(id, Entry::Baking(std::sync::Mutex::new(receiver)));
    }
}

/// Distance field e card di un pezzo, dalla cache su disco o calcolati.
/// `split`: il pezzo viene da una mesh divisa. Quei pezzi sono densi (archi,
/// colonne e pareti insieme in 4 m): 12 card non bastano a coprirli e i punti
/// restano fuori dai box delle card, quindi ne prendono fino a 32.
fn bake_chunk(positions: &[[f32; 3]], indices: &[u32], two_sided: bool, split: bool) -> Option<ChunkData> {
    let sdf_settings = MeshSdfSettings::default();
    let max_cards = if split { cards::MAX_CARDS } else { cards::DEFAULT_MAX_CARDS };
    let card_settings = CardSettings { two_sided, max_cards };
    let key = mesh_sdf::content_key(positions, indices, &sdf_settings);
    let card_key = key ^ ((cards::FORMAT_VERSION as u64) << 48) ^ ((max_cards as u64) << 40) ^ ((two_sided as u64) << 63);
    let dir = cache_dir();
    let sdf_path = dir.as_ref().map(|dir| dir.join(format!("{key:016x}.psdf")));
    let card_path = dir.as_ref().map(|dir| dir.join(format!("{card_key:016x}.pcard")));
    let cached_sdf = sdf_path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| MeshSdf::from_bytes(&b));
    let cached_cards = card_path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| cards::from_bytes(&b));
    let sdf = match cached_sdf {
        Some(sdf) => sdf,
        None => {
            let sdf = mesh_sdf::bake(positions, indices, &sdf_settings)?;
            write_cache(sdf_path.as_deref(), &sdf.to_bytes());
            sdf
        }
    };
    let cards = match cached_cards {
        Some(cards) => cards,
        None => {
            let cards = cards::generate(positions, indices, &card_settings).unwrap_or_default();
            write_cache(card_path.as_deref(), &cards::to_bytes(&cards));
            cards
        }
    };
    Some(ChunkData { sdf, cards })
}

/// Scrittura atomica nella cache: un gioco chiuso a metà non lascia file rotti.
fn write_cache(path: Option<&std::path::Path>, bytes: &[u8]) {
    let Some(path) = path else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let temp = path.with_extension("tmp");
    if std::fs::write(&temp, bytes).is_ok() {
        let _ = std::fs::rename(&temp, path);
    }
}

/// Pool di thread dei bake: separato da quelli di Bevy, che servono al frame
/// (compreso il completamento asincrono degli screenshot) e alla fisica. Metà
/// dei core, almeno 2.
fn bake_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).max(2);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("patina-bake-{i}"))
            .build()
            .expect("pool dei bake di Patina")
    })
}

fn collect_bakes(mut library: ResMut<MeshSdfLibrary>) {
    let mut changed = false;
    for entry in library.entries.values_mut() {
        let Entry::Baking(receiver) = entry else { continue };
        let result = receiver.get_mut().map(|r| r.try_recv()).unwrap_or(Err(TryRecvError::Disconnected));
        *entry = match result {
            Ok(Some(data)) => Entry::Ready(data),
            Ok(None) | Err(TryRecvError::Disconnected) => Entry::Unsupported,
            Err(TryRecvError::Empty) => continue,
        };
        changed = true;
    }
    if changed {
        library.revision += 1;
    }
}

fn snapshot(
    library: Res<MeshSdfLibrary>,
    mut snapshot: ResMut<SdfSceneSnapshot>,
    cameras: Query<(), With<Patina>>,
    // Le mesh interne del renderer (anteprima dei materiali) non sono scena.
    instances: Query<(Entity, &Mesh3d, &GlobalTransform, &InheritedVisibility), Without<crate::settings::RenderInternal>>,
    scene_materials: SceneMaterials,
) {
    snapshot.active = !cameras.is_empty();
    if snapshot.library_revision != library.revision {
        snapshot.meshes = library.ready().map(|(id, sdf)| (id, sdf.clone())).collect();
        snapshot.library_revision = library.revision;
    }
    let mut current: Vec<SdfInstance> = instances
        .iter()
        .filter(|(entity, mesh, _, visibility)| {
            visibility.get() && library.get(mesh.id()).is_some() && !scene_materials.is_translucent(*entity)
        })
        .map(|(entity, mesh, transform, _)| SdfInstance { entity, mesh: mesh.id(), world_from_local: transform.to_matrix() })
        .collect();
    // Ordine stabile: l'ordine della query cambia quando un'entità cambia
    // archetipo (per esempio per il RenderLayers delle catture), e non deve
    // sembrare una scena nuova.
    current.sort_unstable_by_key(|instance| instance.entity);
    if current != snapshot.instances {
        snapshot.instances = current;
        snapshot.instances_revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shrunk_meshes_are_measured_in_the_scene() {
        assert_eq!(meters_per_unit([Vec3::splat(0.01), Vec3::splat(0.02)].into_iter()), 0.02);
        assert_eq!(meters_per_unit([Vec3::splat(0.01), Vec3::ONE].into_iter()), 1.0);
        assert_eq!(meters_per_unit([Vec3::new(30.0, 6.0, 30.0)].into_iter()), 1.0);
        assert_eq!(meters_per_unit(std::iter::empty()), 1.0);
    }

    #[test]
    fn rescaled_chunks_keep_their_distances() {
        let p = [[-0.5, 0.0, -0.5], [0.5, 0.0, -0.5], [0.5, 0.0, 0.5], [-0.5, 0.0, 0.5]];
        let sdf = mesh_sdf::bake(&p, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
        let near = sdf.sample([0.1, 0.1, 0.1]);
        let mut chunk = ChunkData { sdf, cards: Vec::new() };
        chunk.rescale(100.0);
        assert!((chunk.sdf.sample([10.0, 10.0, 10.0]) - 100.0 * near).abs() < 0.5);
    }

    #[test]
    fn only_blended_materials_leave_the_gi_scene() {
        for mode in [AlphaMode::Blend, AlphaMode::Premultiplied, AlphaMode::Add, AlphaMode::Multiply] {
            assert!(translucent_mode(mode), "{mode:?}");
        }
        // La vegetazione ritagliata scrive il G-buffer: resta nella scena.
        for mode in [AlphaMode::Opaque, AlphaMode::Mask(0.5), AlphaMode::AlphaToCoverage] {
            assert!(!translucent_mode(mode), "{mode:?}");
        }
    }
}
