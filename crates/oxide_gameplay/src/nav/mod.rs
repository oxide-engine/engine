//! Navmesh, ricerca del percorso e agenti che la seguono.
//!
//! - La navmesh si genera dai collider **statici** di `oxide_physics` (più i
//!   collider senza `RigidBody`), escluse le entità con [`NavMeshIgnore`], i
//!   sensori e i personaggi. Come la si genera è in [`build`].
//! - Si rigenera da sola quando i collider statici cambiano (con
//!   `auto_rebuild`, dopo un attimo di calma) o con il messaggio
//!   [`RebuildNavMesh`]. La geometria si copia sul thread principale, il
//!   calcolo gira nel pool asincrono e le colonne in parallelo sul pool di
//!   calcolo; finché non è pronta resta valida quella vecchia.
//! - [`CurrentNavMesh`] è la navmesh attuale, immutabile e condivisa:
//!   [`NavMesh::find_path`] si chiama da qualunque thread.
//! - Un [`NavAgent`] con una destinazione calcola il percorso (in parallelo
//!   con gli altri agenti) e lo segue: scrive la velocità nel
//!   `CharacterInput` del character controller, se c'è, altrimenti sposta il
//!   `Transform`.
//! - [`NavMeshSettings::debug_draw`] disegna navmesh e percorsi (anche con il
//!   metodo BRP `oxide.nav.debug_draw`).

pub mod build;
mod path;

use std::sync::Arc;

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_axes::{UP, facing, ground, over_ground};
use oxide_physics::{CharacterController, CharacterInput, Collider, HeightfieldCollider, RigidBody, Sensor};

pub use build::{NavCache, NavGeometry, NavShape};
use build::Grid;

use crate::flow::GameplaySystems;

/// Collegamento assente.
pub const NO_LINK: u32 = u32::MAX;

/// Parametri della navmesh e dell'agente per cui è fatta.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct NavMeshSettings {
    /// Lato delle celle (m). Più piccolo = più preciso e più lento.
    pub cell_size: f32,
    /// Raggio dell'agente: la navmesh resta a questa distanza dai muri.
    pub agent_radius: f32,
    /// Spazio libero che serve sopra una superficie.
    pub agent_height: f32,
    /// Dislivello massimo fra celle vicine (gradini).
    pub step_height: f32,
    /// Pendenza massima calpestabile.
    pub max_slope_degrees: f32,
    /// Limiti calcolati dai collider (falso: `bounds_min`/`bounds_max`).
    pub auto_bounds: bool,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// Rigenera quando cambiano i collider statici.
    pub auto_rebuild: bool,
    /// Disegna navmesh e percorsi degli agenti.
    pub debug_draw: bool,
}

impl Default for NavMeshSettings {
    fn default() -> Self {
        Self {
            cell_size: 0.25,
            agent_radius: 0.4,
            agent_height: 1.6,
            step_height: 0.3,
            max_slope_degrees: 40.0,
            auto_bounds: true,
            bounds_min: Vec3::splat(-50.0),
            bounds_max: Vec3::splat(50.0),
            auto_rebuild: true,
            debug_draw: false,
        }
    }
}

/// Un quadrilatero della navmesh (per il debug draw e per l'editor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPolygon {
    pub corners: [Vec3; 4],
}

/// La navmesh: superfici calpestabili su una griglia, con i collegamenti.
#[derive(Clone, Debug)]
pub struct NavMesh {
    pub settings: NavMeshSettings,
    pub(crate) grid: Option<Grid>,
    /// Per colonna: primo nodo e quanti.
    pub(crate) columns: Vec<(u32, u8)>,
    /// Altezza della superficie di ogni nodo.
    pub(crate) heights: Vec<f32>,
    /// Indice della colonna di ogni nodo.
    pub(crate) owners: Vec<u32>,
    /// Neighbours in the 4 directions (+x, +y, -x, -y) or [`NO_LINK`].
    pub(crate) links: Vec<[u32; 4]>,
    /// Nodi tolti dall'erosione.
    pub(crate) removed: Vec<bool>,
    /// Componente connessa di ogni nodo.
    pub(crate) regions: Vec<u32>,
    pub polygons: Vec<NavPolygon>,
    /// Tempo di generazione (ms).
    pub build_ms: f32,
    /// Cresce a ogni nuova navmesh: gli agenti ricalcolano i percorsi.
    pub generation: u64,
}

impl NavMesh {
    pub fn empty(settings: NavMeshSettings) -> Self {
        Self {
            settings,
            grid: None,
            columns: Vec::new(),
            heights: Vec::new(),
            owners: Vec::new(),
            links: Vec::new(),
            removed: Vec::new(),
            regions: Vec::new(),
            polygons: Vec::new(),
            build_ms: 0.0,
            generation: 0,
        }
    }

    pub(crate) fn column_nodes(&self, x: usize, y: usize) -> impl Iterator<Item = u32> + '_ {
        let grid = self.grid.expect("griglia presente");
        let (start, count) = self.columns[y * grid.width + x];
        start..start + count as u32
    }

    /// The column of a node, as (x, y).
    pub(crate) fn node_column(&self, node: u32) -> (usize, usize) {
        let width = self.grid.expect("griglia presente").width;
        let index = self.owners[node as usize] as usize;
        (index % width, index / width)
    }

    pub(crate) fn is_removed(&self, node: u32) -> bool {
        self.removed.get(node as usize).copied().unwrap_or(false)
    }

    /// Centro della cella del nodo, all'altezza della superficie.
    pub fn node_position(&self, node: u32) -> Vec3 {
        let grid = self.grid.expect("griglia presente");
        let (x, y) = self.node_column(node);
        let at = grid.origin + (Vec2::new(x as f32, y as f32) + 0.5) * grid.cell;
        over_ground(at, self.heights[node as usize])
    }

    /// Nodi calpestabili dopo l'erosione.
    pub fn walkable_nodes(&self) -> usize {
        (0..self.heights.len()).filter(|&n| !self.is_removed(n as u32)).count()
    }

    pub fn region_count(&self) -> usize {
        self.regions.iter().filter(|&&r| r != NO_LINK).max().map_or(0, |&m| m as usize + 1)
    }

    /// La superficie sotto `p` è sulla navmesh?
    pub fn is_on_mesh(&self, p: Vec3) -> bool {
        self.nearest_node(p, 0.0).is_some()
    }

    /// Size of the grid (cells along x and y) and side of a cell.
    pub fn grid_size(&self) -> Option<(usize, usize, f32)> {
        self.grid.map(|g| (g.width, g.depth, g.cell))
    }
}

/// La navmesh attuale. Si clona l'`Arc` per usarla da altri thread.
#[derive(Resource, Clone, Deref)]
pub struct CurrentNavMesh(pub Arc<NavMesh>);

/// Stato della navmesh, leggibile da inspector e BRP.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct NavMeshStatus {
    pub generation: u64,
    pub building: bool,
    pub shapes: usize,
    pub width: usize,
    pub depth: usize,
    pub surfaces: usize,
    pub walkable: usize,
    pub regions: usize,
    pub polygons: usize,
    pub build_ms: f32,
}

/// Esclude un collider dalla navmesh.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct NavMeshIgnore;

/// Chiede di rigenerare la navmesh.
#[derive(Message, Clone, Debug, Default)]
pub struct RebuildNavMesh;

/// Un agente che si muove sulla navmesh.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(NavPath)]
pub struct NavAgent {
    /// Velocità di crociera (m/s).
    pub speed: f32,
    /// Dove andare (`None` = fermo).
    pub destination: Option<Vec3>,
    /// Arrivato entro questa distanza dalla destinazione.
    pub arrive_distance: f32,
    /// Ogni quanto ricalcolare il percorso se la destinazione si sposta.
    pub repath_secs: f32,
    /// Turns the front of the entity (+X) towards where it goes.
    pub face_movement: bool,
    /// Senza character controller: altezza dell'origine dell'entità sopra la
    /// superficie (per esempio il raggio di una sfera).
    pub height_offset: f32,
}

impl Default for NavAgent {
    fn default() -> Self {
        Self { speed: 3.0, destination: None, arrive_distance: 0.3, repath_secs: 0.4, face_movement: true, height_offset: 0.0 }
    }
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavPathStatus {
    #[default]
    Idle,
    Following,
    Arrived,
    /// Destinazione fuori dalla navmesh o in un'altra regione.
    Unreachable,
}

/// Il percorso che un [`NavAgent`] sta seguendo.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct NavPath {
    pub points: Vec<Vec3>,
    /// Indice del prossimo punto.
    pub next: usize,
    pub status: NavPathStatus,
    /// La destinazione per cui è stato calcolato.
    pub goal: Vec3,
    /// Secondi dall'ultimo calcolo.
    pub age_secs: f32,
    /// La velocità voluta in questo frame.
    pub velocity: Vec3,
    #[reflect(ignore)]
    generation: u64,
}

/// I sistemi della navigazione in `Update`, dopo il gameplay (che sceglie le
/// destinazioni).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavSystems;

#[derive(Resource, Default)]
struct NavBuild {
    task: Option<Task<(NavMesh, NavCache)>>,
    /// Le colonne dell'ultima generazione (il task le prende e le rende).
    cache: NavCache,
    /// Momento (tempo reale) dell'ultima modifica non ancora generata.
    dirty_since: Option<f32>,
    generation: u64,
    shapes: usize,
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<NavMeshSettings>()
        .init_resource::<NavMeshStatus>()
        .init_resource::<NavBuild>()
        .insert_resource(CurrentNavMesh(Arc::new(NavMesh::empty(NavMeshSettings::default()))))
        .add_message::<RebuildNavMesh>()
        .configure_sets(Update, NavSystems.after(GameplaySystems))
        .add_systems(Update, (finish_build, plan_paths, follow_paths).chain().in_set(NavSystems))
        // Dopo la propagazione dei transform: servono i `GlobalTransform` veri.
        .add_systems(PostUpdate, (mark_dirty, start_build).chain().after(TransformSystems::Propagate));
    if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
        app.add_systems(PostUpdate, debug_draw);
    }
}

type StaticColliders<'w, 's> = Query<
    'w,
    's,
    (&'static Collider, Option<&'static RigidBody>, &'static GlobalTransform, Option<&'static Mesh3d>),
    (Without<NavMeshIgnore>, Without<Sensor>, Without<CharacterController>),
>;

type Heightfields<'w, 's> = Query<'w, 's, (&'static HeightfieldCollider, &'static GlobalTransform), (Without<NavMeshIgnore>, Without<Sensor>)>;

fn is_static(body: Option<&RigidBody>) -> bool {
    matches!(body, None | Some(RigidBody::Static))
}

/// Copia la geometria dei collider statici (thread principale).
pub fn gather_geometry(colliders: &StaticColliders, heightfields: &Heightfields, meshes: Option<&Assets<Mesh>>) -> NavGeometry {
    // I pezzi di terreno si condividono, non si copiano.
    let mut shapes: Vec<NavShape> = heightfields
        .iter()
        .filter_map(|(collider, global)| NavShape::heightfield(collider.field.clone(), global.affine()))
        .collect();
    for (collider, body, global, mesh) in colliders.iter() {
        if !is_static(body) {
            continue;
        }
        let (scale, rotation, center) = global.to_scale_rotation_translation();
        let scale = scale.abs();
        let radial = scale.x.max(scale.y);
        let shape = match *collider {
            Collider::Cuboid { size } => NavShape::Box { center, rotation, half: size * scale / 2.0 },
            Collider::Sphere { radius } => NavShape::Sphere { center, radius: radius * scale.max_element() },
            Collider::Capsule { radius, height } => {
                let r = radius * radial;
                let half = (height * scale.z / 2.0 - r).max(0.0);
                let axis = rotation * UP * half;
                NavShape::Capsule { a: center - axis, b: center + axis, radius: r }
            }
            Collider::Cylinder { radius, height } => {
                NavShape::Cylinder { center, rotation, half_height: height * scale.z / 2.0, radius: radius * radial }
            }
            Collider::ConvexFromMesh | Collider::TrimeshFromMesh => {
                let Some(mesh) = mesh.zip(meshes).and_then(|(handle, meshes)| meshes.get(&handle.0)) else {
                    continue;
                };
                let triangles = mesh_triangles(mesh, global);
                if triangles.is_empty() {
                    continue;
                }
                NavShape::Triangles(triangles)
            }
        };
        shapes.push(shape);
    }
    NavGeometry { shapes }
}

fn mesh_triangles(mesh: &Mesh, global: &GlobalTransform) -> Vec<[Vec3; 3]> {
    use bevy::mesh::{Indices, VertexAttributeValues};
    let Some(VertexAttributeValues::Float32x3(positions)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        return Vec::new();
    };
    let world: Vec<Vec3> = positions.iter().map(|p| global.transform_point(Vec3::from_array(*p))).collect();
    let indices: Vec<usize> = match mesh.indices() {
        Some(Indices::U16(i)) => i.iter().map(|&i| i as usize).collect(),
        Some(Indices::U32(i)) => i.iter().map(|&i| i as usize).collect(),
        None => (0..world.len()).collect(),
    };
    indices
        .chunks_exact(3)
        .filter_map(|t| Some([*world.get(t[0])?, *world.get(t[1])?, *world.get(t[2])?]))
        .collect()
}

fn mark_dirty(
    time: Res<Time<Real>>,
    settings: Res<NavMeshSettings>,
    changed: Query<Option<&RigidBody>, (With<Collider>, Or<(Changed<Collider>, Changed<GlobalTransform>, Changed<RigidBody>)>)>,
    terrain: Query<(), Or<(Changed<HeightfieldCollider>, (With<HeightfieldCollider>, Changed<GlobalTransform>))>>,
    mut removed: RemovedComponents<Collider>,
    mut removed_terrain: RemovedComponents<HeightfieldCollider>,
    mut requests: MessageReader<RebuildNavMesh>,
    mut build: ResMut<NavBuild>,
) {
    let explicit = requests.read().count() > 0;
    let auto = settings.auto_rebuild
        && (settings.is_changed()
            || changed.iter().any(is_static)
            || !terrain.is_empty()
            || removed.read().count() + removed_terrain.read().count() > 0);
    if explicit || auto {
        build.dirty_since = Some(time.elapsed_secs());
    }
    if explicit {
        // Una richiesta esplicita non aspetta la calma.
        build.dirty_since = Some(f32::MIN);
    }
}

/// Attesa dopo l'ultima modifica, per non rigenerare a ogni frame mentre
/// l'editor trascina un muro.
const SETTLE_SECS: f32 = 0.25;

fn start_build(
    time: Res<Time<Real>>,
    settings: Res<NavMeshSettings>,
    colliders: StaticColliders,
    heightfields: Heightfields,
    meshes: Option<Res<Assets<Mesh>>>,
    mut build: ResMut<NavBuild>,
    mut status: ResMut<NavMeshStatus>,
) {
    let Some(since) = build.dirty_since else { return };
    if build.task.is_some() || time.elapsed_secs() - since < SETTLE_SECS {
        return;
    }
    build.dirty_since = None;
    let geometry = gather_geometry(&colliders, &heightfields, meshes.as_deref());
    build.shapes = geometry.shapes.len();
    let settings = settings.clone();
    let mut cache = std::mem::take(&mut build.cache);
    build.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let mesh = build::build_cached(&geometry, &settings, &mut cache);
        (mesh, cache)
    }));
    status.building = true;
}

fn finish_build(mut build: ResMut<NavBuild>, mut current: ResMut<CurrentNavMesh>, mut status: ResMut<NavMeshStatus>) {
    let Some(task) = build.task.as_mut() else { return };
    let Some((mut mesh, cache)) = block_on(future::poll_once(task)) else { return };
    build.task = None;
    build.cache = cache;
    build.generation += 1;
    mesh.generation = build.generation;
    let (width, depth, _) = mesh.grid_size().unwrap_or((0, 0, 0.0));
    *status = NavMeshStatus {
        generation: mesh.generation,
        building: build.dirty_since.is_some(),
        shapes: build.shapes,
        width,
        depth,
        surfaces: mesh.heights.len(),
        walkable: mesh.walkable_nodes(),
        regions: mesh.region_count(),
        polygons: mesh.polygons.len(),
        build_ms: mesh.build_ms,
    };
    info!(
        "nav: navmesh {} ready in {:.1} ms ({} shapes, {}×{} cells, {} walkable spans, {} regions)",
        status.generation, status.build_ms, status.shapes, width, depth, status.walkable, status.regions
    );
    current.0 = Arc::new(mesh);
}

/// Calcola i percorsi degli agenti che ne hanno bisogno, in parallelo.
fn plan_paths(time: Res<Time>, mesh: Res<CurrentNavMesh>, mut agents: Query<(&NavAgent, &mut NavPath, &GlobalTransform)>) {
    let dt = time.delta_secs();
    let mesh = mesh.0.clone();
    agents.par_iter_mut().for_each(|(agent, mut path, global)| {
        path.age_secs += dt;
        let Some(goal) = agent.destination else {
            if path.status != NavPathStatus::Idle {
                *path = NavPath { generation: path.generation, ..default() };
            }
            return;
        };
        let moved = goal.distance(path.goal) > agent.arrive_distance.max(0.25);
        let stale = path.generation != mesh.generation;
        let needs = match path.status {
            NavPathStatus::Idle => true,
            NavPathStatus::Following | NavPathStatus::Arrived => stale || (moved && path.age_secs >= agent.repath_secs),
            NavPathStatus::Unreachable => stale || (moved && path.age_secs >= agent.repath_secs) || path.age_secs >= 1.0,
        };
        if !needs || mesh.grid.is_none() {
            return;
        }
        let from = global.translation();
        let found = mesh.find_path(from, goal);
        path.goal = goal;
        path.age_secs = 0.0;
        path.generation = mesh.generation;
        match found {
            Some(points) => {
                path.points = points;
                path.next = 1.min(path.points.len() - 1);
                path.status = NavPathStatus::Following;
            }
            None => {
                path.points.clear();
                path.next = 0;
                path.status = NavPathStatus::Unreachable;
            }
        }
    });
}

/// Segue i percorsi: velocità nel `CharacterInput` o spostamento del `Transform`.
fn follow_paths(
    time: Res<Time>,
    mut agents: Query<(&NavAgent, &mut NavPath, &mut Transform, Option<&mut CharacterInput>)>,
) {
    let dt = time.delta_secs();
    for (agent, mut path, mut transform, input) in &mut agents {
        let mut velocity = Vec3::ZERO;
        if path.status == NavPathStatus::Following && !path.points.is_empty() {
            let here = transform.translation;
            // Avanza ai punti già raggiunti (sul piano).
            while path.next < path.points.len() - 1 && ground(path.points[path.next] - here).length() < 0.15 {
                path.next += 1;
            }
            let last = path.next == path.points.len() - 1;
            let target = path.points[path.next];
            let to = ground(target - here);
            if last && to.length() <= agent.arrive_distance {
                path.status = NavPathStatus::Arrived;
            } else {
                // Rallenta in arrivo per non oltrepassare.
                let speed = if last { agent.speed.min(to.length() / dt.max(1e-3)) } else { agent.speed };
                let dir = to.normalize_or_zero();
                velocity = over_ground(dir, 0.0) * speed;
            }
            if input.is_none() && dt > 0.0 {
                // Senza character controller: si sposta direttamente, seguendo
                // l'altezza del percorso.
                let step = velocity * dt;
                let progress = (step.length() / to.length().max(1e-3)).min(1.0);
                transform.translation += step;
                transform.translation.z += (target.z + agent.height_offset - here.z) * progress;
            }
        }
        if agent.face_movement && velocity.length_squared() > 1e-4 {
            transform.rotation = transform.rotation.slerp(facing(velocity), (dt * 12.0).min(1.0));
        }
        if let Some(mut input) = input {
            if input.velocity != velocity {
                input.velocity = velocity;
            }
        }
        if path.velocity != velocity {
            path.velocity = velocity;
        }
    }
}

fn debug_draw(
    settings: Res<NavMeshSettings>,
    mesh: Res<CurrentNavMesh>,
    agents: Query<(&NavPath, &GlobalTransform)>,
    mut gizmos: Gizmos,
) {
    if !settings.debug_draw {
        return;
    }
    let lift = UP * 0.04;
    let color = Color::srgba(0.2, 0.8, 1.0, 0.8);
    for polygon in &mesh.polygons {
        let c = polygon.corners;
        gizmos.linestrip([c[0] + lift, c[1] + lift, c[2] + lift, c[3] + lift, c[0] + lift], color);
    }
    for (path, global) in &agents {
        if path.points.is_empty() {
            continue;
        }
        let mut points = vec![global.translation() + lift * 3.0];
        points.extend(path.points[path.next..].iter().map(|p| *p + lift * 3.0));
        gizmos.linestrip(points, Color::srgb(1.0, 0.85, 0.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_axes::front;
    use std::time::Duration;

    /// The mesh lies on X and Y around a standing cylinder, and an agent
    /// without a character controller walks on it facing where it goes.
    #[test]
    fn an_agent_walks_around_a_standing_cylinder() {
        bevy::tasks::ComputeTaskPool::get_or_init(Default::default);
        let mut world = World::new();
        world.spawn((Collider::Cuboid { size: Vec3::new(20.0, 20.0, 1.0) }, GlobalTransform::from_xyz(0.0, 0.0, -0.5)));
        world.spawn((Collider::Cylinder { radius: 1.0, height: 3.0 }, GlobalTransform::from_xyz(0.0, 0.0, 1.5)));
        let geometry = world
            .run_system_once(|colliders: StaticColliders, terrain: Heightfields| gather_geometry(&colliders, &terrain, None))
            .unwrap();
        let mesh = build::build(&geometry, &NavMeshSettings::default());
        assert!(!mesh.is_on_mesh(Vec3::new(0.0, 1.2, 0.0)) && mesh.is_on_mesh(Vec3::new(0.0, 1.8, 0.0)));

        let goal = Vec3::new(0.0, 5.0, 0.0);
        let points = mesh.find_path(Vec3::new(0.0, -5.0, 0.0), goal).expect("a path");
        assert!(points.len() > 2 && points.iter().all(|p| p.z.abs() < 0.01 && p.truncate().length() > 1.2), "{points:?}");
        let first = points[1] - points[0];
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_millis(100));
        world.insert_resource(time);
        let path = NavPath { points, next: 1, status: NavPathStatus::Following, goal, ..default() };
        let agent = world.spawn((NavAgent { destination: Some(goal), height_offset: 0.5, ..default() }, path, Transform::from_xyz(0.0, -5.0, 0.5))).id();
        for _ in 0..10 {
            world.run_system_once(follow_paths).unwrap();
        }
        let at = *world.get::<Transform>(agent).unwrap();
        assert!(front(at.rotation).dot(first.normalize()) > 0.99 && (at.rotation * UP).z > 0.999, "{at:?}");
        assert!((at.translation.y + 5.0) > 2.0 && (at.translation.z - 0.5).abs() < 0.01, "{at:?}");
    }
}
