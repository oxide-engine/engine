//! Distance field of the meshes, main world side: background bake with
//! disk cache and list of the instances to extract into the render world.
//!
//! The bake starts the first time a mesh appears in a world with at least one
//! Patina camera. The result is saved in
//! `%LOCALAPPDATA%\OxideEngine\patina-cache\<key>.psdf`, with the key taken from the
//! contents of the mesh: the second time it is read from disk.
//!
//! The specification bakes at import; here it happens on first use because
//! the identity of the meshes in the processed glTF is not yet exposed
//! by the import. See `docs/patina.md`.

use std::path::PathBuf;
use std::sync::Arc;

use bevy::asset::{AssetId, RenderAssetUsages};
use bevy::camera::visibility::InheritedVisibility;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::RenderApp;
use std::sync::mpsc::{Receiver, TryRecvError};

use super::core::cards::{self, Card, CardSettings};
use super::core::chunks;
use super::core::mesh_sdf::{self, MeshSdf, MeshSdfSettings};
use super::facet_fallback::{FacetFallbackMeshes, PatinaFoliageProxy};
use super::sdf_fit::{self, Bricks};
use super::settings::Patina;
use super::surface_cache::PatinaCardProxy;
use crate::facet::FacetMesh3d;
use crate::material_graph::tessellation::{TessellatedMesh, plain_mesh};
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;
use bevy::ecs::system::SystemParam;
use rayon::prelude::*;

/// State of the distance field of every mesh seen so far.
#[derive(Resource, Default)]
pub struct MeshSdfLibrary {
    entries: HashMap<AssetId<Mesh>, Entry>,
    /// Grows when a mesh becomes ready: the render world loads the new ones.
    pub revision: u64,
}

/// A chunk of a mesh (or the whole mesh): distance field and cards.
pub struct ChunkData {
    pub sdf: MeshSdf,
    pub cards: Vec<Card>,
}

impl ChunkData {
    /// The distances in the bricks are in voxels: changing the measures of the volume is enough.
    fn rescale(&mut self, factor: f32) {
        self.sdf.volume_min = self.sdf.volume_min.map(|x| x * factor);
        self.sdf.voxel_size *= factor;
        for card in &mut self.cards {
            card.center = card.center.map(|x| x * factor);
            card.extent = card.extent.map(|x| x * factor);
        }
    }
}

/// The Patina data of a mesh. Large meshes are split into chunks
/// (`core::chunks`), each one a Patina object; small ones have one chunk.
pub struct MeshData {
    pub chunks: Vec<ChunkData>,
    /// How many times its voxels were doubled, to make room (`sdf_fit`).
    pub level: u8,
}

impl MeshData {
    pub fn bricks(&self) -> u32 {
        self.chunks.iter().map(|chunk| chunk.sdf.brick_count() as u32).sum()
    }

    /// The cards of all the chunks, in the order the surface cache keeps them.
    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.chunks.iter().flat_map(|c| c.cards.iter())
    }
}

type Bake = std::sync::Mutex<Receiver<Option<Arc<MeshData>>>>;

/// What a mesh is in the scene, for its bake.
#[derive(Clone, Copy)]
struct Kind {
    /// Metres of a unit of the mesh.
    unit: f32,
    two_sided: bool,
    foliage: bool,
}

struct Ready {
    data: Arc<MeshData>,
    kind: Kind,
    bricks: Bricks,
    /// On its way with another detail; until then the one there is serves.
    again: Option<Bake>,
    /// It cannot be made again (the mesh is not in memory any more).
    fixed: bool,
}

enum Entry {
    Baking(Bake, Kind),
    Ready(Ready),
    /// Unsuitable mesh (no triangles, positions not available).
    Unsupported,
}

impl MeshSdfLibrary {
    pub fn get(&self, id: AssetId<Mesh>) -> Option<&Arc<MeshData>> {
        match self.entries.get(&id) {
            Some(Entry::Ready(ready)) => Some(&ready.data),
            _ => None,
        }
    }

    pub fn pending(&self) -> usize {
        self.entries.values().filter(|e| matches!(e, Entry::Baking(..) | Entry::Ready(Ready { again: Some(_), .. }))).count()
    }

    pub(super) fn bricks(&self, id: AssetId<Mesh>) -> Bricks {
        match self.entries.get(&id) {
            Some(Entry::Ready(ready)) => ready.bricks,
            _ => Bricks::default(),
        }
    }

    pub fn ready(&self) -> impl Iterator<Item = (AssetId<Mesh>, &Arc<MeshData>)> {
        self.entries.iter().filter_map(|(id, e)| match e {
            Entry::Ready(ready) => Some((*id, &ready.data)),
            _ => None,
        })
    }
}

/// The instances with a distance field, copied into the render world every frame.
#[derive(Resource, Default, Clone, ExtractResource)]
#[extract_app(RenderApp)]
pub struct SdfSceneSnapshot {
    /// The ready meshes the scene uses (shared, no copy of the data): the
    /// atlas keeps these and lets the others go, so the meshes of a level left
    /// behind do not fill it.
    pub meshes: Vec<(AssetId<Mesh>, Arc<MeshData>)>,
    /// Changes when [`Self::meshes`] changes.
    pub library_revision: u64,
    /// The library's revision and the meshes in use the list was made from.
    source: (u64, HashSet<AssetId<Mesh>>),
    pub instances: Vec<SdfInstance>,
    /// Changes when the instances or their transforms change.
    pub instances_revision: u64,
    /// At least one camera uses Patina.
    pub active: bool,
    /// The size of the atlas, in layers of 64 × 64 bricks.
    pub atlas_layers: u32,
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
        .add_systems(PostUpdate, (request_bakes, collect_bakes, snapshot, sdf_fit::fit).chain().after(TransformSystems::Propagate));
}

/// The materials of the scene, to know which entities are translucent.
///
/// Translucent surfaces (glass, dirt decals) are not in the GI scene:
/// they do not write the G-buffer, so their cards stay empty, and the rays
/// that hit them come back black. On Sponza the dirt decals cover almost
/// all the walls and made them black. The water is always translucent: its
/// flat mesh at rest would otherwise stop the rays at the level of the sea.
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
            Has<MeshMaterial3d<crate::water::WaterMaterial>>,
        ),
    >,
}

impl SceneMaterials<'_, '_> {
    /// `false` also for materials not yet loaded.
    pub(super) fn is_translucent(&self, entity: Entity) -> bool {
        let Ok((standard, custom, graph, water)) = self.handles.get(entity) else { return false };
        if water {
            return true;
        }
        let mode = standard
            .and_then(|m| self.standard.get(m.id()).map(|m| m.alpha_mode))
            .or_else(|| custom.and_then(|m| self.custom.as_ref()?.get(m.id()).map(Material::alpha_mode)))
            .or_else(|| graph.and_then(|m| self.graph.as_ref()?.get(m.id()).map(Material::alpha_mode)));
        mode.is_some_and(translucent_mode)
    }

    /// `true` when the entity's material is double-sided (foliage, thin sheets):
    /// only exterior surface-cache cards are generated.
    pub(super) fn is_two_sided(&self, entity: Entity) -> bool {
        let Ok((standard, custom, graph, _)) = self.handles.get(entity) else { return false };
        let standard_two_sided = standard
            .and_then(|m| self.standard.get(m.id()))
            .is_some_and(|m| m.double_sided || m.cull_mode.is_none());
        let custom_two_sided = custom
            .and_then(|m| self.custom.as_ref()?.get(m.id()))
            .is_some_and(|m| m.base.double_sided || m.base.cull_mode.is_none());
        let graph_two_sided = graph
            .and_then(|m| self.graph.as_ref()?.get(m.id()))
            .is_some_and(|m| m.base.double_sided || m.base.cull_mode.is_none());
        standard_two_sided || custom_two_sided || graph_two_sided
    }
}

/// The modes Bevy draws in the translucent pass, without a G-buffer.
fn translucent_mode(mode: AlphaMode) -> bool {
    matches!(mode, AlphaMode::Blend | AlphaMode::Premultiplied | AlphaMode::Add | AlphaMode::Multiply)
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("OxideEngine").join("patina-cache"))
}

fn mesh_triangles(mesh: &Mesh) -> Option<(Vec<[f32; 3]>, Vec<u32>)> {
    if !mesh.asset_usage.contains(RenderAssetUsages::MAIN_WORLD)
        || mesh.primitive_topology() != PrimitiveTopology::TriangleList
    {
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

/// The distance field of a tree or a bush of the terrain. In pieces of four metres
/// with voxels of ten centimetres, like a building, one pine took thousands of bricks:
/// a wood of eleven kinds of trees filled the atlas, and the ones left out let the sky
/// through. A crown is a cloud of leaves, finer voxels say nothing more about it.
const FOLIAGE_SDF: MeshSdfSettings = MeshSdfSettings { voxels_per_meter: 4.0, max_voxels_per_axis: 72, min_voxels_per_axis: 8 };

/// How big a mesh unit is in the scene, when it is much less than a metre.
/// Megascans models are in centimetres, with scale 0.01: taken as metres,
/// an aloe became a 100 m building and alone filled the atlases.
fn meters_per_unit(scales: impl Iterator<Item = Vec3>) -> f32 {
    let largest = scales.map(|scale| scale.abs().max_element()).fold(0.0, f32::max);
    if largest > 1e-6 && largest < 0.5 { largest } else { 1.0 }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
/// The mesh of an entity, and the original of one subdivided for Displacement.
pub(super) type MeshOf = (Option<&'static Mesh3d>, Option<&'static TessellatedMesh>);
type MeshOfItem<'a> = (Option<&'a Mesh3d>, Option<&'a TessellatedMesh>);

/// The mesh that Patina lights: never the subdivided copy, which changes with the distance
/// and has no more shape than the original (the relief is only in the material).
pub(super) fn lit_mesh<'a>((mesh, tessellated): MeshOfItem<'a>) -> Option<&'a Handle<Mesh>> {
    mesh.map(|mesh| plain_mesh(mesh, tessellated))
}

fn request_bakes(
    mut library: ResMut<MeshSdfLibrary>,
    mut mesh_events: MessageReader<AssetEvent<Mesh>>,
    meshes: Res<Assets<Mesh>>,
    fallbacks: Res<FacetFallbackMeshes>,
    facet_sources: Option<Res<crate::facet::FacetSources>>,
    instances: Query<
        (Entity, MeshOf, Option<&FacetMesh3d>, Has<PatinaFoliageProxy>),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            Without<crate::settings::RenderInternal>,
            Without<PatinaCardProxy>,
        ),
    >,
    transforms: Query<
        (MeshOf, Option<&FacetMesh3d>, &GlobalTransform),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            Without<crate::settings::RenderInternal>,
            Without<PatinaCardProxy>,
        ),
    >,
    scene_materials: SceneMaterials,
    cameras: Query<(), With<Patina>>,
) {
    let mut removed = false;
    for event in mesh_events.read() {
        if let AssetEvent::Removed { id } = event
            && library.entries.remove(id).is_some()
        {
            removed = true;
        }
    }
    if removed {
        library.revision += 1;
    }
    if cameras.is_empty() {
        return;
    }
    let resolve = |mesh3d: MeshOfItem, facet: Option<&FacetMesh3d>| {
        lit_mesh(mesh3d)
            .filter(|m| !facet_sources.as_ref().is_some_and(|s| s.will_replace(m)))
            .map(|m| m.id())
            .or_else(|| facet.and_then(|f| fallbacks.mesh_id(f.asset.id(), f.mesh)))
    };
    let mut pending: Vec<(AssetId<Mesh>, Vec<[f32; 3]>, Vec<u32>, bool, bool)> = Vec::new();
    for (entity, mesh3d, facet, foliage) in &instances {
        let Some(id) = resolve(mesh3d, facet) else { continue };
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
        // Two-sided (vegetation): only the outer cards, as in the specification.
        let two_sided = scene_materials.is_two_sided(entity);
        pending.push((id, positions, indices, two_sided, foliage));
    }
    // Small meshes first: the large ones must not make the whole scene wait.
    pending.sort_by_key(|(_, _, indices, ..)| indices.len());
    for (id, positions, indices, two_sided, foliage) in pending {
        let unit = meters_per_unit(
            transforms
                .iter()
                .filter(|(mesh3d, facet, _)| resolve(*mesh3d, *facet) == Some(id))
                .map(|(_, _, t)| t.scale()),
        );
        let kind = Kind { unit, two_sided, foliage };
        library.entries.insert(id, Entry::Baking(bake(positions, indices, kind, 0), kind));
    }
}

/// Makes the field of a mesh again with the detail of `level`, if it has another: whether
/// it is on its way.
pub(super) fn bake_again(library: &mut MeshSdfLibrary, id: AssetId<Mesh>, level: u8, meshes: &Assets<Mesh>) -> bool {
    let Some(Entry::Ready(ready)) = library.entries.get_mut(&id) else { return false };
    if ready.again.is_some() {
        return true;
    }
    if ready.data.level == level || ready.fixed {
        return false;
    }
    let Some((positions, indices)) = meshes.get(id).and_then(mesh_triangles) else {
        ready.fixed = true;
        return false;
    };
    ready.again = Some(bake(positions, indices, ready.kind, level));
    true
}

/// Distance field and cards of a mesh, in the background.
fn bake(mut positions: Vec<[f32; 3]>, indices: Vec<u32>, kind: Kind, level: u8) -> Bake {
    let Kind { unit, two_sided, foliage } = kind;
    let (sender, receiver) = std::sync::mpsc::channel();
    bake_pool().spawn(move || {
            let started = std::time::Instant::now();
            // Chunks, voxels and cards are decided in metres, then go back to the mesh units.
            let settings = sdf_fit::coarser(if foliage { FOLIAGE_SDF } else { MeshSdfSettings::default() }, level);
            if unit != 1.0 {
                positions.iter_mut().flatten().for_each(|x| *x *= unit);
            }
            // A tree is one piece: see `FOLIAGE_SDF`.
            let parts = if foliage {
                vec![chunks::Chunk { positions, indices: indices.clone() }]
            } else {
                chunks::split(&positions, &indices)
            };
            let baked: Option<Vec<ChunkData>> = parts
                .par_iter()
                .map(|part| bake_chunk(&part.positions, &part.indices, two_sided, parts.len() > 1, &settings))
                .collect();
            let result = baked.filter(|c| !c.is_empty()).map(|mut chunks| {
                if unit != 1.0 {
                    chunks.iter_mut().for_each(|chunk| chunk.rescale(1.0 / unit));
                }
                debug!(
                    "patina: {} triangles, {} chunks, {} bricks, {} cards in {:.0} ms",
                    indices.len() / 3,
                    chunks.len(),
                    chunks.iter().map(|c| c.sdf.brick_count()).sum::<usize>(),
                    chunks.iter().map(|c| c.cards.len()).sum::<usize>(),
                    started.elapsed().as_secs_f64() * 1000.0
                );
                Arc::new(MeshData { chunks, level })
            });
            let _ = sender.send(result);
    });
    std::sync::Mutex::new(receiver)
}

/// Distance field and cards of a chunk, from the disk cache or computed.
/// `split`: the chunk comes from a split mesh. Those chunks are dense (arches,
/// columns and walls together in 4 m): 12 cards are not enough to cover them and the points
/// stay outside the card boxes, so they take up to 32.
fn bake_chunk(
    positions: &[[f32; 3]],
    indices: &[u32],
    two_sided: bool,
    split: bool,
    sdf_settings: &MeshSdfSettings,
) -> Option<ChunkData> {
    let max_cards = if split { cards::MAX_CARDS } else { cards::DEFAULT_MAX_CARDS };
    let card_settings = CardSettings { two_sided, max_cards };
    let key = mesh_sdf::content_key(positions, indices, sdf_settings);
    let card_key = key ^ ((cards::FORMAT_VERSION as u64) << 48) ^ ((max_cards as u64) << 40) ^ ((two_sided as u64) << 63);
    let dir = cache_dir();
    let sdf_path = dir.as_ref().map(|dir| dir.join(format!("{key:016x}.psdf")));
    let card_path = dir.as_ref().map(|dir| dir.join(format!("{card_key:016x}.pcard")));
    let cached_sdf = sdf_path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| MeshSdf::from_bytes(&b));
    let cached_cards = card_path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| cards::from_bytes(&b));
    let sdf = match cached_sdf {
        Some(sdf) => sdf,
        None => {
            let sdf = mesh_sdf::bake(positions, indices, sdf_settings)?;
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

/// Atomic write to the cache: a game closed halfway does not leave broken files.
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

/// Thread pool of the bakes: separate from Bevy's, which are needed by the frame
/// (including the async completion of screenshots) and by physics. Half
/// of the cores, at least 2.
fn bake_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).max(2);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("patina-bake-{i}"))
            .build()
            .expect("Patina bake pool")
    })
}

fn collect_bakes(mut library: ResMut<MeshSdfLibrary>) {
    let mut changed = false;
    for entry in library.entries.values_mut() {
        let arrived = |bake: &mut Bake| match bake.get_mut().map(|r| r.try_recv()).unwrap_or(Err(TryRecvError::Disconnected)) {
            Ok(data) => Some(data),
            Err(TryRecvError::Disconnected) => Some(None),
            Err(TryRecvError::Empty) => None,
        };
        match entry {
            Entry::Baking(bake, kind) => {
                let Some(result) = arrived(bake) else { continue };
                *entry = match result {
                    Some(data) => {
                        let mut bricks = Bricks::default();
                        bricks.counted(data.level, data.bricks());
                        Entry::Ready(Ready { data, kind: *kind, bricks, again: None, fixed: false })
                    }
                    None => Entry::Unsupported,
                };
            }
            Entry::Ready(ready) => {
                let Some(result) = ready.again.as_mut().and_then(arrived) else { continue };
                ready.again = None;
                match result {
                    Some(data) => {
                        ready.bricks.counted(data.level, data.bricks());
                        ready.data = data;
                    }
                    None => ready.fixed = true,
                }
            }
            Entry::Unsupported => continue,
        }
        changed = true;
    }
    if changed {
        library.revision += 1;
    }
}

#[allow(clippy::type_complexity)]
fn snapshot(
    library: Res<MeshSdfLibrary>,
    fallbacks: Res<FacetFallbackMeshes>,
    mut snapshot: ResMut<SdfSceneSnapshot>,
    cameras: Query<(), With<Patina>>,
    // The internal meshes of the renderer (material preview, card proxies) are not scene.
    instances: Query<
        (Entity, MeshOf, Option<&FacetMesh3d>, &GlobalTransform, &InheritedVisibility),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            Without<crate::settings::RenderInternal>,
            Without<PatinaCardProxy>,
        ),
    >,
    scene_materials: SceneMaterials,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
) {
    snapshot.active = !cameras.is_empty();
    snapshot.atlas_layers = sdf_fit::capacity(scalability.as_deref()).1;
    let resolve = |mesh3d: MeshOfItem, facet: Option<&FacetMesh3d>| {
        lit_mesh(mesh3d).map(|m| m.id()).or_else(|| facet.and_then(|f| fallbacks.mesh_id(f.asset.id(), f.mesh)))
    };
    // The meshes in use, hidden instances included: one shown again does not
    // load its mesh again.
    let used: HashSet<AssetId<Mesh>> = instances
        .iter()
        .filter_map(|(entity, mesh3d, facet, ..)| {
            let id = resolve(mesh3d, facet)?;
            (library.get(id).is_some() && !scene_materials.is_translucent(entity)).then_some(id)
        })
        .collect();
    if snapshot.source.0 != library.revision || snapshot.source.1 != used {
        snapshot.meshes = meshes_in_use(&library, &used);
        snapshot.library_revision += 1;
        snapshot.source = (library.revision, used);
    }
    let mut current: Vec<SdfInstance> = instances
        .iter()
        .filter_map(|(entity, mesh3d, facet, transform, visibility)| {
            let id = resolve(mesh3d, facet)?;
            (visibility.get() && library.get(id).is_some() && !scene_materials.is_translucent(entity)).then_some(
                SdfInstance { entity, mesh: id, world_from_local: transform.to_matrix() },
            )
        })
        .collect();
    // Stable order: the order of the query changes when an entity changes
    // archetype (for example because of the RenderLayers of the captures), and it must not
    // look like a new scene.
    current.sort_unstable_by_key(|instance| instance.entity);
    if current != snapshot.instances {
        snapshot.instances = current;
        snapshot.instances_revision += 1;
    }
}

/// The ready meshes of the library that the scene uses.
fn meshes_in_use(library: &MeshSdfLibrary, used: &HashSet<AssetId<Mesh>>) -> Vec<(AssetId<Mesh>, Arc<MeshData>)> {
    let mut meshes: Vec<_> = library.ready().filter(|(id, _)| used.contains(id)).map(|(id, sdf)| (id, sdf.clone())).collect();
    sdf_fit::lightest_first(&mut meshes);
    meshes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_atlas_keeps_only_the_meshes_in_use() {
        let mut library = MeshSdfLibrary::default();
        let ready = || {
            let kind = Kind { unit: 1.0, two_sided: false, foliage: false };
            let data = Arc::new(MeshData { chunks: Vec::new(), level: 0 });
            Entry::Ready(Ready { data, kind, bricks: Bricks::default(), again: None, fixed: false })
        };
        let (a, b) = (AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(1)), AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(2)));
        library.entries.insert(a, ready());
        library.entries.insert(b, ready());
        let used: HashSet<AssetId<Mesh>> = [a].into_iter().collect();
        let meshes = meshes_in_use(&library, &used);
        assert_eq!(meshes.len(), 1);
        assert_eq!(meshes[0].0, a);
        assert!(meshes_in_use(&library, &HashSet::new()).is_empty());
    }

    #[test]
    fn snapshot_has_compatible_access() {
        IntoSystem::into_system(request_bakes).initialize(&mut World::new());
        IntoSystem::into_system(collect_bakes).initialize(&mut World::new());
        IntoSystem::into_system(snapshot).initialize(&mut World::new());
    }

    /// A field that is made again with less detail, and the place the first one had.
    #[test]
    fn a_field_can_be_made_coarser_and_fine_again() {
        let mut meshes = Assets::<Mesh>::default();
        let id = meshes.add(Mesh::from(Cuboid::new(5.0, 5.0, 0.3))).id();
        let (positions, indices) = mesh_triangles(meshes.get(id).unwrap()).unwrap();
        let kind = Kind { unit: 1.0, two_sided: false, foliage: false };
        let mut app = App::new();
        app.init_resource::<MeshSdfLibrary>().add_systems(Update, collect_bakes);
        app.world_mut().resource_mut::<MeshSdfLibrary>().entries.insert(id, Entry::Baking(bake(positions, indices, kind, 0), kind));
        let arrive = |app: &mut App| {
            let before = app.world().resource::<MeshSdfLibrary>().revision;
            for _ in 0..2000 {
                app.update();
                if app.world().resource::<MeshSdfLibrary>().revision != before {
                    let data = app.world().resource::<MeshSdfLibrary>().get(id).unwrap();
                    return (data.level, data.bricks());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the bake never ended");
        };
        let (level, fine) = arrive(&mut app);
        assert_eq!(level, 0);
        assert!(bake_again(&mut app.world_mut().resource_mut(), id, 1, &meshes));
        let (level, coarse) = arrive(&mut app);
        assert_eq!(level, 1);
        assert!(coarse * 2 < fine, "{coarse} of {fine}");
        assert!(!bake_again(&mut app.world_mut().resource_mut(), id, 1, &meshes), "it is that already");
        assert!(bake_again(&mut app.world_mut().resource_mut(), id, 0, &meshes));
        assert_eq!(arrive(&mut app), (0, fine));
    }

    #[test]
    fn render_world_only_mesh_is_skipped_safely() {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        assert!(mesh_triangles(&mesh).is_none());
    }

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
        // Cut-out vegetation writes the G-buffer: it stays in the scene.
        for mode in [AlphaMode::Opaque, AlphaMode::Mask(0.5), AlphaMode::AlphaToCoverage] {
            assert!(!translucent_mode(mode), "{mode:?}");
        }
    }
}
