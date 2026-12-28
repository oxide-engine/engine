//! Vegetation in the scene.
//!
//! Plants sit in blocks (one or more cells of [`CELL`] metres per side, see
//! `block_cells`): around the camera the
//! missing ones are prepared, the nearest first and a few per frame; those
//! left behind are removed. Every piece of a plant's mesh is a group of
//! Facet instances, so tens of thousands of plants cost few entities.
//!
//! The mesh comes from a hidden copy of the glTF: so materials, virtualized
//! geometry and reimport work as for the other objects. Pieces
//! without virtualized geometry are converted on the fly; those with a graph
//! material, which Facet does not draw, become normal meshes.

use crate::core::data::PaintedPlant;
use crate::core::foliage::{CELL, Standing, block_cells, cell_of, grow, grow_distance, transform};
use crate::render::shown;
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use crate::writers::Clearings;
use bevy::camera::visibility::VisibilityRange;
use bevy::ecs::entity::EntityHashMap;
use bevy::gltf::GltfAssetLabel;
use bevy::math::Affine3A;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, ComputeTaskPool, Task, block_on, futures_lite::future};
use bevy::world_serialization::{WorldAssetRoot, WorldInstanceReady};
use oxide_axes::ground;
use oxide_remote::EditorOnly;
#[cfg(not(target_arch = "wasm32"))]
use oxide_render::facet::core::{dag, encode, hierarchy};
use oxide_render::facet::{BulkInstance, FacetAsset, FacetInstances, FacetMesh3d, FacetUse, Foot, OnGround};
use oxide_render::material_graph::{GraphMaterial, GraphMaterialAsset, GraphMaterials, MaterialState};
use std::sync::Arc;

/// Plants prepared in one frame, about.
const PLANTS_PER_FRAME: f32 = 24_000.0;
/// Plants as normal meshes in a block, at most.
const MAX_PLAIN: usize = 2_000;
/// Pieces of plants as normal meshes in all the blocks, at most: each one is an object of
/// its own.
const MAX_PLAIN_PIECES: f32 = 40_000.0;
/// Triangles of the plants as normal meshes in all the blocks, at most.
const MAX_PLAIN_TRIANGLES: f32 = 20_000_000.0;
/// Triangles of a mesh that has no data to count them.
const SOME_TRIANGLES: f32 = 1_000.0;
/// How long the virtualized geometry of a mesh is waited for, in seconds.
const FACET_WAIT: f32 = 20.0;

/// What the game calls a Content file (after a reimport it changes name).
#[derive(Resource, Clone)]
pub struct AssetPaths(pub Arc<dyn Fn(&str) -> String + Send + Sync>);

#[derive(Clone)]
enum Geometry {
    Facet {
        asset: Handle<FacetAsset>,
        mesh: u32,
        material: Handle<StandardMaterial>,
        graph: Option<Handle<GraphMaterialAsset>>,
    },
    Plain {
        mesh: Mesh3d,
        material: Option<MeshMaterial3d<StandardMaterial>>,
        graph: Option<GraphMaterial>,
        triangles: f32,
    },
}

/// Resolution state of a `FoliageType::material` override (`.oxmat` / `.oxmatinst`).
#[derive(Clone, PartialEq, Eq)]
enum OverrideState {
    Waiting,
    /// Opaque or Masked graph material compatible with Facet (`facet_shader.is_some()`).
    Facet(Handle<GraphMaterialAsset>),
    /// Translucent graph material: must use plain Bevy meshes.
    Plain,
}

struct MaterialCarrier {
    entity: Entity,
    state: OverrideState,
}

#[derive(Component)]
pub(crate) struct FoliageMaterialCarrier;

#[derive(Clone)]
struct Part {
    local: Affine3A,
    /// Its highest point above the foot of the plant, in metres (Facet only).
    top: f32,
    geometry: Geometry,
}

/// The hidden copy of a glTF, from which the pieces are taken.
struct Loading {
    root: Entity,
    ready: bool,
    since: f32,
    converting: HashMap<Entity, Task<Option<FacetAsset>>>,
    /// `None`: the mesh cannot be virtualized.
    converted: HashMap<Entity, Option<Handle<FacetAsset>>>,
    /// Where Facet does not draw: the light version of each mesh.
    light: HashMap<Entity, (Handle<FacetAsset>, Option<Handle<Mesh>>)>,
}

enum Prototype {
    Loading(Loading),
    Ready(Vec<Part>),
}

#[derive(Component)]
pub(crate) struct PrototypeRoot;

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct CellKey {
    terrain: Entity,
    kind: usize,
    /// In blocks, not in cells.
    block: IVec2,
    /// Cells per side of the block.
    size: i32,
}

impl CellKey {
    /// The cells of the block.
    fn cells(self) -> impl Iterator<Item = IVec2> {
        let first = self.block * self.size;
        (0..self.size * self.size).map(move |i| first + IVec2::new(i % self.size, i / self.size))
    }
}

#[derive(Default)]
struct Cell {
    /// One entity per piece of the mesh.
    parts: Vec<Entity>,
    plants: usize,
    /// To redo: the terrain or the plants under it changed.
    stale: bool,
    /// Every piece is of Facet: its entity can be used again.
    facet: bool,
}

/// The painted plants of a terrain, by type and by block.
#[derive(Default)]
struct Painted {
    path: String,
    generation: u64,
    bins: Vec<HashMap<IVec2, Vec<PaintedPlant>>>,
}

impl Painted {
    fn new(state: &TerrainState) -> Self {
        let bins = state
            .def()
            .foliage
            .iter()
            .map(|kind| {
                let mut bins: HashMap<IVec2, Vec<PaintedPlant>> = HashMap::default();
                for plant in state.data().plants.get(&kind.name).into_iter().flatten() {
                    bins.entry(cell_of(plant.position)).or_default().push(*plant);
                }
                bins
            })
            .collect();
        Self { path: state.path.clone(), generation: state.generation, bins }
    }

    fn at(&self, kind: usize, cell: IVec2) -> &[PaintedPlant] {
        self.bins.get(kind).and_then(|bins| bins.get(&cell)).map_or(&[], Vec::as_slice)
    }
}

#[derive(Resource, Default)]
pub struct Foliage {
    prototypes: HashMap<String, Prototype>,
    cells: HashMap<CellKey, Cell>,
    painted: EntityHashMap<Painted>,
    /// Hidden carrier entities compiling `FoliageType::material` graph overrides.
    material_carriers: HashMap<String, MaterialCarrier>,
    search: Search,
    /// Normal meshes whose place others took in the last two frames, the latest first. A new
    /// one is drawn only when Bevy has worked out where it is, and one with a graph material
    /// when that has its material too: until then the old ones stay.
    leaving: [Vec<Entity>; 2],
}

/// How far the camera goes before the blocks around it are looked for again, in
/// metres. They are wanted this much earlier than they are seen.
const SEARCH_AGAIN: f32 = 8.0;

/// What the blocks around the camera were last looked for from. With trees seen from
/// kilometres away they are thousands, too many to go through in every frame.
#[derive(Default)]
struct Search {
    camera: Option<Vec3>,
    /// Per terrain: whether it is visible, its generation, the types that can be drawn.
    terrains: Vec<(Entity, bool, u64, Vec<bool>)>,
    /// Some blocks did not fit in the frame.
    unfinished: bool,
}

impl Search {
    /// Whether the blocks found the last time are no longer the right ones.
    fn is_due(&self, camera: Vec3, terrains: &[(Entity, bool, u64, Vec<bool>)]) -> bool {
        self.unfinished || self.terrains != terrains || self.camera.is_none_or(|was| was.distance(camera) >= SEARCH_AGAIN)
    }
}

impl Foliage {
    /// Plants present now around the camera.
    pub fn plants(&self, terrain: Entity) -> usize {
        self.cells.iter().filter(|(key, _)| key.terrain == terrain).map(|(_, cell)| cell.plants).sum()
    }

    /// The file changed: the mesh is taken again from scratch, and the plants with it.
    /// `false` if no plant uses it.
    pub fn reload(&mut self, path: &str) -> bool {
        self.prototypes.remove(&normalize(path)).is_some()
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Foliage>()
        .add_observer(prototype_ready)
        .add_systems(PostUpdate, (update_prototypes, update_cells).chain().in_set(crate::TerrainSystems::Follow));
}

fn prototype_ready(
    ready: On<WorldInstanceReady>,
    roots: Query<(), With<PrototypeRoot>>,
    children: Query<&Children>,
    mut foliage: ResMut<Foliage>,
    mut commands: Commands,
) {
    let entity = ready.event_target();
    if !roots.contains(entity) {
        return;
    }
    for part in children.iter_descendants(entity) {
        commands.entity(part).insert(EditorOnly);
    }
    for prototype in foliage.prototypes.values_mut() {
        if let Prototype::Loading(loading) = prototype
            && loading.root == entity
        {
            loading.ready = true;
        }
    }
}

type PartData<'a> = (
    Entity,
    &'a GlobalTransform,
    Option<&'a FacetMesh3d>,
    Option<&'a Mesh3d>,
    Option<&'a MeshMaterial3d<StandardMaterial>>,
    Option<&'a GraphMaterial>,
    Option<&'a MeshMaterial3d<GraphMaterialAsset>>,
);

/// Loads the meshes that are needed and derives the pieces to draw from them.
#[allow(clippy::too_many_arguments)]
fn update_prototypes(
    mut commands: Commands,
    mut foliage: ResMut<Foliage>,
    terrains: Res<Terrains>,
    scene: Query<&Terrain>,
    roots: Query<Entity, With<PrototypeRoot>>,
    carriers: Query<(Entity, Option<&MeshMaterial3d<GraphMaterialAsset>>), With<FoliageMaterialCarrier>>,
    server: Res<AssetServer>,
    (paths, facet_use): (Option<Res<AssetPaths>>, FacetUse),
    time: Res<Time<Real>>,
    children: Query<&Children>,
    parts: Query<PartData>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut facets: Option<ResMut<Assets<FacetAsset>>>,
    mut standard_materials: ResMut<Assets<StandardMaterial>>,
    (graph_assets, graph_state): (Option<Res<Assets<GraphMaterialAsset>>>, Option<Res<GraphMaterials>>),
) {
    let mut used: HashSet<String> = HashSet::default();
    let mut used_materials: HashSet<String> = HashSet::default();
    for terrain in &scene {
        if let Some(state) = terrains.get(&terrain.asset) {
            for kind in &state.def().foliage {
                if !kind.mesh.is_empty() {
                    used.insert(normalize(&kind.mesh));
                }
                if !kind.material.is_empty() {
                    used_materials.insert(normalize(&kind.material));
                }
            }
        }
    }
    foliage.prototypes.retain(|path, _| used.contains(path));
    // Copies left from removed or reloaded files.
    for root in &roots {
        if !foliage.prototypes.values().any(|p| matches!(p, Prototype::Loading(loading) if loading.root == root)) {
            commands.entity(root).try_despawn();
        }
    }
    for path in used {
        if !foliage.prototypes.contains_key(&path) {
            let real = paths.as_ref().map_or_else(|| path.clone(), |paths| (paths.0)(&path));
            let handle = server.load(GltfAssetLabel::Scene(0).from_asset(real));
            let root = commands
                .spawn((Name::new("Foliage Mesh"), EditorOnly, PrototypeRoot, Transform::default(), Visibility::Hidden, WorldAssetRoot(handle)))
                .id();
            let loading = Loading { root, ready: false, since: time.elapsed_secs(), converting: default(), converted: default(), light: default() };
            foliage.prototypes.insert(path, Prototype::Loading(loading));
        }
    }

    // Keep one hidden carrier entity per unique `FoliageType::material` override so
    // `oxide_render::material_graph` compiles and live-reloads it automatically.
    foliage.material_carriers.retain(|path, carrier| {
        if used_materials.contains(path) {
            true
        } else {
            commands.entity(carrier.entity).try_despawn();
            false
        }
    });
    for (entity, _) in &carriers {
        if !foliage.material_carriers.values().any(|c| c.entity == entity) {
            commands.entity(entity).try_despawn();
        }
    }
    for path in used_materials {
        if !foliage.material_carriers.contains_key(&path) {
            let entity = commands
                .spawn((Name::new("Foliage Material"), EditorOnly, FoliageMaterialCarrier, GraphMaterial::new(path.clone())))
                .id();
            foliage.material_carriers.insert(path, MaterialCarrier { entity, state: OverrideState::Waiting });
        }
    }
    let mut changed_materials: HashSet<String> = HashSet::default();
    for (path, carrier) in &mut foliage.material_carriers {
        let compiled = carriers.get(carrier.entity).ok().and_then(|(_, mat)| mat);
        let next = if let Some(mat) = compiled {
            match graph_assets.as_deref().and_then(|a| a.get(mat.id())) {
                Some(asset) if asset.extension.facet_shader.is_some() => OverrideState::Facet(mat.0.clone()),
                Some(_) => OverrideState::Plain,
                None => OverrideState::Waiting,
            }
        } else if graph_state.as_deref().and_then(|s| s.status(path)).is_some_and(|s| s.state == MaterialState::Failed) {
            // Failed graph falls back to plain/error material rather than blocking forever.
            OverrideState::Plain
        } else {
            OverrideState::Waiting
        };
        if carrier.state != next {
            carrier.state = next;
            changed_materials.insert(path.clone());
        }
    }
    if !changed_materials.is_empty() {
        for (key, cell) in &mut foliage.cells {
            let matches = scene
                .get(key.terrain)
                .ok()
                .and_then(|t| terrains.get(&t.asset))
                .and_then(|s| s.def().foliage.get(key.kind))
                .is_some_and(|k| !k.material.is_empty() && changed_materials.contains(&normalize(&k.material)));
            if matches {
                cell.stale = true;
            }
        }
    }

    let off = !facet_use.is_on();
    for (path, prototype) in &mut foliage.prototypes {
        let Prototype::Loading(loading) = prototype else { continue };
        if !loading.ready {
            continue;
        }
        let recent = time.elapsed_secs() - loading.since < FACET_WAIT;
        let virtualized = facet_use.draws(path);
        let mut out = Vec::new();
        let mut waiting = false;
        for (entity, at, facet, mesh, material, graph, graph_mat) in children.iter_descendants(loading.root).filter_map(|e| parts.get(e).ok()) {
            let local = at.affine();
            // Resolve any graph material attached directly to the glTF primitive.
            let mut part_graph: Option<Handle<GraphMaterialAsset>> = None;
            let mut graph_plain_only = false;
            if let Some(graph_source) = graph {
                if let Some(mat) = graph_mat {
                    match graph_assets.as_deref().and_then(|a| a.get(mat.id())) {
                        Some(asset) if asset.extension.facet_shader.is_some() => part_graph = Some(mat.0.clone()),
                        Some(_) => graph_plain_only = true,
                        None if recent => {
                            waiting = true;
                            continue;
                        }
                        None => graph_plain_only = true,
                    }
                } else if graph_state
                    .as_deref()
                    .and_then(|s| s.status(&graph_source.material))
                    .is_some_and(|s| s.state == MaterialState::Failed)
                {
                    graph_plain_only = true;
                } else if recent {
                    waiting = true;
                    continue;
                } else {
                    graph_plain_only = true;
                }
            }
            let mut facet_part = |asset: Handle<FacetAsset>, mesh: u32, graph: Option<Handle<GraphMaterialAsset>>| {
                let material = material.map_or_else(|| standard_materials.add(StandardMaterial::default()), |m| m.0.clone());
                Part { local, top: 0.0, geometry: Geometry::Facet { asset, mesh, material, graph } }
            };
            if let Some(facet) = facet
                && !graph_plain_only
            {
                out.push(facet_part(facet.asset.clone(), facet.mesh, part_graph));
                continue;
            }
            let Some(mesh) = mesh else { continue };
            let mut mesh = mesh.clone();
            if let Some((file, label)) = facet_use.light_version(&mesh.0) {
                let (asset, light) = loading.light.entry(entity).or_insert_with(|| (server.load(file), None));
                if light.is_none() {
                    match facets.as_ref().and_then(|facets| facets.get(asset.id())) {
                        Some(asset) => *light = asset.mesh_index(&label).map(|index| meshes.add(asset.fallback_mesh(index))),
                        None if recent => {
                            waiting = true;
                            continue;
                        }
                        None => {}
                    }
                }
                mesh = light.clone().map_or(mesh, Mesh3d);
            }
            let triangles = meshes.get(&mesh.0).map_or(SOME_TRIANGLES, |mesh| mesh.indices().map_or(mesh.count_vertices(), |indices| indices.len()) as f32 / 3.0);
            let plain = Part { local, top: 0.0, geometry: Geometry::Plain { mesh: mesh.clone(), material: material.cloned(), graph: graph.cloned(), triangles } };
            let Some(facets) = facets.as_mut().filter(|_| !graph_plain_only && !off) else {
                out.push(plain);
                continue;
            };
            if virtualized && recent {
                // Facet is about to take the place of this mesh.
                waiting = true;
                continue;
            }
            if !loading.converted.contains_key(&entity) {
                if !loading.converting.contains_key(&entity) {
                    let Some(data) = meshes.get(&mesh.0).cloned() else {
                        waiting |= recent;
                        continue;
                    };
                    loading.converting.insert(entity, AsyncComputeTaskPool::get().spawn(async move { convert(&data) }));
                }
                let Some(done) = loading.converting.get_mut(&entity).and_then(|task| block_on(future::poll_once(task))) else {
                    waiting = true;
                    continue;
                };
                loading.converting.remove(&entity);
                loading.converted.insert(entity, done.map(|asset| facets.add(asset)));
            }
            out.push(match &loading.converted[&entity] {
                Some(asset) => facet_part(asset.clone(), 0, part_graph),
                None => plain,
            });
        }
        // The wind bends all the pieces of a plant by how high the plant is.
        for part in &mut out {
            let Geometry::Facet { asset, mesh, .. } = &part.geometry else { continue };
            match facets.as_ref().and_then(|facets| facets.get(asset)).and_then(|asset| asset.meshes.get(*mesh as usize)) {
                Some(data) => part.top = top_of(part.local, data.aabb_min.into(), data.aabb_max.into()),
                None => waiting |= recent,
            }
        }
        if !waiting {
            if out.is_empty() {
                warn!("foliage: {path} has nothing to draw");
            }
            *prototype = Prototype::Ready(out);
        }
    }
}

/// The highest point of a box after `local`.
fn top_of(local: Affine3A, min: Vec3, max: Vec3) -> f32 {
    let row = Vec3::new(local.x_axis.z, local.y_axis.z, local.z_axis.z);
    local.translation.z + (row * min).max(row * max).element_sum()
}

/// In a browser nobody can build virtualized geometry, nor draw it: the mesh stays as it is.
#[cfg(target_arch = "wasm32")]
fn convert(_: &Mesh) -> Option<FacetAsset> {
    None
}

/// The virtualized geometry of a mesh that does not have it from the import.
#[cfg(not(target_arch = "wasm32"))]
fn convert(mesh: &Mesh) -> Option<FacetAsset> {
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
    let mut source = dag::SourceMesh { positions, normals, uvs, colors, indices, detail_floor: 0.0 };
    source.validate().ok()?;
    if source.normals.is_empty() {
        source.normals = dag::smooth_normals(&source.positions, &source.indices);
    }
    let dag = dag::build(&mut source);
    let hierarchy = hierarchy::build(&dag);
    let precision = encode::effective_precision(&source, encode::DEFAULT_POSITION_PRECISION);
    let encoded = encode::encode("foliage", &source, &dag, &hierarchy, precision);
    Some(FacetAsset::in_memory(vec![Arc::new(encoded.mesh)], encoded.streaming))
}

fn update_cells(
    mut commands: Commands,
    mut foliage: ResMut<Foliage>,
    terrains: Res<Terrains>,
    scene: Query<(Entity, &Terrain, Ref<GlobalTransform>, &InheritedVisibility)>,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    clearings: Res<Clearings>,
    mut cleared: Local<Clearings>,
) {
    let Foliage { prototypes, cells, painted, material_carriers, search, leaving } = &mut *foliage;
    leaving.swap(0, 1);
    for entity in leaving[0].drain(..) {
        commands.entity(entity).try_despawn();
    }
    let active = cameras.iter().filter(|(camera, _)| camera.is_active).max_by_key(|(camera, _)| camera.order);
    let Some(camera) = active.map(|(_, at)| at.translation()) else { return };
    let state_of = |entity: Entity| terrains.get(&scene.get(entity).ok()?.1.asset);

    // What changed since the last frame.
    let mut known: HashSet<Entity> = HashSet::default();
    let mut edited = false;
    for (entity, terrain, at, _) in &scene {
        let Some(state) = terrains.get(&terrain.asset) else { continue };
        known.insert(entity);
        let current = &state.current;
        let fresh = painted.get(&entity).is_none_or(|own| own.path != state.path || own.generation != state.generation);
        edited |= fresh || current.plants || current.def || at.is_changed() || current.heights.or(current.weights).is_some();
        if fresh || current.plants || current.def {
            let new = Painted::new(state);
            let old = painted.insert(entity, new).unwrap_or_default();
            let new = &painted[&entity];
            for (key, cell) in cells.iter_mut().filter(|(key, _)| key.terrain == entity) {
                cell.stale |= fresh || current.def || key.cells().any(|at| old.at(key.kind, at) != new.at(key.kind, at));
            }
        }
        if at.is_changed() {
            cells.iter_mut().filter(|(key, _)| key.terrain == entity).for_each(|(_, cell)| cell.stale = true);
        }
        if let Some(rect) = [current.heights, current.weights].into_iter().flatten().reduce(|a, b| a.union(b)) {
            // One more sample: the normal also looks at the neighbours.
            let min = cell_of(state.scale().to_local(rect.min.as_vec2() - 1.0));
            let max = cell_of(state.scale().to_local(rect.max.as_vec2() + 1.0));
            for (key, cell) in cells.iter_mut() {
                let first = key.block * key.size;
                cell.stale |= key.terrain == entity && (first + key.size - 1).cmpge(min).all() && first.cmple(max).all();
            }
        }
    }
    painted.retain(|entity, _| known.contains(entity));
    if clearings.is_changed() {
        for (entity, rect) in clearings.changes(&cleared) {
            edited = true;
            for (key, cell) in cells.iter_mut().filter(|(key, _)| key.terrain == entity) {
                let first = (key.block * key.size).as_vec2() * CELL;
                cell.stale |= !rect.intersect(Rect::from_corners(first, first + CELL * key.size as f32)).is_empty();
            }
        }
        *cleared = Clearings::clone(&clearings);
    }
    let clearings = &*clearings;

    // The types with a mesh, and a material when they have their own.
    let can_be_drawn = |def: &oxide_protocol::terrain::FoliageType| {
        matches!(prototypes.get(&normalize(&def.mesh)), Some(Prototype::Ready(parts)) if !parts.is_empty())
            && (def.material.is_empty()
                || !matches!(material_carriers.get(&normalize(&def.material)).map(|c| &c.state), None | Some(OverrideState::Waiting)))
    };
    let now: Vec<(Entity, bool, u64, Vec<bool>)> = scene
        .iter()
        .filter_map(|(entity, terrain, _, visible)| {
            let state = terrains.get(&terrain.asset)?;
            Some((entity, visible.get(), state.generation, state.def().foliage.iter().map(can_be_drawn).collect()))
        })
        .collect();
    if !edited && !search.is_due(camera, &now) && !cells.values().any(|cell| cell.stale) {
        return;
    }
    *search = Search { camera: Some(camera), terrains: now, unfinished: false };

    // The blocks that are needed around the camera.
    let mut wanted: HashMap<CellKey, f32> = HashMap::default();
    for (entity, terrain, at, visible) in &scene {
        let (Some(state), Some(own)) = (terrains.get(&terrain.asset), painted.get(&entity)) else { continue };
        if !visible.get() {
            continue;
        }
        let eye = at.affine().inverse().transform_point3(camera);
        let eye = ground(eye);
        let distance = |block: IVec2, size: i32| {
            let side = CELL * size as f32;
            let min = block.as_vec2() * side;
            eye.distance(eye.clamp(min, min + side))
        };
        let half = Vec2::from(state.def().extent()) * 0.5;
        for (kind, def) in state.def().foliage.iter().enumerate() {
            if !can_be_drawn(def) {
                continue;
            }
            // Normal meshes are an object for each plant however large the block, and small
            // blocks end where the room for them does.
            let plain = matches!(prototypes.get(&normalize(&def.mesh)), Some(Prototype::Ready(parts)) if plain_cost(parts).is_some());
            let size = if plain { 1 } else { block_cells(def) };
            let block_of = |cell: IVec2| cell.div_euclid(IVec2::splat(size));
            for &cell in own.bins[kind].keys() {
                let block = block_of(cell);
                let d = distance(block, size);
                if def.draw_distance <= 0.0 || d < def.draw_distance + SEARCH_AGAIN {
                    wanted.insert(CellKey { terrain: entity, kind, block, size }, d);
                }
            }
            if def.layer.is_empty() {
                continue;
            }
            let reach = grow_distance(def) + SEARCH_AGAIN;
            let (min, max) = (block_of(cell_of((eye - reach).max(-half))), block_of(cell_of((eye + reach).min(half))));
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let block = IVec2::new(x, y);
                    let d = distance(block, size);
                    if d < reach {
                        wanted.insert(CellKey { terrain: entity, kind, block, size }, d);
                    }
                }
            }
        }
    }
    let count = |key: &CellKey| -> f32 {
        let Some(state) = state_of(key.terrain) else { return 0.0 };
        let kind = &state.def().foliage[key.kind];
        let grown = if kind.layer.is_empty() { 0.0 } else { (CELL * key.size as f32).powi(2) / 100.0 * kind.density };
        let painted = &painted[&key.terrain];
        key.cells().map(|cell| painted.at(key.kind, cell).len()).sum::<usize>() as f32 + grown
    };
    let plain: Vec<(CellKey, f32, [f32; 2])> = wanted
        .iter()
        .filter_map(|(key, &distance)| {
            let kind = &state_of(key.terrain)?.def().foliage[key.kind];
            let Some(Prototype::Ready(parts)) = prototypes.get(&normalize(&kind.mesh)) else { return None };
            let cost = plain_cost(parts)?;
            Some((*key, distance, cost.map(|each| each * count(key).min(MAX_PLAIN as f32))))
        })
        .collect();
    for key in too_many(plain) {
        wanted.remove(&key);
    }
    cells.retain(|key, cell| {
        let keep = wanted.contains_key(key);
        if !keep {
            for part in cell.parts.drain(..) {
                commands.entity(part).try_despawn();
            }
        }
        keep
    });

    // The nearest first, while the frame has room.
    let mut missing: Vec<(CellKey, f32)> = wanted.into_iter().filter(|(key, _)| cells.get(key).is_none_or(|cell| cell.stale)).collect();
    if missing.is_empty() {
        return;
    }
    missing.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut budget = PLANTS_PER_FRAME;
    let all = missing.len();
    missing.retain(|(key, _)| {
        if budget <= 0.0 || state_of(key.terrain).is_none() {
            return false;
        }
        budget -= count(key) + 50.0;
        true
    });
    search.unfinished = missing.len() < all;
    let painted = &*painted;
    let results: Vec<(CellKey, Vec<Standing>)> = ComputeTaskPool::get_or_init(Default::default).scope(|scope| {
        for &(key, _) in &missing {
            let (Some(state), Ok((_, _, at, _))) = (state_of(key.terrain), scene.get(key.terrain)) else { continue };
            let world = at.affine();
            scope.spawn(async move {
                let (def, data, scale) = (state.def(), &**state.data(), state.scale());
                let kind = &def.foliage[key.kind];
                let mut plants = Vec::new();
                for cell in key.cells() {
                    let grown = if kind.layer.is_empty() { Vec::new() } else { grow(data, scale, def, key.kind, cell) };
                    let grown = grown.iter().filter(|p| !clearings.has(key.terrain, p.position)).map(|p| (p, grow_distance(kind)));
                    let here = painted[&key.terrain].at(key.kind, cell).iter().map(|p| (p, kind.draw_distance)).chain(grown);
                    let here = here.filter_map(|(p, reach)| transform(data, scale, kind, p, reach));
                    plants.extend(here.map(|plant| Standing { at: world * plant.at, ..plant }));
                }
                (key, plants)
            });
        }
    });

    for (key, plants) in results {
        let Some(state) = state_of(key.terrain) else { continue };
        let kind = &state.def().foliage[key.kind];
        let Some(Prototype::Ready(parts)) = prototypes.get(&normalize(&kind.mesh)) else { continue };
        let cell = cells.entry(key).or_default();
        cell.stale = false;
        cell.plants = plants.len();
        // They stand on what is seen, not on the ground of the physics.
        let relief = state.def().relief();
        let on_ground = OnGround { relief, blend: kind.ground_blend };
        let old_facet = std::mem::replace(&mut cell.facet, false);
        let mut old = std::mem::take(&mut cell.parts).into_iter();
        let override_state = (!kind.material.is_empty())
            .then(|| material_carriers.get(&normalize(&kind.material)).map(|c| c.state.clone()))
            .flatten();
        let all_facet = parts.iter().all(|p| matches!(p.geometry, Geometry::Facet { .. }))
            && !matches!(override_state, Some(OverrideState::Plain));
        cell.facet = all_facet;
        let top = parts.iter().fold(0.0f32, |top, part| top.max(part.top));
        for part in parts.iter().filter(|_| !plants.is_empty()) {
            let Geometry::Facet { asset, mesh, material, graph } = &part.geometry else {
                let override_graph = (!kind.material.is_empty()).then(|| GraphMaterial::new(kind.material.clone()));
                cell.parts.push(spawn_plain(&mut commands, part, override_graph.as_ref(), &plants, kind.cast_shadows));
                continue;
            };
            let graph_material = match &override_state {
                Some(OverrideState::Facet(handle)) => Some(handle.clone()),
                Some(OverrideState::Plain) => None,
                _ => graph.clone(),
            };
            let instances = plants
                .iter()
                .map(|plant| {
                    let world_from_local = plant.at * part.local;
                    let offset = Vec3::from(plant.at.translation - world_from_local.translation).truncate();
                    BulkInstance { world_from_local, draw_distance: plant.reach, foot: Foot { offset, steep: plant.steep, tall: top * plant.at.z_axis.length() } }
                })
                .collect();
            let instances = FacetInstances {
                asset: asset.clone(),
                mesh: *mesh,
                material: material.clone(),
                graph_material,
                instances: Arc::new(instances),
                cast_shadows: kind.cast_shadows,
                wind: kind.wind.max(0.0),
                color_variation: kind.color_variation.clamp(0.0, 0.5),
                subsurface: kind.subsurface.clamp(0.0, 1.0),
                on_ground,
            };
            // With only Facet pieces the previous entities are reused: the block does not
            // disappear even for a frame while the terrain is edited. The new ones are seen at
            // once, as the ground they stand on.
            let reused = if all_facet && old_facet { old.next() } else { None };
            let entity = reused.unwrap_or_else(|| commands.spawn((EditorOnly, shown(true))).id());
            commands.entity(entity).try_insert(instances);
            cell.parts.push(entity);
        }
        // Facet draws its new pieces at once, the others take their time.
        if all_facet && old_facet {
            old.for_each(|entity| commands.entity(entity).try_despawn());
        } else {
            leaving[0].extend(old);
        }
    }
}

/// What a plant costs as normal meshes: its pieces and their triangles. `None` when Facet
/// draws all of it.
fn plain_cost(parts: &[Part]) -> Option<[f32; 2]> {
    let cost = parts.iter().fold([0.0, 0.0], |[pieces, triangles], part| match &part.geometry {
        Geometry::Plain { triangles: own, .. } => [pieces + 1.0, triangles + own],
        Geometry::Facet { .. } => [pieces, triangles],
    });
    (cost[0] > 0.0).then_some(cost)
}

/// Normal meshes cost much more than what Facet draws: the blocks that are left out, once
/// the nearest have taken all there is. A kind of plant ends at a distance, without holes;
/// the others go on while there is room for them.
fn too_many(mut blocks: Vec<(CellKey, f32, [f32; 2])>) -> Vec<CellKey> {
    blocks.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut left = [MAX_PLAIN_PIECES, MAX_PLAIN_TRIANGLES];
    let mut ended: HashSet<(Entity, usize)> = HashSet::default();
    blocks.retain(|(key, _, cost)| {
        let kind = (key.terrain, key.kind);
        if ended.contains(&kind) || cost.iter().zip(left).any(|(cost, left)| *cost > left) {
            ended.insert(kind);
            return true;
        }
        left.iter_mut().zip(cost).for_each(|(left, cost)| *left -= cost);
        false
    });
    blocks.into_iter().map(|(key, ..)| key).collect()
}

/// The plants of a block as normal meshes, for translucent graph materials or where Facet is off.
fn spawn_plain(commands: &mut Commands, part: &Part, override_graph: Option<&GraphMaterial>, plants: &[Standing], shadows: bool) -> Entity {
    let root = commands.spawn((EditorOnly, Transform::default(), Visibility::default())).id();
    let Geometry::Plain { mesh, material, graph, .. } = &part.geometry else { return root };
    for Standing { at, reach: distance, .. } in plants.iter().take(MAX_PLAIN) {
        let at = Transform::from_matrix(Mat4::from(*at * part.local));
        let mut plant = commands.spawn((EditorOnly, ChildOf(root), mesh.clone(), at, bevy::picking::Pickable::IGNORE));
        if let Some(graph) = override_graph.or(graph.as_ref()) {
            plant.insert(graph.clone());
        } else if let Some(material) = material {
            plant.insert(material.clone());
        }
        if *distance > 0.0 {
            // The renderer has room for 65,535 different distances, and each plant has its own.
            plant.insert(VisibilityRange::abrupt(0.0, (*distance / 4.0).ceil() * 4.0));
        }
        if !shadows {
            plant.insert(bevy::light::NotShadowCaster);
        }
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foliage_systems_have_no_access_conflicts() {
        IntoSystem::into_system(update_prototypes).initialize(&mut World::new());
        IntoSystem::into_system(update_cells).initialize(&mut World::new());
    }

    #[test]
    fn normal_meshes_end_where_the_room_for_them_does() {
        let key = |kind, x| CellKey { terrain: Entity::PLACEHOLDER, kind, block: IVec2::new(x, 0), size: 1 };
        let trees = |x| (key(0, x), x as f32 * 32.0, [100.0, MAX_PLAIN_TRIANGLES * 0.4]);
        let grass = |x| (key(1, x), x as f32 * 32.0, [1000.0, 1000.0]);
        let left_out = too_many((0..8).rev().flat_map(|x| [trees(x), grass(x)]).collect());
        let ends = |kind| left_out.iter().filter(|key| key.kind == kind).map(|key| key.block.x).min();
        assert_eq!((ends(0), ends(1)), (Some(2), None), "two blocks of trees, all the grass");
        assert_eq!(left_out.len(), 6, "and no tree further away");
        assert!(too_many(Vec::new()).is_empty());
    }

    #[test]
    fn a_plant_is_as_high_as_its_highest_piece() {
        let (min, max) = (Vec3::new(-1.0, -2.0, -0.5), Vec3::new(1.0, 2.0, 6.0));
        assert_eq!(top_of(Affine3A::IDENTITY, min, max), 6.0);
        // On its side the width is what counts, upside down the foot.
        let on_its_side = Affine3A::from_rotation_x(std::f32::consts::FRAC_PI_2);
        assert!((top_of(on_its_side, min, max) - 2.0).abs() < 1e-5);
        let upside_down = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_x(std::f32::consts::PI), Vec3::Z * 3.0);
        assert!((top_of(upside_down, min, max) - 4.0).abs() < 1e-5);
    }

    #[test]
    fn the_blocks_are_looked_for_again_when_something_moved() {
        let terrain = |generation: u64, ready: bool| vec![(Entity::PLACEHOLDER, true, generation, vec![ready])];
        assert!(Search::default().is_due(Vec3::ZERO, &[]), "the first time");
        let search = Search { camera: Some(Vec3::ZERO), terrains: terrain(1, false), unfinished: false };
        let near = Vec3::X * (SEARCH_AGAIN * 0.9);
        assert!(!search.is_due(near, &terrain(1, false)));
        assert!(search.is_due(Vec3::X * SEARCH_AGAIN, &terrain(1, false)), "the camera went on");
        assert!(search.is_due(near, &terrain(2, false)) && search.is_due(near, &terrain(1, true)) && search.is_due(near, &[]));
        assert!(Search { unfinished: true, ..search }.is_due(near, &terrain(1, false)));
    }

    /// A plant that is edited stays in view: in every frame there is the old one or the new.
    #[test]
    fn plants_do_not_blink_when_the_ground_is_edited() {
        use crate::core::journal::Dirty;
        use bevy::camera::visibility::{NoCpuCulling, VisibilityPlugin};

        for facet in [true, false] {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy::transform::TransformPlugin, VisibilityPlugin));
            crate::render::order_systems(&mut app);
            app.init_asset::<Mesh>()
                .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
                .init_resource::<Terrains>()
                .init_resource::<Foliage>()
                .init_resource::<Clearings>()
                .add_systems(PostUpdate, crate::store::begin_frame.in_set(crate::TerrainSystems::Begin))
                .add_systems(PostUpdate, update_cells.in_set(crate::TerrainSystems::Follow));
            let kind = oxide_protocol::terrain::FoliageType { name: "Tree".into(), mesh: "tree.glb".into(), ..default() };
            let def = oxide_protocol::terrain::TerrainDef { chunks: [1, 1], foliage: vec![kind], ..default() };
            app.world_mut().resource_mut::<Terrains>().insert("t.oxterrain", def, None);
            let geometry = if facet {
                Geometry::Facet { asset: default(), mesh: 0, material: default(), graph: None }
            } else {
                Geometry::Plain { mesh: default(), material: Some(default()), graph: None, triangles: 100.0 }
            };
            let part = Part { local: Affine3A::IDENTITY, top: 1.0, geometry };
            app.world_mut().resource_mut::<Foliage>().prototypes.insert("tree.glb".into(), Prototype::Ready(vec![part]));
            app.world_mut().spawn(Terrain::new("t.oxterrain"));
            app.world_mut().spawn((Camera3d::default(), NoCpuCulling, Transform::default()));

            let place = Vec2::new(5.0, 6.0);
            let mut plants = app.world_mut().query::<(&ViewVisibility, &GlobalTransform, &Mesh3d)>();
            let mut blocks = app.world_mut().query::<(&InheritedVisibility, &FacetInstances)>();
            let mut seen = |app: &mut App| {
                let world = app.world();
                let plain = plants.iter(world).filter(|(seen, at, _)| seen.get() && at.translation().truncate() == place).count();
                plain + blocks.iter(world).filter(|(seen, block)| seen.get() && block.instances.len() == 1).count()
            };
            for frame in 0..14u32 {
                if frame % 4 != 3 && frame < 10 {
                    let mut terrains = app.world_mut().resource_mut::<Terrains>();
                    terrains.get_mut("t.oxterrain").unwrap().edit(|data, _| {
                        let plant = PaintedPlant { position: place, scale: 1.0 + frame as f32 * 0.1, yaw: 0.0 };
                        data.plants.insert("Tree".into(), vec![plant]);
                        Dirty { plants: true, ..default() }
                    });
                }
                app.update();
                let count = seen(&mut app);
                if facet {
                    assert_eq!(count, 1, "frame {frame}");
                } else {
                    // Normal meshes are there from the second frame on.
                    assert!(count > 0 || frame == 0, "frame {frame}: no plant");
                }
            }
            assert_eq!(seen(&mut app), 1, "nothing is left behind");
        }
    }
}
