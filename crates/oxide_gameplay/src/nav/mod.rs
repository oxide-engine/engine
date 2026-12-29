//! Navmesh, pathfinding and agents that follow it.
//!
//! - The navmesh is generated from the **static** colliders of `oxide_physics` (plus
//!   colliders without a `RigidBody`), excluding entities with [`NavMeshIgnore`],
//!   sensors and characters. How it is generated is in [`build`].
//! - It regenerates by itself when the static colliders change (with
//!   `auto_rebuild`, after a moment of calm) or with the
//!   [`RebuildNavMesh`] message. The geometry is copied on the main thread, the
//!   computation runs in the async pool and the columns in parallel on the
//!   compute pool; until it is ready the old one stays valid.
//! - [`CurrentNavMesh`] is the current navmesh, immutable and shared:
//!   [`NavMesh::find_path`] can be called from any thread.
//! - A [`NavAgent`] with a destination computes the path (in parallel
//!   with the other agents) and follows it: it writes the velocity into the
//!   `CharacterInput` of the character controller, if there is one, otherwise it moves the
//!   `Transform`.
//! - [`NavMeshSettings::debug_draw`] draws the navmesh and paths (also with the
//!   BRP method `oxide.nav.debug_draw`).

pub mod build;
mod path;

use std::sync::Arc;

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use oxide_axes::{UP, facing, ground, over_ground};
use oxide_physics::{CharacterController, CharacterInput, Collider, HeightfieldCollider, ModelCollider, NoCollision, PhysicsQuery, QueryFilter, RigidBody, Sensor, StillBodies};

pub use build::{NavCache, NavGeometry, NavShape};
use build::Grid;

use crate::flow::GameplaySystems;

/// Missing link.
pub const NO_LINK: u32 = u32::MAX;

/// Parameters of the navmesh and of the agent it is made for.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct NavMeshSettings {
    /// Cell side (m). Smaller = more precise and slower.
    pub cell_size: f32,
    /// Agent radius: the navmesh stays this far from walls.
    pub agent_radius: f32,
    /// Free space needed above a surface.
    pub agent_height: f32,
    /// Maximum height difference between neighbouring cells (steps).
    pub step_height: f32,
    /// Maximum walkable slope.
    pub max_slope_degrees: f32,
    /// Limits computed from the colliders (false: `bounds_min`/`bounds_max`).
    pub auto_bounds: bool,
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// Regenerates when the static colliders change.
    pub auto_rebuild: bool,
    /// Draws the navmesh and the agents' paths.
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

/// A quadrilateral of the navmesh (for the debug draw and for the editor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPolygon {
    pub corners: [Vec3; 4],
}

/// The navmesh: walkable surfaces on a grid, with the links.
#[derive(Clone, Debug)]
pub struct NavMesh {
    pub settings: NavMeshSettings,
    pub(crate) grid: Option<Grid>,
    /// Per column: first node and how many.
    pub(crate) columns: Vec<(u32, u8)>,
    /// Height of each node's surface.
    pub(crate) heights: Vec<f32>,
    /// Column index of each node.
    pub(crate) owners: Vec<u32>,
    /// Neighbours in the 4 directions (+x, +y, -x, -y) or [`NO_LINK`].
    pub(crate) links: Vec<[u32; 4]>,
    /// Nodes removed by erosion.
    pub(crate) removed: Vec<bool>,
    /// Connected component of each node.
    pub(crate) regions: Vec<u32>,
    pub polygons: Vec<NavPolygon>,
    /// Generation time (ms).
    pub build_ms: f32,
    /// Grows with every new navmesh: agents recompute their paths.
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
        let grid = self.grid.expect("grid present");
        let (start, count) = self.columns[y * grid.width + x];
        start..start + count as u32
    }

    /// The column of a node, as (x, y).
    pub(crate) fn node_column(&self, node: u32) -> (usize, usize) {
        let width = self.grid.expect("grid present").width;
        let index = self.owners[node as usize] as usize;
        (index % width, index / width)
    }

    pub(crate) fn is_removed(&self, node: u32) -> bool {
        self.removed.get(node as usize).copied().unwrap_or(false)
    }

    /// Centre of the node's cell, at the surface height.
    pub fn node_position(&self, node: u32) -> Vec3 {
        let grid = self.grid.expect("grid present");
        let (x, y) = self.node_column(node);
        let at = grid.origin + (Vec2::new(x as f32, y as f32) + 0.5) * grid.cell;
        over_ground(at, self.heights[node as usize])
    }

    /// Walkable nodes after erosion.
    pub fn walkable_nodes(&self) -> usize {
        (0..self.heights.len()).filter(|&n| !self.is_removed(n as u32)).count()
    }

    pub fn region_count(&self) -> usize {
        self.regions.iter().filter(|&&r| r != NO_LINK).max().map_or(0, |&m| m as usize + 1)
    }

    /// Is the surface under `p` on the navmesh?
    pub fn is_on_mesh(&self, p: Vec3) -> bool {
        self.nearest_node(p, 0.0).is_some()
    }

    /// Size of the grid (cells along x and y) and side of a cell.
    pub fn grid_size(&self) -> Option<(usize, usize, f32)> {
        self.grid.map(|g| (g.width, g.depth, g.cell))
    }
}

/// The current navmesh. Clone the `Arc` to use it from other threads.
#[derive(Resource, Clone, Deref)]
pub struct CurrentNavMesh(pub Arc<NavMesh>);

/// State of the navmesh, readable from the inspector and BRP.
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

/// Excludes a collider from the navmesh.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct NavMeshIgnore;

/// Asks to regenerate the navmesh.
#[derive(Message, Clone, Debug, Default)]
pub struct RebuildNavMesh;

/// An agent that moves on the navmesh.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(NavPath)]
pub struct NavAgent {
    /// Cruise speed (m/s).
    pub speed: f32,
    /// Where to go (`None` = stopped).
    pub destination: Option<Vec3>,
    /// Arrived within this distance of the destination.
    pub arrive_distance: f32,
    /// How often to recompute the path if the destination moves.
    pub repath_secs: f32,
    /// Turns the front of the entity (+X) towards where it goes.
    pub face_movement: bool,
    /// Without a character controller: height of the entity's origin above the
    /// surface (for example the radius of a sphere).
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
    /// Destination outside the navmesh or in another region.
    Unreachable,
}

/// The path a [`NavAgent`] is following.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct NavPath {
    pub points: Vec<Vec3>,
    /// Index of the next point.
    pub next: usize,
    pub status: NavPathStatus,
    /// The destination it was computed for.
    pub goal: Vec3,
    /// Seconds since the last computation.
    pub age_secs: f32,
    /// The velocity wanted in this frame.
    pub velocity: Vec3,
    #[reflect(ignore)]
    generation: u64,
}

/// The navigation systems in `Update`, after gameplay (which chooses the
/// destinations).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavSystems;

#[derive(Resource, Default)]
struct NavBuild {
    task: Option<Task<(NavMesh, NavCache)>>,
    /// The columns of the last generation (the task takes them and returns them).
    cache: NavCache,
    /// Moments (real time) of the first and of the last change not yet generated.
    dirty: Option<(f32, f32)>,
    /// The colliders that changed place a moment ago.
    moving: EntityHashMap<Moving>,
    /// Where each collider was when it was last looked at.
    places: EntityHashMap<GlobalTransform>,
    generation: u64,
    shapes: usize,
}

/// A collider without a moving body of its own that changes place: moved by a script, by
/// an animation, by hand in the editor.
struct Moving {
    since: f32,
    last: f32,
    /// It never stops: the map does without it until it does.
    left_out: bool,
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<NavMeshSettings>()
        .init_resource::<NavMeshStatus>()
        .init_resource::<NavBuild>()
        .insert_resource(CurrentNavMesh(Arc::new(NavMesh::empty(NavMeshSettings::default()))))
        .add_message::<RebuildNavMesh>()
        .configure_sets(Update, NavSystems.after(GameplaySystems))
        .add_systems(Update, (finish_build, (plan_paths, follow_paths).chain().run_if(oxide_net::has_authority)).chain().in_set(NavSystems))
        // After transform propagation: the real `GlobalTransform`s are needed.
        .add_systems(PostUpdate, (mark_dirty, start_build).chain().after(TransformSystems::Propagate));
    if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
        app.add_systems(PostUpdate, debug_draw);
    }
}

type StaticColliders<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Collider, &'static GlobalTransform, Option<&'static Mesh3d>),
    (Without<NavMeshIgnore>, Without<Sensor>, Without<CharacterController>),
>;

type Heightfields<'w, 's> = Query<'w, 's, (&'static HeightfieldCollider, &'static GlobalTransform), (Without<NavMeshIgnore>, Without<Sensor>)>;

/// The models that bring their own collision.
type Models<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static ModelCollider, &'static GlobalTransform),
    (Without<NavMeshIgnore>, Without<Sensor>, Without<CharacterController>, Without<Collider>, Without<NoCollision>),
>;

/// Copies the geometry of the colliders that `in_map` takes (main thread).
fn gather_geometry(
    colliders: &StaticColliders,
    heightfields: &Heightfields,
    models: &Models,
    meshes: Option<&Assets<Mesh>>,
    in_map: impl Fn(Entity) -> bool,
) -> NavGeometry {
    // Pieces of terrain are shared, not copied.
    let mut shapes: Vec<NavShape> = heightfields
        .iter()
        .filter_map(|(collider, global)| NavShape::heightfield(collider.field.clone(), global.affine()))
        .collect();
    for (entity, model, global) in models.iter() {
        if !model.0.is_empty() && in_map(entity) {
            // A mirrored model keeps its outside outside.
            let mirrored = global.affine().matrix3.determinant() < 0.0;
            let place = |[a, b, c]: &[Vec3; 3]| if mirrored { [*a, *c, *b] } else { [*a, *b, *c] }.map(|point| global.transform_point(point));
            shapes.push(NavShape::Triangles(model.0.faces().iter().map(place).collect()));
        }
    }
    for (entity, collider, global, mesh) in colliders.iter() {
        if !in_map(entity) {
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

/// What can be part of the map; whether it is depends on the body it belongs to ([`StillBodies`]).
type InMap = (Without<NavMeshIgnore>, Without<Sensor>, Without<CharacterController>, Without<NoCollision>);

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn mark_dirty(
    time: Res<Time<Real>>,
    settings: Res<NavMeshSettings>,
    bodies: StillBodies,
    changed: Query<(Entity, &GlobalTransform, Ref<Collider>, Option<Ref<RigidBody>>), (InMap, Or<(Changed<Collider>, Changed<GlobalTransform>, Changed<RigidBody>)>)>,
    terrain: Query<(), Or<(Changed<HeightfieldCollider>, (With<HeightfieldCollider>, Changed<GlobalTransform>))>>,
    models: Query<(Entity, &GlobalTransform, Ref<ModelCollider>, Option<Ref<RigidBody>>), (InMap, Or<(Changed<ModelCollider>, Changed<GlobalTransform>, Changed<RigidBody>)>)>,
    mut removed_models: RemovedComponents<ModelCollider>,
    mut removed: RemovedComponents<Collider>,
    mut removed_terrain: RemovedComponents<HeightfieldCollider>,
    mut requests: MessageReader<RebuildNavMesh>,
    mut build: ResMut<NavBuild>,
) {
    let build = &mut *build;
    let now = time.elapsed_secs();
    let mut dirty = settings.is_changed() || !terrain.is_empty();
    for entity in removed_models.read().chain(removed.read()).chain(removed_terrain.read()) {
        build.moving.remove(&entity);
        // The ones of the characters come and go, and are not in the map.
        dirty |= build.places.remove(&entity).is_some();
    }
    let is_new = |body: Option<Ref<RigidBody>>| body.is_some_and(|body| body.is_changed());
    let changed = changed.iter().map(|(entity, place, shape, body)| (entity, *place, shape.is_changed() || is_new(body)));
    let models = models.iter().map(|(entity, place, shape, body)| (entity, *place, shape.is_changed() || is_new(body)));
    for (entity, place, another) in changed.chain(models).filter(|(entity, ..)| bodies.stands_still(*entity)) {
        // Something below it moved, the flame of a torch for example: it is written again, and
        // is where it was.
        if build.places.insert(entity, place) == Some(place) && !another {
            continue;
        }
        let moving = build.moving.entry(entity).or_insert(Moving { since: now, last: now, left_out: false });
        moving.last = now;
        // Something that moves and moves is not part of the ground: with a new map at each
        // of its steps there would never be one.
        if !moving.left_out {
            moving.left_out = now - moving.since > ALWAYS_MOVING_SECS;
            dirty = true;
        }
    }
    build.moving.retain(|_, moving| {
        let still = now - moving.last > SETTLE_SECS;
        // It stopped: the map takes it back.
        dirty |= still && moving.left_out;
        !still
    });
    if dirty && settings.auto_rebuild {
        let first = build.dirty.map_or(now, |(first, _)| first);
        build.dirty = Some((first, now));
    }
    if requests.read().count() > 0 {
        // An explicit request does not wait for calm.
        build.dirty = Some((f32::MIN, f32::MIN));
    }
}

/// Wait after the last change, so it does not regenerate every frame while
/// the editor drags a wall.
const SETTLE_SECS: f32 = 0.25;

/// A collider that has been moving for this long is left out of the map until it stops.
const ALWAYS_MOVING_SECS: f32 = 1.0;

/// The most a change waits while others keep coming (a level that arrives piece by piece,
/// many doors): less for the first map of a level, without which nobody walks.
const LONGEST_WAIT_SECS: f32 = 2.0;
const LONGEST_FIRST_WAIT_SECS: f32 = 0.5;

fn start_build(
    time: Res<Time<Real>>,
    settings: Res<NavMeshSettings>,
    colliders: StaticColliders,
    heightfields: Heightfields,
    models: Models,
    bodies: StillBodies,
    meshes: Option<Res<Assets<Mesh>>>,
    mut build: ResMut<NavBuild>,
    mut status: ResMut<NavMeshStatus>,
) {
    let Some((first, last)) = build.dirty else { return };
    let now = time.elapsed_secs();
    let longest = if status.walkable == 0 { LONGEST_FIRST_WAIT_SECS } else { LONGEST_WAIT_SECS };
    if build.task.is_some() || (now - last < SETTLE_SECS && now - first < longest) {
        return;
    }
    build.dirty = None;
    let in_map = |entity| bodies.stands_still(entity) && !build.moving.get(&entity).is_some_and(|moving| moving.left_out);
    let geometry = gather_geometry(&colliders, &heightfields, &models, meshes.as_deref(), in_map);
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
        building: build.dirty.is_some(),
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

/// Computes the paths of the agents that need them, in parallel.
fn plan_paths(
    time: Res<Time>,
    mesh: Res<CurrentNavMesh>,
    physics: PhysicsQuery,
    mut agents: Query<(Entity, &NavAgent, &mut NavPath, &GlobalTransform)>,
) {
    let dt = time.delta_secs();
    let mesh = mesh.0.clone();
    agents.par_iter_mut().for_each(|(entity, agent, mut path, global)| {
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
        // Nothing that stands still between the agent and the first point, at the height of what
        // it cannot step over.
        let lift = mesh.settings.step_height + 0.05;
        let reaches = |node: Vec3| {
            let to = node + UP * lift;
            let eye = from.with_z(from.z.max(to.z));
            let Ok((direction, distance)) = Dir3::new_and_length(to - eye) else { return true };
            physics.raycast(eye, direction, distance, &QueryFilter::excluding([entity]).only_still()).is_none()
        };
        let found = mesh.find_path_from(from, goal, reaches);
        path.goal = goal;
        path.age_secs = 0.0;
        path.generation = mesh.generation;
        match found {
            Some(points) => {
                // Who is off the navmesh goes back to it first: straight to the second point there
                // can be the corner that keeps them off.
                let off = ground(points[0] - from).length() > mesh.grid.map_or(0.0, |grid| grid.cell) * 0.75;
                path.next = if off { 0 } else { 1.min(points.len() - 1) };
                path.points = points;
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

/// Follows the paths: velocity into `CharacterInput` or `Transform` displacement.
fn follow_paths(
    time: Res<Time>,
    mut agents: Query<(&NavAgent, &mut NavPath, &mut Transform, Option<&mut CharacterInput>)>,
) {
    let dt = time.delta_secs();
    for (agent, mut path, mut transform, input) in &mut agents {
        let mut velocity = Vec3::ZERO;
        if path.status == NavPathStatus::Following && !path.points.is_empty() {
            let here = transform.translation;
            // Advances to the points already reached (on the plane).
            while path.next < path.points.len() - 1 && ground(path.points[path.next] - here).length() < 0.15 {
                path.next += 1;
            }
            let last = path.next == path.points.len() - 1;
            let target = path.points[path.next];
            let to = ground(target - here);
            if last && to.length() <= agent.arrive_distance {
                path.status = NavPathStatus::Arrived;
            } else {
                // Slows down on arrival so as not to overshoot.
                let speed = if last { agent.speed.min(to.length() / dt.max(1e-3)) } else { agent.speed };
                let dir = to.normalize_or_zero();
                velocity = over_ground(dir, 0.0) * speed;
            }
            if input.is_none() && dt > 0.0 {
                // Without a character controller: it moves directly, following
                // the height of the path.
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
        // A model with its own collision, away from the path, is a wall too.
        let wall = oxide_physics::ModelShape::Box { half: Vec3::new(0.5, 0.5, 1.5) };
        let wall = oxide_physics::ModelCollision::new(vec![(Vec3::Z * 1.5, Quat::IDENTITY, wall)]);
        world.spawn((ModelCollider(Arc::new(wall)), GlobalTransform::from_xyz(7.0, 7.0, 0.0)));
        let geometry = world
            .run_system_once(|colliders: StaticColliders, terrain: Heightfields, models: Models| gather_geometry(&colliders, &terrain, &models, None, |_| true))
            .unwrap();
        let mesh = build::build(&geometry, &NavMeshSettings::default());
        assert!(!mesh.is_on_mesh(Vec3::new(0.0, 1.2, 0.0)) && mesh.is_on_mesh(Vec3::new(0.0, 1.8, 0.0)));

        // As far from its side (at 6.5) as the first point is from the cylinder.
        assert!(!mesh.is_on_mesh(Vec3::new(7.0, 6.3, 0.0)), "next to the model");
        assert!(mesh.is_on_mesh(Vec3::new(7.0, 5.5, 0.0)), "a metre away from the model");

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

    /// Two rooms with a thin wall between them, and an agent pressed against the wall in a
    /// corner too narrow for the navmesh: the nearest point of it is in the other room.
    #[test]
    fn an_agent_against_a_wall_does_not_start_from_the_other_side() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, oxide_physics::OxidePhysicsPlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
        plugin(&mut app);
        let mut wall = |size: Vec3, at: Vec3| {
            app.world_mut().spawn((Collider::Cuboid { size }, Transform::from_translation(at)));
        };
        wall(Vec3::new(20.0, 20.0, 1.0), Vec3::new(0.0, 0.0, -0.5));
        // The wall along X, open at one end.
        wall(Vec3::new(16.0, 0.05, 3.0), Vec3::new(-2.0, 0.0, 1.5));
        // Beside the agent, two pieces of furniture that leave it a corner.
        wall(Vec3::new(1.0, 1.4, 3.0), Vec3::new(-0.9, -0.75, 1.5));
        wall(Vec3::new(1.0, 1.4, 3.0), Vec3::new(0.9, -0.75, 1.5));
        run(&mut app, 1.0);
        let goal = Vec3::new(0.0, -6.0, 0.0);
        let agent = app.world_mut().spawn((NavAgent { destination: Some(goal), ..default() }, Transform::from_xyz(0.0, -0.3, 0.9))).id();
        let (_, mesh) = map(&app);
        let from = Vec3::new(0.0, -0.3, 0.9);
        assert!(!mesh.is_on_mesh(from));
        assert!(mesh.find_path(from, goal).unwrap()[0].y > 0.0, "the nearest point is behind the wall");
        app.update();
        app.update();
        let path = app.world().get::<NavPath>(agent).unwrap();
        assert!(path.status == NavPathStatus::Following && path.points.iter().all(|point| point.y < 0.0), "{path:?}");
        assert_eq!(path.next, 0, "back to the navmesh first");
        run(&mut app, 4.0);
        let at = app.world().get::<Transform>(agent).unwrap().translation;
        assert!(ground(at - goal).length() < 1.0, "it arrives: {at}");
    }

    fn nav_app() -> App {
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
        plugin(&mut app);
        app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(20.0, 20.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
        app
    }

    /// `secs` of game; the maps are made while it runs.
    fn run(app: &mut App, secs: f32) {
        for _ in 0..(secs * 60.0) as usize {
            app.update();
            while app.world().resource::<NavBuild>().task.as_ref().is_some_and(|task| !task.is_finished()) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn map(app: &App) -> (u64, NavMesh) {
        let mesh = &app.world().resource::<CurrentNavMesh>().0;
        (mesh.generation, NavMesh::clone(mesh))
    }

    /// Something that moved at every frame put the map off for ever (#126).
    #[test]
    fn a_collider_that_never_stops_does_not_keep_the_map_away() {
        let mut app = nav_app();
        let fan = app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(2.0, 2.0, 3.0) }, Transform::from_xyz(4.0, 4.0, 1.5))).id();
        #[derive(Resource)]
        struct Turns(bool);
        app.insert_resource(Turns(true)).add_systems(Update, move |mut places: Query<&mut Transform>, turns: Res<Turns>| {
            if turns.0 {
                places.get_mut(fan).unwrap().rotate_z(0.05);
            }
        });
        run(&mut app, 0.7);
        assert!(app.world().resource::<NavMeshStatus>().walkable > 0, "the first map does not wait");
        run(&mut app, 1.5);
        let (made, mesh) = map(&app);
        assert!(mesh.is_on_mesh(Vec3::new(4.0, 4.0, 0.0)), "the fan is not part of the ground");
        run(&mut app, 2.0);
        assert_eq!(map(&app).0, made, "and does not make the map again and again");
        app.world_mut().resource_mut::<Turns>().0 = false;
        run(&mut app, 0.7);
        let (again, mesh) = map(&app);
        assert!(again > made && !mesh.is_on_mesh(Vec3::new(4.0, 4.0, 0.0)), "it stopped: it is an obstacle");
    }

    /// The flame of a torch flickers: its parent is written again, and is where it was.
    #[test]
    fn what_moves_below_a_collider_does_not_move_it() {
        let mut app = nav_app();
        let torch = app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(2.0, 2.0, 3.0) }, Transform::from_xyz(4.0, 0.0, 1.5))).id();
        let flame = app.world_mut().spawn((Transform::default(), ChildOf(torch))).id();
        run(&mut app, 1.0);
        let made = map(&app).0;
        for turn in 1..4 {
            app.world_mut().get_mut::<Transform>(flame).unwrap().scale = Vec3::splat(1.0 + turn as f32);
            app.world_mut().get_mut::<GlobalTransform>(torch).unwrap().set_changed();
            run(&mut app, 0.5);
        }
        assert_eq!(map(&app).0, made);
        app.world_mut().get_mut::<Transform>(torch).unwrap().translation.x = -4.0;
        run(&mut app, 1.0);
        assert!(!map(&app).1.is_on_mesh(Vec3::new(-4.0, 0.0, 0.0)), "it moved: the map follows");
    }

    /// The pieces of a character or of a body that moves are not the level.
    #[test]
    fn what_hangs_from_a_moving_body_is_not_in_the_map() {
        let mut app = nav_app();
        for (x, body) in [(4.0, RigidBody::Kinematic), (-4.0, RigidBody::Static)] {
            let body = app.world_mut().spawn((body, Transform::from_xyz(x, 0.0, 1.5))).id();
            let joint = app.world_mut().spawn((Transform::default(), ChildOf(body))).id();
            app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(2.0, 2.0, 3.0) }, Transform::default(), ChildOf(joint)));
        }
        run(&mut app, 0.7);
        let mesh = map(&app).1;
        assert!(mesh.is_on_mesh(Vec3::new(4.0, 0.0, 0.0)) && !mesh.is_on_mesh(Vec3::new(-4.0, 0.0, 0.0)));
    }
}
