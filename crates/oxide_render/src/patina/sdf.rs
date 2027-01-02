//! Distance field of the meshes, main world side: background bake with
//! disk cache and list of the instances to extract into the render world.
//!
//! The bake starts the first time a mesh appears in a world with at least one
//! Patina camera. The result is saved in `OxideEngine/patina-cache`, in the user's
//! folder (`%LOCALAPPDATA%` on Windows), with a name taken from the contents of the mesh: the
//! second time it is read from disk ([`super::saved`]).
//!
//! A packaged game has those of its models already ([`ReadyFields`]): they are made with the
//! package. See `docs/patina.md`.

use std::sync::{Arc, Mutex};

use bevy::asset::{AssetId, RenderAssetUsages};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use oxide_platform::background::{Pending, Pool};
use oxide_platform::time::Instant;

use super::core::cards::Card;
#[cfg(test)]
use super::core::mesh_sdf::{self, MeshSdfSettings};
pub use super::core::made::ChunkData;
use super::core::made::{self, Book, Folder, Keep, Made, Name, Things, Want};
use super::facet_fallback::{FacetFallbackMeshes, PatinaFoliageProxy};
use super::saved::{self, SavedFields, Unsaved};
use super::scene::KeepsItsShape;
use super::sdf_fit::{self, Bricks};
use super::settings::Patina;
use super::surface_cache::PatinaCardProxy;
use crate::facet::FacetMesh3d;
use crate::material_graph::tessellation::{TessellatedMesh, plain_mesh};
use crate::material_graph::GraphMaterialAsset;
use crate::materials::CustomMaterial;
use bevy::ecs::system::SystemParam;

/// State of the distance field of every mesh seen so far.
#[derive(Resource, Default)]
pub struct MeshSdfLibrary {
    entries: HashMap<AssetId<Mesh>, Entry>,
    /// Those that came with the game.
    ready_fields: Option<ReadyFields>,
    /// Grows when a mesh becomes ready: the render world loads the new ones.
    pub revision: u64,
}

/// The Patina data of a mesh. Large meshes are split into chunks
/// (`core::chunks`), each one a Patina object; small ones have one chunk.
pub struct MeshData {
    pub chunks: Vec<ChunkData>,
    /// The coarse cards of the groups of chunks: see [`Made`].
    pub coarse: Vec<Card>,
    /// How many times its voxels were doubled, to make room (`sdf_fit`).
    pub level: u8,
    /// A tree of the foliage: one solid shape with the outline of its crown, which the
    /// rays of diffuse light take as letting part of the sky through (`light_of_hit`).
    pub foliage: bool,
}

impl MeshData {
    pub fn bricks(&self) -> u32 {
        self.chunks.iter().map(|chunk| chunk.sdf.brick_count() as u32).sum()
    }

    /// All the cards, in the order the surface cache keeps them: the coarse ones, then those
    /// of the chunks.
    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.coarse.iter().chain(self.chunk_cards())
    }

    /// The cards of all the chunks.
    pub fn chunk_cards(&self) -> impl Iterator<Item = &Card> {
        self.chunks.iter().flat_map(|c| c.cards.iter())
    }
}

/// The data of a mesh, and what of it is not in a file.
type Bake = Pending<Option<(Arc<MeshData>, Option<Unsaved>)>>;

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

/// Every how many frames the meshes without a field are looked for.
const LOOK_FOR_MESHES_EVERY: u32 = 8;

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

    /// A mesh without a field, only with cards, for the tests.
    #[cfg(test)]
    pub(super) fn put_ready(&mut self, id: AssetId<Mesh>, cards: Vec<Card>) {
        let sdf = mesh_sdf::bake(&[[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], &[0, 1, 2], &MeshSdfSettings::default()).unwrap();
        self.put_made(id, Made { chunks: vec![ChunkData { sdf, cards, coarse: 0..0 }], coarse: Vec::new() });
    }

    #[cfg(test)]
    pub(super) fn put_made(&mut self, id: AssetId<Mesh>, Made { chunks, coarse }: Made) {
        let kind = Kind { unit: 1.0, two_sided: false, foliage: false };
        let data = Arc::new(MeshData { chunks, coarse, level: 0, foliage: false });
        self.entries.insert(id, Entry::Ready(Ready { data, kind, bricks: Bricks::default(), again: None, fixed: false }));
        self.revision += 1;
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

pub(super) fn build(app: &mut App) {
    saved::build(app);
    app.init_resource::<MeshSdfLibrary>()
        .init_resource::<super::scene::SdfSceneSnapshot>()
        .add_systems(
            PostUpdate,
            (request_bakes, collect_bakes, saved::save, super::scene::follow, sdf_fit::fit)
                .chain()
                .after(TransformSystems::Propagate)
                .in_set(super::PatinaPrepares),
        );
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

/// How big a mesh unit is in the scene ([`made::metres`]).
fn meters_per_unit(scales: impl Iterator<Item = Vec3>) -> f32 {
    made::metres(scales.map(|scale| scale.abs().max_element()).fold(0.0, f32::max))
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
/// The mesh of an entity, and the original of one subdivided for Displacement.
pub(super) type MeshOf = (Option<&'static Mesh3d>, Option<&'static TessellatedMesh>);
pub(super) type MeshOfItem<'a> = (Option<&'a Mesh3d>, Option<&'a TessellatedMesh>);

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
    facet: crate::facet::FacetUse,
    instances: Query<
        (Entity, MeshOf, Option<&FacetMesh3d>, Has<PatinaFoliageProxy>),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            KeepsItsShape,
            Without<crate::settings::RenderInternal>,
            Without<PatinaCardProxy>,
        ),
    >,
    transforms: Query<
        (MeshOf, Option<&FacetMesh3d>, &GlobalTransform),
        (
            Or<(With<Mesh3d>, With<FacetMesh3d>)>,
            KeepsItsShape,
            Without<crate::settings::RenderInternal>,
            Without<PatinaCardProxy>,
        ),
    >,
    scene_materials: SceneMaterials,
    cameras: Query<(), With<Patina>>,
    ready_fields: Option<Res<ReadyFields>>,
    mut saved: ResMut<SavedFields>,
    mut frame: Local<u32>,
) {
    if library.ready_fields.is_none() && let Some(ready) = ready_fields {
        library.ready_fields = Some(ready.clone());
    }
    let mut removed = false;
    for event in mesh_events.read() {
        if let AssetEvent::Removed { id } = event
            && library.entries.remove(id).is_some()
        {
            saved.gone(*id);
            removed = true;
        }
    }
    if removed {
        library.revision += 1;
    }
    // A field that begins to be made some frames later is missed by nobody, and a level has
    // thousands of objects to look at.
    *frame = frame.wrapping_add(1);
    if cameras.is_empty() || !frame.is_multiple_of(LOOK_FOR_MESHES_EVERY) {
        return;
    }
    let resolve = |mesh3d: MeshOfItem, drawn: Option<&FacetMesh3d>| {
        lit_mesh(mesh3d)
            .filter(|m| !facet.will_replace(m))
            .map(|m| m.id())
            .or_else(|| drawn.and_then(|f| fallbacks.mesh_id(f.asset.id(), f.mesh)))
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
        let shelf = Shelf::new(library.ready_fields.clone(), &saved);
        library.entries.insert(id, Entry::Baking(bake(positions, indices, kind, 0, shelf), kind));
    }
}

/// Makes the field of a mesh again with the detail of `level`, if it has another: whether
/// it is on its way.
pub(super) fn bake_again(library: &mut MeshSdfLibrary, saved: &SavedFields, id: AssetId<Mesh>, level: u8, meshes: &Assets<Mesh>) -> bool {
    let shelf = Shelf::new(library.ready_fields.clone(), saved);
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
    ready.again = Some(bake(positions, indices, ready.kind, level, shelf));
    true
}

/// Distance field and cards of a mesh, in the background.
fn bake(positions: Vec<[f32; 3]>, indices: Vec<u32>, Kind { unit, two_sided, foliage }: Kind, level: u8, shelf: Shelf) -> Bake {
    bake_pool().spawn(move || {
        let started = Instant::now();
        let made = made::make(positions, &indices, Want { unit, two_sided, foliage, level }, &shelf);
        made.map(|Made { chunks, coarse }| {
            debug!(
                "patina: {} triangles, {} chunks, {} bricks, {} cards and {} coarse ones in {:.0} ms",
                indices.len() / 3,
                chunks.len(),
                chunks.iter().map(|c| c.sdf.brick_count()).sum::<usize>(),
                chunks.iter().map(|c| c.cards.len()).sum::<usize>(),
                coarse.len(),
                started.elapsed().as_secs_f64() * 1000.0
            );
            (Arc::new(MeshData { chunks, coarse, level, foliage }), shelf.unsaved.into_inner().ok().flatten())
        })
    })
}

/// The fields that came with the game: those of its models, made when it was packaged.
#[derive(Resource, Clone)]
pub struct ReadyFields(pub Arc<made::Book>);

/// Where the fields of a mesh are looked for: in the package, then in the folder of the user.
struct Shelf {
    ready: Option<ReadyFields>,
    folder: Option<Folder>,
    /// What was in neither, and is worth a file if the mesh stays.
    unsaved: Mutex<Option<Unsaved>>,
}

impl Shelf {
    fn new(ready: Option<ReadyFields>, saved: &SavedFields) -> Self {
        Self { ready, folder: saved.folder(), unsaved: Mutex::default() }
    }
}

impl Keep for Shelf {
    fn get(&self, mesh: u64, names: &[Name]) -> Things {
        let mut things: Things = names.iter().filter_map(|name| Some((*name, self.ready.as_ref()?.0.get(*name)?))).collect();
        if things.len() < names.len() && let Some(folder) = &self.folder {
            let missing: Vec<Name> = names.iter().filter(|name| !things.contains_key(name)).copied().collect();
            things.extend(folder.get(mesh, &missing));
        }
        things
    }

    fn put(&self, mesh: u64, things: Things, quick: bool) {
        if quick || self.folder.is_none() {
            return;
        }
        if let (Ok(book), Ok(mut unsaved)) = (Book::write(&things), self.unsaved.lock()) {
            *unsaved = Some(Unsaved { mesh, book });
        }
    }
}

/// Thread pool of the bakes: separate from Bevy's, which are needed by the frame
/// (including the async completion of screenshots) and by physics. Half
/// of the cores, at least 2.
fn bake_pool() -> &'static Pool {
    static POOL: std::sync::OnceLock<Pool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 2).max(2);
        Pool::new("patina-bake", threads).expect("Patina bake pool")
    })
}

fn collect_bakes(mut library: ResMut<MeshSdfLibrary>, mut saved: ResMut<SavedFields>) {
    let mut changed = false;
    for (id, entry) in &mut library.entries {
        // A bake that was lost is one of a mesh that cannot be made.
        let mut arrived = |bake: &mut Bake| {
            let (data, unsaved) = bake.poll()?.ok().flatten().unzip();
            if let Some(unsaved) = unsaved.flatten() {
                saved.made(*id, unsaved);
            }
            Some(data)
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
                let Some(result) = ready.again.as_mut().and_then(&mut arrived) else { continue };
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

/// The ready meshes of the library that the scene uses.
pub(super) fn meshes_in_use(library: &MeshSdfLibrary, used: &HashSet<AssetId<Mesh>>) -> Vec<(AssetId<Mesh>, Arc<MeshData>)> {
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
        let (a, b) = (AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(1)), AssetId::<Mesh>::from(bevy::asset::uuid::Uuid::from_u128(2)));
        library.put_ready(a, Vec::new());
        library.put_ready(b, Vec::new());
        let used: HashSet<AssetId<Mesh>> = [a].into_iter().collect();
        let meshes = meshes_in_use(&library, &used);
        assert_eq!(meshes.len(), 1);
        assert_eq!(meshes[0].0, a);
        assert!(meshes_in_use(&library, &HashSet::new()).is_empty());
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(request_bakes).initialize(&mut World::new());
        IntoSystem::into_system(collect_bakes).initialize(&mut World::new());
    }

    /// A field that is made again with less detail, and the place the first one had.
    #[test]
    fn a_field_can_be_made_coarser_and_fine_again() {
        let mut meshes = Assets::<Mesh>::default();
        let id = meshes.add(Mesh::from(Cuboid::new(5.0, 5.0, 0.3))).id();
        let (positions, indices) = mesh_triangles(meshes.get(id).unwrap()).unwrap();
        let kind = Kind { unit: 1.0, two_sided: false, foliage: false };
        let mut app = App::new();
        app.init_resource::<MeshSdfLibrary>().init_resource::<SavedFields>().add_systems(Update, collect_bakes);
        let nowhere = SavedFields::default();
        app.world_mut().resource_mut::<MeshSdfLibrary>().entries.insert(id, Entry::Baking(bake(positions, indices, kind, 0, Shelf::new(None, &nowhere)), kind));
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
        assert!(bake_again(&mut app.world_mut().resource_mut(), &nowhere, id, 1, &meshes));
        let (level, coarse) = arrive(&mut app);
        assert_eq!(level, 1);
        assert!(coarse * 2 < fine, "{coarse} of {fine}");
        assert!(!bake_again(&mut app.world_mut().resource_mut(), &nowhere, id, 1, &meshes), "it is that already");
        assert!(bake_again(&mut app.world_mut().resource_mut(), &nowhere, id, 0, &meshes));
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
        // Rounded: the same scale comes from the file of the model and from the scene.
        assert!((meters_per_unit([Vec3::splat(0.01), Vec3::splat(0.02)].into_iter()) - 0.02).abs() < 0.0001);
        assert_eq!(meters_per_unit([Vec3::splat(0.01), Vec3::ONE].into_iter()), 1.0);
        assert_eq!(meters_per_unit([Vec3::new(30.0, 6.0, 30.0)].into_iter()), 1.0);
        assert_eq!(meters_per_unit(std::iter::empty()), 1.0);
    }

    #[test]
    fn rescaled_chunks_keep_their_distances() {
        let p = [[-0.5, 0.0, -0.5], [0.5, 0.0, -0.5], [0.5, 0.0, 0.5], [-0.5, 0.0, 0.5]];
        let sdf = mesh_sdf::bake(&p, &[0, 2, 1, 0, 3, 2], &MeshSdfSettings::default()).unwrap();
        let near = sdf.sample([0.1, 0.1, 0.1]);
        let mut chunk = ChunkData { sdf, cards: Vec::new(), coarse: 0..0 };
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
