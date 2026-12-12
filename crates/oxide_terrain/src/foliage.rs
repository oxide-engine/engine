//! La vegetazione nella scena.
//!
//! Le piante stanno a blocchi ([`CELL`] metri di lato): attorno alla camera si
//! preparano quelli che mancano, i più vicini per primi e pochi per frame; chi
//! resta indietro si toglie. Ogni pezzo della mesh di una pianta è un gruppo di
//! istanze di Facet, quindi decine di migliaia di piante costano poche entità.
//!
//! La mesh arriva da una copia nascosta del glTF: così materiali, geometria
//! virtualizzata e reimport funzionano come per gli altri oggetti. I pezzi
//! senza geometria virtualizzata si convertono al volo; quelli con un materiale
//! a grafo, che Facet non disegna, diventano mesh normali.

use crate::core::data::PaintedPlant;
use crate::core::foliage::{CELL, cell_of, grow, grow_distance, transform};
use crate::store::{Terrain, TerrainState, Terrains, normalize};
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
use oxide_render::facet::core::{dag, encode, hierarchy};
use oxide_render::facet::{BulkInstance, FacetAsset, FacetInstances, FacetMesh3d, FacetSources};
use oxide_render::material_graph::GraphMaterial;
use std::sync::Arc;

/// Piante preparate in un frame, circa.
const PLANTS_PER_FRAME: f32 = 24_000.0;
/// Piante come mesh normali in un blocco, al massimo.
const MAX_PLAIN: usize = 2_000;
/// Quanto si aspetta la geometria virtualizzata di una mesh, in secondi.
const FACET_WAIT: f32 = 20.0;

/// Come il gioco chiama un file del Content (dopo un reimport cambia nome).
#[derive(Resource, Clone)]
pub struct AssetPaths(pub Arc<dyn Fn(&str) -> String + Send + Sync>);

#[derive(Clone)]
enum Geometry {
    Facet { asset: Handle<FacetAsset>, mesh: u32, material: Handle<StandardMaterial> },
    Plain { mesh: Mesh3d, material: Option<MeshMaterial3d<StandardMaterial>>, graph: Option<GraphMaterial> },
}

#[derive(Clone)]
struct Part {
    local: Affine3A,
    geometry: Geometry,
}

/// La copia nascosta di un glTF, da cui si prendono i pezzi.
struct Loading {
    root: Entity,
    ready: bool,
    since: f32,
    converting: HashMap<Entity, Task<Option<FacetAsset>>>,
    /// `None`: la mesh non si può virtualizzare.
    converted: HashMap<Entity, Option<Handle<FacetAsset>>>,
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
    cell: IVec2,
}

#[derive(Default)]
struct Cell {
    /// Un'entità per pezzo della mesh.
    parts: Vec<Entity>,
    plants: usize,
    /// Da rifare: il terreno o le piante sotto sono cambiati.
    stale: bool,
}

/// Le piante dipinte di un terreno, per tipo e per blocco.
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
}

impl Foliage {
    /// Piante presenti adesso attorno alla camera.
    pub fn plants(&self, terrain: Entity) -> usize {
        self.cells.iter().filter(|(key, _)| key.terrain == terrain).map(|(_, cell)| cell.plants).sum()
    }

    /// Il file è cambiato: la mesh si riprende da capo, e le piante con lei.
    /// `false` se nessuna pianta lo usa.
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
);

/// Carica le mesh che servono e ne ricava i pezzi da disegnare.
#[allow(clippy::too_many_arguments)]
fn update_prototypes(
    mut commands: Commands,
    mut foliage: ResMut<Foliage>,
    terrains: Res<Terrains>,
    scene: Query<&Terrain>,
    roots: Query<Entity, With<PrototypeRoot>>,
    server: Res<AssetServer>,
    paths: Option<Res<AssetPaths>>,
    sources: Option<Res<FacetSources>>,
    time: Res<Time<Real>>,
    children: Query<&Children>,
    parts: Query<PartData>,
    meshes: Res<Assets<Mesh>>,
    mut facets: Option<ResMut<Assets<FacetAsset>>>,
    mut standard_materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut used: HashSet<String> = HashSet::default();
    for terrain in &scene {
        if let Some(state) = terrains.get(&terrain.asset) {
            used.extend(state.def().foliage.iter().map(|kind| normalize(&kind.mesh)).filter(|mesh| !mesh.is_empty()));
        }
    }
    foliage.prototypes.retain(|path, _| used.contains(path));
    // Copie rimaste da file tolti o ricaricati.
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
            let loading = Loading { root, ready: false, since: time.elapsed_secs(), converting: default(), converted: default() };
            foliage.prototypes.insert(path, Prototype::Loading(loading));
        }
    }

    let off = std::env::args().any(|a| a == "--facet-off");
    for (path, prototype) in &mut foliage.prototypes {
        let Prototype::Loading(loading) = prototype else { continue };
        if !loading.ready {
            continue;
        }
        let recent = time.elapsed_secs() - loading.since < FACET_WAIT;
        let virtualized = sources.as_ref().is_some_and(|s| s.0.contains(path));
        let mut out = Vec::new();
        let mut waiting = false;
        for (entity, at, facet, mesh, material, graph) in children.iter_descendants(loading.root).filter_map(|e| parts.get(e).ok()) {
            let local = at.affine();
            let mut facet_part = |asset: Handle<FacetAsset>, mesh: u32| {
                let material = material.map_or_else(|| standard_materials.add(StandardMaterial::default()), |m| m.0.clone());
                Part { local, geometry: Geometry::Facet { asset, mesh, material } }
            };
            if let Some(facet) = facet {
                out.push(facet_part(facet.asset.clone(), facet.mesh));
                continue;
            }
            let Some(mesh) = mesh else { continue };
            let plain = Part { local, geometry: Geometry::Plain { mesh: mesh.clone(), material: material.cloned(), graph: graph.cloned() } };
            let Some(facets) = facets.as_mut().filter(|_| graph.is_none() && !off) else {
                out.push(plain);
                continue;
            };
            if virtualized && recent {
                // Facet sta per prendere il posto di questa mesh.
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
                Some(asset) => facet_part(asset.clone(), 0),
                None => plain,
            });
        }
        if !waiting {
            if out.is_empty() {
                warn!("foliage: {path} has nothing to draw");
            }
            *prototype = Prototype::Ready(out);
        }
    }
}

/// La geometria virtualizzata di una mesh che non l'ha dall'import.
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
    let mut source = dag::SourceMesh { positions, normals, uvs, colors, indices };
    source.validate().ok()?;
    if source.normals.is_empty() {
        source.normals = dag::smooth_normals(&source.positions, &source.indices);
    }
    let dag = dag::build(&source);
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
) {
    let Foliage { prototypes, cells, painted } = &mut *foliage;
    let active = cameras.iter().filter(|(camera, _)| camera.is_active).max_by_key(|(camera, _)| camera.order);
    let Some(camera) = active.map(|(_, at)| at.translation()) else { return };
    let state_of = |entity: Entity| terrains.get(&scene.get(entity).ok()?.1.asset);

    // Ciò che è cambiato dall'ultimo frame.
    let mut known: HashSet<Entity> = HashSet::default();
    for (entity, terrain, at, _) in &scene {
        let Some(state) = terrains.get(&terrain.asset) else { continue };
        known.insert(entity);
        let current = &state.current;
        let fresh = painted.get(&entity).is_none_or(|own| own.path != state.path || own.generation != state.generation);
        if fresh || current.plants || current.def {
            let new = Painted::new(state);
            let old = painted.insert(entity, new).unwrap_or_default();
            let new = &painted[&entity];
            for (key, cell) in cells.iter_mut().filter(|(key, _)| key.terrain == entity) {
                cell.stale |= fresh || current.def || old.at(key.kind, key.cell) != new.at(key.kind, key.cell);
            }
        }
        if at.is_changed() {
            cells.iter_mut().filter(|(key, _)| key.terrain == entity).for_each(|(_, cell)| cell.stale = true);
        }
        if let Some(rect) = [current.heights, current.weights].into_iter().flatten().reduce(|a, b| a.union(b)) {
            // Un campione in più: la normale guarda anche i vicini.
            let min = cell_of(state.scale().to_local(rect.min.as_vec2() - 1.0));
            let max = cell_of(state.scale().to_local(rect.max.as_vec2() + 1.0));
            for (key, cell) in cells.iter_mut() {
                cell.stale |= key.terrain == entity && key.cell.cmpge(min).all() && key.cell.cmple(max).all();
            }
        }
    }
    painted.retain(|entity, _| known.contains(entity));

    // I blocchi che servono attorno alla camera.
    let mut wanted: HashMap<CellKey, f32> = HashMap::default();
    for (entity, terrain, at, visible) in &scene {
        let (Some(state), Some(own)) = (terrains.get(&terrain.asset), painted.get(&entity)) else { continue };
        if !visible.get() {
            continue;
        }
        let eye = at.affine().inverse().transform_point3(camera);
        let eye = ground(eye);
        let distance = |cell: IVec2| {
            let min = cell.as_vec2() * CELL;
            eye.distance(eye.clamp(min, min + CELL))
        };
        let half = Vec2::from(state.def().extent()) * 0.5;
        for (kind, def) in state.def().foliage.iter().enumerate() {
            if !matches!(prototypes.get(&normalize(&def.mesh)), Some(Prototype::Ready(parts)) if !parts.is_empty()) {
                continue;
            }
            for &cell in own.bins[kind].keys() {
                let d = distance(cell);
                if def.draw_distance <= 0.0 || d < def.draw_distance {
                    wanted.insert(CellKey { terrain: entity, kind, cell }, d);
                }
            }
            if def.layer.is_empty() {
                continue;
            }
            let reach = grow_distance(def);
            let (min, max) = (cell_of((eye - reach).max(-half)), cell_of((eye + reach).min(half)));
            for y in min.y..=max.y {
                for x in min.x..=max.x {
                    let cell = IVec2::new(x, y);
                    let d = distance(cell);
                    if d < reach {
                        wanted.insert(CellKey { terrain: entity, kind, cell }, d);
                    }
                }
            }
        }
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

    // I più vicini per primi, finché il frame ha posto.
    let mut missing: Vec<(CellKey, f32)> = wanted.into_iter().filter(|(key, _)| cells.get(key).is_none_or(|cell| cell.stale)).collect();
    if missing.is_empty() {
        return;
    }
    missing.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut budget = PLANTS_PER_FRAME;
    missing.retain(|(key, _)| {
        let Some(state) = state_of(key.terrain).filter(|_| budget > 0.0) else { return false };
        let kind = &state.def().foliage[key.kind];
        let grown = if kind.layer.is_empty() { 0.0 } else { CELL * CELL / 100.0 * kind.density };
        budget -= painted[&key.terrain].at(key.kind, key.cell).len() as f32 + grown + 50.0;
        true
    });
    let painted = &*painted;
    let results: Vec<(CellKey, Vec<(Affine3A, f32)>)> = ComputeTaskPool::get_or_init(Default::default).scope(|scope| {
        for &(key, _) in &missing {
            let (Some(state), Ok((_, _, at, _))) = (state_of(key.terrain), scene.get(key.terrain)) else { continue };
            let world = at.affine();
            scope.spawn(async move {
                let (def, data, scale) = (state.def(), &**state.data(), state.scale());
                let kind = &def.foliage[key.kind];
                let grown = if kind.layer.is_empty() { Vec::new() } else { grow(data, scale, def, key.kind, key.cell) };
                let grown = grown.iter().map(|p| (p, grow_distance(kind)));
                let plants = painted[&key.terrain].at(key.kind, key.cell).iter().map(|p| (p, kind.draw_distance)).chain(grown);
                let plants = plants.filter_map(|(p, reach)| transform(data, scale, kind, p, reach));
                (key, plants.map(|(local, distance)| (world * local, distance)).collect())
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
        let mut old = std::mem::take(&mut cell.parts).into_iter();
        for part in parts.iter().filter(|_| !plants.is_empty()) {
            let Geometry::Facet { asset, mesh, material } = &part.geometry else {
                cell.parts.push(spawn_plain(&mut commands, part, &plants, kind.cast_shadows));
                continue;
            };
            let instances = plants
                .iter()
                .map(|(at, draw_distance)| BulkInstance { world_from_local: *at * part.local, draw_distance: *draw_distance })
                .collect();
            let instances = FacetInstances {
                asset: asset.clone(),
                mesh: *mesh,
                material: material.clone(),
                instances: Arc::new(instances),
                cast_shadows: kind.cast_shadows,
                wind: kind.wind.max(0.0),
            };
            // Con soli pezzi Facet le entità di prima si riusano: il blocco non
            // sparisce nemmeno per un frame mentre si modifica il terreno.
            let reused = if parts.iter().all(|p| matches!(p.geometry, Geometry::Facet { .. })) { old.next() } else { None };
            let entity = reused.unwrap_or_else(|| commands.spawn(EditorOnly).id());
            commands.entity(entity).try_insert(instances);
            cell.parts.push(entity);
        }
        for entity in old {
            commands.entity(entity).try_despawn();
        }
    }
}

/// Le piante di un blocco come mesh normali, per i materiali a grafo.
fn spawn_plain(commands: &mut Commands, part: &Part, plants: &[(Affine3A, f32)], shadows: bool) -> Entity {
    let root = commands.spawn((EditorOnly, Transform::default(), Visibility::default())).id();
    let Geometry::Plain { mesh, material, graph } = &part.geometry else { return root };
    for (at, distance) in plants.iter().take(MAX_PLAIN) {
        let at = Transform::from_matrix(Mat4::from(*at * part.local));
        let mut plant = commands.spawn((EditorOnly, ChildOf(root), mesh.clone(), at, bevy::picking::Pickable::IGNORE));
        if let Some(graph) = graph {
            plant.insert(graph.clone());
        } else if let Some(material) = material {
            plant.insert(material.clone());
        }
        if *distance > 0.0 {
            plant.insert(VisibilityRange::abrupt(0.0, *distance));
        }
        if !shadows {
            plant.insert(bevy::light::NotShadowCaster);
        }
    }
    root
}
