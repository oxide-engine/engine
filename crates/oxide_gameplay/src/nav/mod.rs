//! Navmesh, pathfinding and agents that follow it.
//!
//! - The navmesh is generated from the **static** colliders of `oxide_physics` (plus
//!   colliders without a `RigidBody`), excluding entities with [`NavMeshIgnore`],
//!   sensors and characters. It is made of squares ([`tile`]), each from what stands in it
//!   and just around it.
//! - It follows the static colliders when they change (with
//!   `auto_rebuild`, after a moment of calm) or with the
//!   [`RebuildNavMesh`] message. The main thread only writes down what changed ([`register`]);
//!   the squares it touches are made again aside ([`build`]), the nearest to who walks first,
//!   and until they are ready the old ones stay valid.
//! - A **world of kilometres** is known in detail around who is there, as much as fits in
//!   [`NavMeshSettings::memory_mb`]; of the rest, loaded or not, it is known how the squares join, and
//!   a way goes through there too.
//! - [`CurrentNavMesh`] is the current navmesh, immutable and shared:
//!   [`NavMesh::find_path`] can be called from any thread ([`path`]).
//! - A [`NavAgent`] with a destination computes the path (in parallel
//!   with the other agents) and follows it: it writes the velocity into the
//!   `CharacterInput` of the character controller, if there is one, otherwise it moves the
//!   `Transform`.
//! - [`NavMeshSettings::debug_draw`] draws the navmesh and paths (also with the
//!   BRP method `oxide.nav.debug_draw`).

pub mod build;
mod path;
mod register;
mod shape;
mod tile;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::system::SystemParam;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use bevy::utils::Parallel;
use oxide_axes::{UP, facing, ground, over_ground};
use oxide_physics::{CharacterController, CharacterInput, Collider, HeightfieldCollider, ModelCollider, NoCollision, PhysicsQuery, QueryFilter, RigidBody, Sensor, StillBodies};
use oxide_remote::Away;

pub use path::NavNode;
use build::{Again, Done, Interest, Job};
use path::Route;
use register::{Patience, Register};
use shape::NavShape;
use tile::{Ground, Outline};

use crate::flow::GameplaySystems;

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
    /// The most memory for the ground, in megabytes. In a level that needs more, only what is
    /// around who walks is known step by step.
    pub memory_mb: u32,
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
            memory_mb: 192,
            debug_draw: false,
        }
    }
}

/// A quadrilateral of the navmesh (for the debug draw and for the editor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavPolygon {
    pub corners: [Vec3; 4],
}

/// A square of the navmesh.
#[derive(Clone)]
struct Square {
    at: IVec2,
    /// Which time it was made: as long as it is the same, so is the ground.
    made: u64,
    outline: Arc<Outline>,
    /// `None`: it was let go, nobody is near.
    ground: Option<Arc<Ground>>,
}

/// The navmesh: walkable surfaces on a grid, with the links, in squares.
#[derive(Clone)]
pub struct NavMesh {
    pub settings: NavMeshSettings,
    squares: Vec<Square>,
    slots: HashMap<IVec2, u32>,
    /// What is joined to what, looked at the first time somebody asks.
    parts: OnceLock<Parts>,
    /// The time the last squares took to be made (ms).
    pub build_ms: f32,
    /// Grows with every new navmesh: agents look whether their path is still good.
    pub generation: u64,
}

/// Which parts of the squares one can walk to from which.
#[derive(Clone)]
struct Parts {
    /// How many parts of the world are joined to no other.
    count: usize,
    /// Where those of each square begin in `of`.
    first: Vec<usize>,
    /// Two that are joined have the same number.
    of: Vec<usize>,
}

impl NavMesh {
    pub fn empty(settings: NavMeshSettings) -> Self {
        Self { settings, squares: Vec::new(), slots: HashMap::default(), parts: OnceLock::new(), build_ms: 0.0, generation: 0 }
    }

    /// The mesh with some squares made again (`None`: there is nothing there any more); `hold`
    /// says whose ground is kept.
    fn with(&self, made: impl IntoIterator<Item = (IVec2, Option<(Outline, Ground)>)>, hold: impl Fn(IVec2) -> bool) -> Self {
        let mut mesh = Self { squares: self.squares.clone(), slots: self.slots.clone(), ..Self::empty(self.settings.clone()) };
        for square in &mut mesh.squares {
            if square.ground.is_some() && !hold(square.at) {
                square.ground = None;
            }
        }
        for (at, made) in made {
            let slot = mesh.slots.get(&at).copied();
            match (made, slot) {
                (Some((outline, ground)), slot) => {
                    let ground = hold(at).then(|| Arc::new(ground));
                    let square = Square { at, made: next_made(), outline: Arc::new(outline), ground };
                    match slot.map(|slot| &mut mesh.squares[slot as usize]) {
                        // Only its ground was missing: who goes through there goes on.
                        Some(old) if old.ground.is_none() && old.outline == square.outline => old.ground = square.ground,
                        Some(old) => *old = square,
                        None => {
                            mesh.slots.insert(at, mesh.squares.len() as u32);
                            mesh.squares.push(square);
                        }
                    }
                }
                (None, Some(slot)) => {
                    mesh.slots.remove(&at);
                    mesh.squares.swap_remove(slot as usize);
                    if let Some(moved) = mesh.squares.get(slot as usize) {
                        mesh.slots.insert(moved.at, slot);
                    }
                }
                (None, None) => {}
            }
        }
        mesh
    }

    fn cell(&self) -> f32 {
        tile::cell(&self.settings)
    }

    /// The side of a square, in metres.
    fn length(&self) -> f32 {
        tile::length(&self.settings)
    }

    fn square_of(&self, at: Vec2) -> IVec2 {
        (at / self.length()).floor().clamp(Vec2::splat(-1e6), Vec2::splat(1e6)).as_ivec2()
    }

    fn has(&self, at: IVec2) -> bool {
        self.slots.contains_key(&at)
    }

    fn has_ground(&self, at: IVec2) -> bool {
        self.slots.get(&at).is_some_and(|slot| self.squares[*slot as usize].ground.is_some())
    }

    /// Which time a square was made.
    fn made(&self, at: IVec2) -> Option<u64> {
        self.slots.get(&at).map(|slot| self.squares[*slot as usize].made)
    }

    fn squares(&self) -> impl Iterator<Item = IVec2> + '_ {
        self.squares.iter().map(|square| square.at)
    }

    /// How many squares are known, and of how many there is the ground.
    pub fn count(&self) -> usize {
        self.squares.len()
    }

    pub fn detailed(&self) -> usize {
        self.squares.iter().filter(|square| square.ground.is_some()).count()
    }

    /// Nobody can walk anywhere.
    pub fn is_empty(&self) -> bool {
        self.squares.iter().all(|square| square.outline.surfaces == 0)
    }

    /// Places where one can stand, one in each cell.
    pub fn walkable_nodes(&self) -> usize {
        self.squares.iter().map(|square| square.outline.surfaces as usize).sum()
    }

    /// How many parts of the world one cannot leave on foot.
    pub fn region_count(&self) -> usize {
        self.parts().count
    }

    /// Whether one can walk from a part of a square to one of another. `None`: nobody has looked
    /// yet, and it takes a while.
    fn is_joined(&self, a: (u32, u16), b: (u32, u16)) -> Option<bool> {
        let parts = self.parts.get()?;
        let of = |(square, region): (u32, u16)| parts.of.get(parts.first[square as usize] + region as usize);
        Some(of(a) == of(b))
    }

    fn parts(&self) -> &Parts {
        self.parts.get_or_init(|| {
            let mut first = Vec::with_capacity(self.squares.len());
            let mut count = 0;
            for square in &self.squares {
                first.push(count);
                count += square.outline.regions as usize;
            }
            let mut joined: Vec<usize> = (0..count).collect();
            fn top(joined: &mut [usize], mut part: usize) -> usize {
                while joined[part] != part {
                    joined[part] = joined[joined[part]];
                    part = joined[part];
                }
                part
            }
            let mut parts = count;
            for (slot, square) in self.squares.iter().enumerate() {
                // Each border is seen from both sides.
                for passage in square.outline.passages.iter().filter(|passage| passage.side < 2) {
                    let there = self.slots.get(&(square.at + tile::DIRS[passage.side as usize]));
                    let Some(there) = there.map(|there| *there as usize) else { continue };
                    let Some(other) = self.squares[there].outline.passages.iter().find(|other| passage.meets(other)) else { continue };
                    let here = top(&mut joined, first[slot] + passage.region as usize);
                    let there = top(&mut joined, first[there] + other.region as usize);
                    if here != there {
                        joined[here] = there;
                        parts -= 1;
                    }
                }
            }
            let of = (0..count).map(|part| top(&mut joined, part)).collect();
            Parts { count: parts, first, of }
        })
    }

    /// The ground as few quadrilaterals, where it is known.
    pub fn polygons(&self) -> impl Iterator<Item = &NavPolygon> {
        self.squares.iter().filter_map(|square| square.ground.as_ref().map(|ground| ground.polygons(square.at, self.cell()))).flatten()
    }
}

/// A number for each square that is made.
fn next_made() -> u64 {
    static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    MADE.fetch_add(1, Ordering::Relaxed)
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
    /// What stands still, loaded or not.
    pub shapes: usize,
    /// The squares of the world that are known, and those known step by step.
    pub squares: usize,
    pub detailed: usize,
    /// Places where one can stand, one in each cell.
    pub walkable: usize,
    /// Parts of the world one cannot leave on foot.
    pub regions: usize,
    /// The time the last squares took to be made.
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
    /// How many of the points are steps one can take: those after them only say through where the
    /// way goes, and become steps on getting near.
    pub sure: usize,
    pub status: NavPathStatus,
    /// The destination it was computed for.
    pub goal: Vec3,
    /// Seconds since the last computation.
    pub age_secs: f32,
    /// The velocity wanted in this frame.
    pub velocity: Vec3,
    #[reflect(ignore)]
    generation: u64,
    /// The squares it goes through, and when they were made.
    #[reflect(ignore)]
    through: Vec<(IVec2, u64)>,
    /// For how long it has been waiting for the ground under who walks (s).
    #[reflect(ignore)]
    waited: f32,
}

impl NavPath {
    /// The squares it goes through are as they were when it was found.
    fn still_holds(&self, mesh: &NavMesh) -> bool {
        self.through.iter().all(|(at, made)| mesh.made(*at) == Some(*made))
    }

    /// Who walks is somewhere else: they were put there, or pushed.
    fn is_lost(&self, here: Vec3) -> bool {
        let Some(&[from, to]) = self.next.checked_sub(1).and_then(|before| self.points.get(before..=self.next)?.first_chunk()) else { return false };
        let (here, way) = (ground(here - from), ground(to - from));
        let along = (here.dot(way) / way.length_squared().max(1e-6)).clamp(0.0, 1.0);
        here.distance(way * along) > LOST
    }

    /// The part that is made of steps is about to end: there are `near` metres of it, at most.
    fn wants_more(&self, here: Vec3, near: f32) -> bool {
        let last = || self.points.get(self.sure.wrapping_sub(1));
        self.sure < self.points.len() && self.next + 1 >= self.sure && last().is_none_or(|last| ground(*last - here).length() < near)
    }

    fn take(&mut self, route: Option<Route>, goal: Vec3, generation: u64) {
        self.goal = goal;
        (self.age_secs, self.waited) = (0.0, 0.0);
        self.generation = generation;
        self.status = if route.is_some() { NavPathStatus::Following } else { NavPathStatus::Unreachable };
        let route = route.unwrap_or_default();
        self.next = if route.off { 0 } else { 1.min(route.points.len().saturating_sub(1)) };
        (self.points, self.sure, self.through) = (route.points, route.sure, route.through);
    }
}

/// The navigation systems in `Update`, after gameplay (which chooses the
/// destinations).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct NavSystems;

#[derive(Resource, Default)]
struct NavBuild {
    register: Arc<Mutex<Register>>,
    /// For which settings the register is.
    settings: Option<NavMeshSettings>,
    task: Option<Task<Done>>,
    again: Again,
    /// Somebody said to make it again: it does not matter whether it follows by itself.
    asked: bool,
    /// The colliders that changed place a moment ago.
    moving: EntityHashMap<Moving>,
    /// What to look at again: its mesh was not there yet, or something is not said of it any more.
    look: EntityHashSet,
    /// Who was not loaded and is again, since when: if it has no shape by now, it has none.
    back: EntityHashMap<f32>,
    /// What the last look at what there is to do was for, and [`Register::news`] at that time.
    looked: Option<Looked>,
    news: u64,
    generation: u64,
}

#[derive(PartialEq)]
struct Looked {
    interests: Vec<Interest>,
    everywhere: bool,
    settings: NavMeshSettings,
}

impl NavBuild {
    fn register(&self) -> MutexGuard<'_, Register> {
        self.register.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A collider without a moving body of its own that changes place: moved by a script, by
/// an animation, by hand in the editor.
struct Moving {
    since: f32,
    last: f32,
    place: GlobalTransform,
    /// It never stops: the map does without it until it does.
    left_out: bool,
}

/// The ways that are looked for aside, because they go far.
#[derive(Resource, Default)]
struct NavPlans(EntityHashMap<Task<(Vec3, u64, Option<Route>)>>);

/// A way was asked to a place that nobody knows: from now on all the world is looked at.
#[derive(Resource, Default)]
struct NavFar(AtomicBool);

/// The navigation alone, without the rest of the framework.
pub fn plugin(app: &mut App) {
    app.init_resource::<NavMeshSettings>()
        .init_resource::<NavMeshStatus>()
        .init_resource::<NavBuild>()
        .init_resource::<NavPlans>()
        .init_resource::<NavFar>()
        .insert_resource(CurrentNavMesh(Arc::new(NavMesh::empty(NavMeshSettings::default()))))
        .add_message::<RebuildNavMesh>()
        .configure_sets(Update, NavSystems.after(GameplaySystems))
        .add_systems(Update, (finish_build, (plan_paths, follow_paths).chain().run_if(oxide_net::has_authority)).chain().in_set(NavSystems))
        // After transform propagation: the real `GlobalTransform`s are needed.
        .add_systems(PostUpdate, (follow_shapes, start_build).chain().after(TransformSystems::Propagate));
    if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
        app.add_systems(PostUpdate, debug_draw);
    }
}

/// What can be part of the map; whether it is depends on the body it belongs to ([`Bodies`]).
type InMap = (Without<NavMeshIgnore>, Without<Sensor>, Without<CharacterController>);

/// The shapes of the world, as the map sees them.
#[derive(SystemParam)]
struct Shapes<'w, 's> {
    colliders: Query<'w, 's, (&'static Collider, &'static GlobalTransform, Option<&'static Mesh3d>), InMap>,
    /// The models that bring their own collision.
    models: Query<'w, 's, (&'static ModelCollider, &'static GlobalTransform), (InMap, Without<Collider>, Without<NoCollision>)>,
    terrain: Query<'w, 's, (&'static HeightfieldCollider, &'static GlobalTransform), (Without<NavMeshIgnore>, Without<Sensor>)>,
    meshes: Option<Res<'w, Assets<Mesh>>>,
    bodies: StillBodies<'w, 's>,
}

/// What an entity is for the map.
enum Seen {
    Shape(NavShape, GlobalTransform),
    /// Its mesh is not loaded yet.
    Later,
    Nothing,
}

impl Shapes<'_, '_> {
    fn of(&self, entity: Entity) -> Seen {
        if let Ok((terrain, place)) = self.terrain.get(entity) {
            // Pieces of terrain are shared, not copied.
            return NavShape::heightfield(terrain.field.clone(), place.affine()).map_or(Seen::Nothing, |shape| Seen::Shape(shape, *place));
        }
        if let Ok((model, place)) = self.models.get(entity) {
            let shape = self.bodies.stands_still(entity).then(|| NavShape::model(model.0.clone(), place.affine())).flatten();
            return shape.map_or(Seen::Nothing, |shape| Seen::Shape(shape, *place));
        }
        let Ok((collider, place, mesh)) = self.colliders.get(entity) else { return Seen::Nothing };
        if !self.bodies.stands_still(entity) {
            return Seen::Nothing;
        }
        if let Some(shape) = shape_of(collider, place) {
            return Seen::Shape(shape, *place);
        }
        let Some((handle, meshes)) = mesh.zip(self.meshes.as_ref()) else { return Seen::Nothing };
        let Some(mesh) = meshes.get(&handle.0) else { return Seen::Later };
        let triangles = mesh_triangles(mesh, place);
        if triangles.is_empty() { Seen::Nothing } else { Seen::Shape(NavShape::Triangles(triangles), *place) }
    }
}

/// What a collider that stands there is for the map. `None`: it is made from a mesh.
pub fn shape_of(collider: &Collider, place: &GlobalTransform) -> Option<NavShape> {
    let (scale, rotation, center) = place.to_scale_rotation_translation();
    let scale = scale.abs();
    let radial = scale.x.max(scale.y);
    Some(match *collider {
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
        Collider::ConvexFromMesh | Collider::TrimeshFromMesh => return None,
    })
}

/// The map knows where these stand from now on, although they are not loaded ([`Away`]): in a
/// world of kilometres one finds a way also through where nobody is. Of those that were there
/// at least once it knows more, and keeps that.
pub fn remember(world: &mut World, shapes: impl IntoIterator<Item = (Entity, NavShape)>) {
    let now = world.get_resource::<Time<Real>>().map_or(0.0, Time::elapsed_secs);
    let Some(build) = world.get_resource::<NavBuild>() else { return };
    let mut register = build.register();
    for (entity, shape) in shapes {
        if !register.knows(entity) {
            register.set(entity, shape, now);
        }
    }
}

fn mesh_triangles(mesh: &Mesh, global: &GlobalTransform) -> Vec<[Vec3; 3]> {
    use bevy::mesh::{Indices, VertexAttributeValues};
    // `try_`: of a mesh that is only on the graphics card nothing is left here.
    let Ok(VertexAttributeValues::Float32x3(positions)) = mesh.try_attribute(Mesh::ATTRIBUTE_POSITION) else {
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

type ChangedShape = (
    Or<(With<Collider>, With<ModelCollider>, With<HeightfieldCollider>)>,
    Or<(
        Changed<Collider>,
        Changed<ModelCollider>,
        Changed<HeightfieldCollider>,
        Changed<GlobalTransform>,
        Changed<RigidBody>,
        Added<NavMeshIgnore>,
        Added<NoCollision>,
        Added<Sensor>,
        Added<CharacterController>,
    )>,
);

/// What was taken away from who may be in the map.
#[derive(SystemParam)]
struct Losses<'w, 's> {
    colliders: RemovedComponents<'w, 's, Collider>,
    models: RemovedComponents<'w, 's, ModelCollider>,
    terrain: RemovedComponents<'w, 's, HeightfieldCollider>,
    away: RemovedComponents<'w, 's, Away>,
    bodies: RemovedComponents<'w, 's, RigidBody>,
    ignored: RemovedComponents<'w, 's, NavMeshIgnore>,
    without: RemovedComponents<'w, 's, NoCollision>,
    sensors: RemovedComponents<'w, 's, Sensor>,
}

/// Writes down where what stands still is.
fn follow_shapes(
    time: Res<Time<Real>>,
    settings: Res<NavMeshSettings>,
    shapes: Shapes,
    changed: Query<Entity, ChangedShape>,
    not_loaded: Query<(), With<Away>>,
    entities: &bevy::ecs::entity::Entities,
    mut losses: Losses,
    mut requests: MessageReader<RebuildNavMesh>,
    everything: Query<Entity, Or<(With<Collider>, With<ModelCollider>, With<HeightfieldCollider>)>>,
    mut build: ResMut<NavBuild>,
) {
    let build = &mut *build;
    let now = time.elapsed_secs();
    let register = build.register.clone();
    let mut register = register.lock().unwrap_or_else(PoisonError::into_inner);
    if build.settings.as_ref().is_none_or(|before| (tile::length(before), tile::margin(before)) != (tile::length(&settings), tile::margin(&settings))) {
        register.set_up(&settings, now);
    }
    if settings.is_changed() || build.settings.is_none() {
        build.settings = Some(settings.clone());
    }

    let mut look = std::mem::take(&mut build.look);
    look.extend(&changed);
    for entity in losses.away.read() {
        if entities.contains(entity) {
            build.back.insert(entity, now);
        } else {
            register.remove(entity, now);
        }
    }
    let gone = losses.colliders.read().chain(losses.models.read()).chain(losses.terrain.read());
    // Those that are not loaded stay where they were: nobody took them away.
    look.extend(gone.filter(|entity| !not_loaded.contains(*entity)));
    let maybe = losses.bodies.read().chain(losses.ignored.read()).chain(losses.without.read()).chain(losses.sensors.read());
    look.extend(maybe.filter(|entity| entities.contains(*entity) && !not_loaded.contains(*entity)));
    if requests.read().count() > 0 {
        // An explicit request does not wait for calm.
        look.extend(&everything);
        (build.asked, build.again) = (true, Again::Now);
    }

    build.moving.retain(|entity, moving| {
        let still = now - moving.last > SETTLE_SECS;
        if still && moving.left_out {
            // It stopped: the map takes it back.
            look.insert(*entity);
        }
        !still
    });
    build.back.retain(|entity, since| {
        let settled = now - *since > BACK_SECS;
        if settled {
            look.insert(*entity);
        }
        !settled
    });

    for entity in look {
        let (shape, place) = match shapes.of(entity) {
            Seen::Shape(shape, place) => (shape, place),
            Seen::Later => {
                build.look.insert(entity);
                continue;
            }
            Seen::Nothing => {
                // It has just come back, and its model is on its way.
                if !build.back.contains_key(&entity) {
                    build.moving.remove(&entity);
                    register.remove(entity, now);
                }
                continue;
            }
        };
        build.back.remove(&entity);
        if let Some(moving) = build.moving.get_mut(&entity).filter(|moving| moving.left_out) {
            if moving.place != place {
                (moving.last, moving.place) = (now, place);
            }
            continue;
        }
        // Something below it moved, the flame of a torch for example: it is written again, and
        // is where it was.
        let was_there = register.knows(entity);
        if !register.set(entity, shape, now) || !was_there {
            continue;
        }
        let moving = build.moving.entry(entity).or_insert(Moving { since: now, last: now, place, left_out: false });
        (moving.last, moving.place) = (now, place);
        // Something that moves and moves is not part of the ground: with a new map at each
        // of its steps there would never be one.
        if now - moving.since > ALWAYS_MOVING_SECS {
            moving.left_out = true;
            register.remove(entity, now);
        }
    }
    if build.asked {
        register.hurry();
    }
    // Those that changed before, and were left for when somebody is near, are not news.
    if register.news() != build.news && build.again == Again::WhenSomethingChanges {
        build.again = Again::Soon;
    }
}

/// Wait after the last change, so it does not regenerate every frame while
/// the editor drags a wall.
const SETTLE_SECS: f32 = 0.25;

/// A collider that has been moving for this long is left out of the map until it stops.
const ALWAYS_MOVING_SECS: f32 = 1.0;

/// Who comes back has its shape by then, or never: the model of an object that was loaded again
/// takes some frames.
const BACK_SECS: f32 = 10.0;

/// The most a change waits while others keep coming (a level that arrives piece by piece,
/// many doors): less for the first map of a place, without which nobody walks.
const PATIENCE: Patience = Patience { calm: SETTLE_SECS, longest: 2.0, longest_first: 0.5 };

/// Who the ground is made around: a square is worth one of them.
#[derive(SystemParam)]
struct Somebody<'w, 's> {
    agents: Query<'w, 's, (&'static NavAgent, &'static GlobalTransform)>,
    characters: Query<'w, 's, &'static GlobalTransform, (With<CharacterController>, Without<NavAgent>)>,
    cameras: Query<'w, 's, (&'static Camera, &'static GlobalTransform)>,
}

impl Somebody<'_, '_> {
    fn interests(&self, length: f32) -> Vec<Interest> {
        let here = |place: &GlobalTransform| Interest { from: place.translation().xy(), to: place.translation().xy() };
        let agents = self.agents.iter().map(|(agent, place)| Interest { to: agent.destination.map_or(place.translation(), |to| to).xy(), ..here(place) });
        let cameras = self.cameras.iter().filter(|(camera, _)| camera.is_active).map(|(_, place)| here(place));
        let mut all: Vec<Interest> = agents.chain(self.characters.iter().map(here)).chain(cameras).collect();
        // The same as long as nobody goes to another square.
        let square = |at: Vec2| ((at / length).floor() + 0.5) * length;
        all.iter_mut().for_each(|interest| *interest = Interest { from: square(interest.from), to: square(interest.to) });
        all.retain(|interest| interest.from.is_finite() && interest.to.is_finite());
        all.sort_unstable_by(|a, b| [a.from.x, a.from.y, a.to.x, a.to.y].partial_cmp(&[b.from.x, b.from.y, b.to.x, b.to.y]).expect("they are finite"));
        all.dedup();
        all
    }
}

fn start_build(time: Res<Time<Real>>, settings: Res<NavMeshSettings>, somebody: Somebody, mesh: Res<CurrentNavMesh>, far: Res<NavFar>, mut build: ResMut<NavBuild>, mut status: ResMut<NavMeshStatus>) {
    if build.task.is_some() || !(settings.auto_rebuild || build.asked) {
        return;
    }
    let look = Looked {
        interests: somebody.interests(tile::length(&settings)),
        everywhere: !somebody.agents.is_empty() || far.0.load(Ordering::Relaxed),
        settings: settings.clone(),
    };
    if build.again == Again::WhenSomethingChanges && build.looked.as_ref() == Some(&look) {
        return;
    }
    let job = Job {
        mesh: mesh.0.clone(),
        settings: look.settings.clone(),
        register: build.register.clone(),
        interests: look.interests.clone(),
        everywhere: look.everywhere,
        now: time.elapsed_secs(),
        patience: PATIENCE,
    };
    build.looked = Some(look);
    build.task = Some(job.start());
    status.set_if_neq(NavMeshStatus { building: true, ..status.clone() });
}

fn finish_build(mut build: ResMut<NavBuild>, mut current: ResMut<CurrentNavMesh>, mut status: ResMut<NavMeshStatus>) {
    let Some(task) = build.task.as_mut() else { return };
    let Some(Done { mesh, again, news }) = block_on(future::poll_once(task)) else { return };
    build.task = None;
    (build.again, build.news) = (again, news);
    build.asked &= again == Again::Now;
    let building = again != Again::WhenSomethingChanges;
    let Some(mut mesh) = mesh else {
        status.set_if_neq(NavMeshStatus { building, ..status.clone() });
        return;
    };
    build.generation += 1;
    mesh.generation = build.generation;
    *status = NavMeshStatus {
        generation: mesh.generation,
        building,
        shapes: build.register().len(),
        squares: mesh.count(),
        detailed: mesh.detailed(),
        walkable: mesh.walkable_nodes(),
        // Counting them takes a while in a large world: it is done when it is complete.
        regions: mesh.parts.get().map_or(status.regions, |parts| parts.count),
        build_ms: mesh.build_ms,
    };
    debug!(
        "nav: navmesh {}, {:.1} ms ({} shapes, {} squares, {} of them step by step, {} walkable cells, {} regions)",
        status.generation, status.build_ms, status.shapes, status.squares, status.detailed, status.walkable, status.regions
    );
    current.0 = Arc::new(mesh);
}

/// Beyond this distance, in metres, the way is looked for aside: the frame does not wait for it.
const FAR: f32 = 120.0;

/// How much the goal can have moved while a way to it was looked for aside, for how far it is.
const MOVED: f32 = 0.1;

/// How far from their way somebody can be before it is looked for again from where they are (m).
const LOST: f32 = 5.0;

/// How long the ground under who has just arrived is waited for, in seconds, before saying that
/// they can go nowhere: when nobody is making it, and when somebody is.
const GROUND: [f32; 2] = [2.0, 10.0];

/// Computes the paths of the agents that need them, in parallel.
fn plan_paths(
    time: Res<Time>,
    mesh: Res<CurrentNavMesh>,
    status: Res<NavMeshStatus>,
    far: Res<NavFar>,
    physics: PhysicsQuery,
    mut plans: ResMut<NavPlans>,
    mut agents: Query<(Entity, &NavAgent, &mut NavPath, Ref<GlobalTransform>)>,
) {
    let dt = time.delta_secs();
    let mesh = mesh.0.clone();
    plans.0.retain(|entity, plan| {
        let Ok((_, agent, mut path, global)) = agents.get_mut(*entity) else { return false };
        let Some((goal, generation, route)) = block_on(future::poll_once(plan)) else { return true };
        // It may have changed its mind in the meantime. Towards somebody who runs away the way is
        // the right one all the same, and its end is looked for again on the way.
        let little = agent.arrive_distance.max(0.25).max(goal.distance(global.translation()) * MOVED);
        if agent.destination.is_some_and(|now| now.distance(goal) <= little) {
            path.take(route, goal, generation);
        }
        false
    });
    let looking = &plans.0;
    let near = mesh.length();
    let patience = GROUND[usize::from(status.building)];
    let mut aside: Parallel<Vec<(Entity, Vec3, NavNode, Vec3)>> = Parallel::default();
    agents.par_iter_mut().for_each_init(|| aside.borrow_local_mut(), |aside, (entity, agent, mut path, global)| {
        path.age_secs += dt;
        let Some(goal) = agent.destination else {
            if path.status != NavPathStatus::Idle || path.waited > 0.0 {
                *path = NavPath { generation: path.generation, ..default() };
            }
            return;
        };
        // Where who was made in this frame is, is known at the end of it.
        if mesh.squares.is_empty() || looking.contains_key(&entity) || global.is_added() {
            return;
        }
        let moved = goal.distance(path.goal) > agent.arrive_distance.max(0.25);
        let another = path.generation != mesh.generation;
        let needs = match path.status {
            NavPathStatus::Idle => true,
            NavPathStatus::Following | NavPathStatus::Arrived => {
                let stale = another && !path.still_holds(&mesh);
                if another && !stale {
                    path.generation = mesh.generation;
                }
                let here = global.translation();
                stale || path.is_lost(here) || (moved && path.age_secs >= agent.repath_secs) || (path.age_secs >= 0.1 && path.wants_more(here, near))
            }
            // Not at each new square of a world that is loading.
            NavPathStatus::Unreachable => (moved && path.age_secs >= agent.repath_secs) || (another && path.age_secs >= 0.2) || path.age_secs >= 1.0,
        };
        if !needs {
            return;
        }
        let from = global.translation();
        if !mesh.has(mesh.square_of(goal.xy())) {
            far.0.store(true, Ordering::Relaxed);
        }
        // Nothing that stands still between the agent and the first point, at the height of what
        // it cannot step over.
        let lift = mesh.settings.step_height + 0.05;
        let reaches = |node: Vec3| {
            let to = node + UP * lift;
            let eye = from.with_z(from.z.max(to.z));
            let Ok((direction, distance)) = Dir3::new_and_length(to - eye) else { return true };
            physics.raycast(eye, direction, distance, &QueryFilter::excluding([entity]).only_still()).is_none()
        };
        match mesh.start_of(from, reaches) {
            Some(start) if from.distance_squared(goal) > FAR * FAR => aside.push((entity, from, start, goal)),
            // It has just arrived, and the ground under it is about to be made.
            None if path.status == NavPathStatus::Idle && path.waited < patience && !mesh.has_ground(mesh.square_of(from.xy())) => path.waited += dt,
            start => path.take(start.and_then(|start| mesh.find_route(from, start, goal)), goal, mesh.generation),
        }
    });
    for (entity, from, start, goal) in aside.drain() {
        let mesh = mesh.clone();
        plans.0.insert(entity, AsyncComputeTaskPool::get().spawn(async move { (goal, mesh.generation, mesh.find_route(from, start, goal)) }));
    }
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
            let own = 1.0 - input.as_ref().map_or(0.0, |input| input.root_motion.turns.clamp(0.0, 1.0));
            transform.rotation = transform.rotation.slerp(facing(velocity), (dt * 12.0 * own).min(1.0));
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

/// How far around a camera the ground is drawn, in squares, and how many squares may be made
/// ready to be drawn in a frame.
const DRAWN: i32 = 2;
const DRAWN_AT_ONCE: usize = 2;

fn debug_draw(
    settings: Res<NavMeshSettings>,
    mesh: Res<CurrentNavMesh>,
    agents: Query<(&NavPath, &GlobalTransform)>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    mut gizmos: Gizmos,
) {
    if !settings.debug_draw {
        return;
    }
    let lift = UP * 0.04;
    let color = Color::srgba(0.2, 0.8, 1.0, 0.8);
    let seen: Vec<IVec2> = cameras.iter().filter(|(camera, _)| camera.is_active).map(|(_, place)| mesh.square_of(place.translation().xy())).collect();
    let mut room = DRAWN_AT_ONCE;
    for square in &mesh.squares {
        let Some(ground) = &square.ground else { continue };
        if !seen.iter().any(|at| (*at - square.at).abs().max_element() <= DRAWN) || (!ground.is_drawn() && room == 0) {
            continue;
        }
        room -= usize::from(!ground.is_drawn());
        for polygon in ground.polygons(square.at, mesh.cell()) {
            let c = polygon.corners;
            gizmos.linestrip([c[0] + lift, c[1] + lift, c[2] + lift, c[3] + lift, c[0] + lift], color);
        }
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
    use oxide_platform::time::Duration;

    #[test]
    fn systems_have_no_access_conflicts() {
        fn ok<M>(system: impl IntoSystem<(), (), M>) {
            IntoSystem::into_system(system).initialize(&mut World::new());
        }
        ok(finish_build);
        ok(plan_paths);
        ok(follow_paths);
        ok(follow_shapes);
        ok(start_build);
        ok(debug_draw);
    }

    /// A mesh made for the graphics card alone closed the game when the map was built.
    #[test]
    fn a_mesh_that_is_only_on_the_graphics_card_is_not_in_the_map() {
        use bevy::asset::RenderAssetUsages;
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        assert_eq!(mesh_triangles(&mesh, &GlobalTransform::IDENTITY).len(), 1);
        mesh.take_gpu_data().unwrap();
        assert!(mesh_triangles(&mesh, &GlobalTransform::IDENTITY).is_empty());
    }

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
        let shapes = world
            .run_system_once(|shapes: Shapes, all: Query<Entity>| {
                let shape = |entity| if let Seen::Shape(shape, _) = shapes.of(entity) { Some(shape) } else { None };
                all.iter().filter_map(shape).collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(shapes.len(), 3);
        let mesh = build::build(&build::NavGeometry { shapes }, &NavMeshSettings::default());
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
            let builds = |app: &App| app.world().resource::<NavBuild>().task.as_ref().is_some_and(|task| !task.is_finished());
            while builds(app) || app.world().resource::<NavPlans>().0.values().any(|plan| !plan.is_finished()) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn map(app: &App) -> (u64, NavMesh) {
        let mesh = &app.world().resource::<CurrentNavMesh>().0;
        (mesh.generation, NavMesh::clone(mesh))
    }

    /// Two kilometres of ground, more than what is known step by step.
    fn wide_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, oxide_physics::OxidePhysicsPlugin))
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)));
        plugin(&mut app);
        app.insert_resource(NavMeshSettings { cell_size: 0.5, memory_mb: 16, ..default() });
        app.world_mut().spawn((Collider::Cuboid { size: Vec3::new(2044.0, 252.0, 1.0) }, Transform::from_xyz(1024.0, 128.0, -0.5)));
        app
    }

    #[test]
    fn without_news_nobody_works() {
        let mut app = wide_app();
        run(&mut app, 1.5);
        let working = |app: &App| app.world().resource::<NavBuild>().task.is_some();
        assert!(!working(&app) && !app.world().resource::<NavMeshStatus>().building);
        assert!(app.world().resource::<NavBuild>().register().changes() > 0, "nobody is near, and nobody walks");
        for change in [|_: &mut NavMeshSettings| {}, |settings: &mut NavMeshSettings| settings.debug_draw = true, |settings: &mut NavMeshSettings| settings.memory_mb = 17] {
            change(&mut app.world_mut().resource_mut::<NavMeshSettings>());
            run(&mut app, 0.2);
            for _ in 0..5 {
                app.update();
                assert!(!working(&app));
            }
        }
        // Something falls far away: that is news.
        app.world_mut().spawn((Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(1500.0, 100.0, 0.5)));
        let looks = (0..3).any(|_| {
            app.update();
            working(&app)
        });
        assert!(looks);
    }

    /// The place it arrives in was not known, and it does not say that it cannot go.
    #[test]
    fn who_arrives_waits_for_the_ground() {
        let mut app = wide_app();
        app.world_mut().spawn((oxide_physics::CharacterController::default(), Transform::from_xyz(20.0, 20.0, 1.0)));
        run(&mut app, 1.0);
        let from = Vec3::new(1500.0, 100.0, 0.9);
        assert!(!map(&app).1.has(map(&app).1.square_of(from.xy())));
        let spawn = |app: &mut App, from: Vec3| app.world_mut().spawn((NavAgent { destination: Some(from + Vec3::X * 20.0), ..default() }, Transform::from_translation(from))).id();
        let agent = spawn(&mut app, from);
        let status = |app: &App, agent: Entity| app.world().get::<NavPath>(agent).unwrap().status;
        for _ in 0..120 {
            run(&mut app, 1.0 / 60.0);
            assert_ne!(status(&app, agent), NavPathStatus::Unreachable);
        }
        assert_eq!(status(&app, agent), NavPathStatus::Following);
        // Where there is no ground nobody waits for ever.
        let lost = spawn(&mut app, Vec3::new(1500.0, 3000.0, 0.9));
        run(&mut app, GROUND[0] + 1.0);
        assert_eq!(status(&app, lost), NavPathStatus::Unreachable);
    }

    /// Also for who has just been made, and for who is put somewhere else.
    #[test]
    fn a_way_begins_where_one_is() {
        let mut app = wide_app();
        run(&mut app, 0.5);
        let agent = app.world_mut().spawn((NavAgent { destination: Some(Vec3::new(1900.0, 100.0, 0.0)), speed: 0.0, ..default() }, Transform::from_xyz(600.0, 100.0, 0.9))).id();
        for from in [600.0, 1200.0, 1203.0] {
            app.world_mut().get_mut::<Transform>(agent).unwrap().translation.x = from;
            run(&mut app, 1.5);
            let path = app.world().get::<NavPath>(agent).unwrap();
            assert_eq!((path.status, path.points[0].x), (NavPathStatus::Following, from.min(1200.0)), "a few metres are not another place");
        }
    }

    #[test]
    fn who_runs_after_a_car_finds_a_way() {
        let mut app = wide_app();
        let car = |at: f32| Vec3::new(400.0 + at * 25.0, 100.0, 0.0);
        let agent = app.world_mut().spawn((NavAgent { destination: Some(car(0.0)), speed: 5.0, ..default() }, Transform::from_xyz(20.0, 100.0, 0.9))).id();
        run(&mut app, 1.0);
        for frame in 0..180 {
            app.world_mut().get_mut::<NavAgent>(agent).unwrap().destination = Some(car(frame as f32 / 60.0));
            run(&mut app, 1.0 / 60.0);
        }
        let path = app.world().get::<NavPath>(agent).unwrap();
        assert!(path.status == NavPathStatus::Following && path.goal.distance(car(3.0)) < 40.0, "{path:?}");
        assert!(app.world().get::<Transform>(agent).unwrap().translation.x > 30.0);
        // Over open ground it is one step that goes far: the rest is not looked for until its end is near.
        assert!(path.sure < path.points.len());
        let last = path.points[path.sure - 1];
        assert!(!path.wants_more(last - Vec3::X * 100.0, 32.0) && path.wants_more(last - Vec3::X * 20.0, 32.0));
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
