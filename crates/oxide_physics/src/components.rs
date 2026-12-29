//! Oxide's physics components and their translation into the engine's types.
//!
//! The game and scenes see only these types: they are `Reflect`, they are saved
//! in scenes and edited from the inspector. A system translates them into
//! Rapier's components every time they change; the engine stays a detail
//! of this crate.

use crate::character::CharacterController;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_transform_interpolation::prelude::{TransformInterpolation, TranslationInterpolation};
use oxide_axes::{over_ground, y_up};
use oxide_net::{Copied, StillPlace};
use std::f32::consts::TAU;

/// How a body moves.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub enum RigidBody {
    /// Moved by the simulation: gravity, collisions, forces.
    #[default]
    Dynamic,
    /// Never moves (floors, walls). The cheapest.
    Static,
    /// Moved by the game through the `Transform` (or the
    /// [`CharacterController`]); it pushes dynamic bodies but is not pushed by them.
    Kinematic,
}

/// A body that stays where it is, as if time had stopped for it alone: what it stands on may not
/// be there. In a large world it is so where the part that is loaded ends.
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(on_add = stop, on_remove = go)]
pub struct Held;

fn stop(mut world: DeferredWorld, context: HookContext) {
    world.commands().entity(context.entity).try_insert(rp::RigidBodyDisabled);
}

fn go(mut world: DeferredWorld, context: HookContext) {
    if let Ok(mut entity) = world.commands().get_entity(context.entity) {
        entity.try_remove::<rp::RigidBodyDisabled>();
    }
}

/// The shape used for collisions and queries, in the entity's local space
/// (the `Transform` scale applies).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub enum Collider {
    /// Box: full sizes forward (X), right (Y) and up (Z).
    Cuboid { size: Vec3 },
    Sphere { radius: f32 },
    /// Standing capsule (along Z): `height` is the total height, caps included.
    Capsule { radius: f32, height: f32 },
    /// Standing cylinder (along Z).
    Cylinder { radius: f32, height: f32 },
    /// Convex hull of the entity's `Mesh3d`. Good for dynamic objects.
    ConvexFromMesh,
    /// The triangles of the entity's `Mesh3d`. Only for static or kinematic bodies.
    TrimeshFromMesh,
}

/// Turns the shapes of Rapier that stand along Y: their Y goes up (Z), their Z
/// forward (X) and their X right (Y). Being a cycle of the axes it mirrors nothing.
pub(crate) const STAND: Quat = Quat::from_xyzw(0.5, 0.5, 0.5, 0.5);

/// Sides of the prism that stands for the cylinder of a character.
const CHARACTER_SIDES: u32 = 32;

impl Default for Collider {
    fn default() -> Self {
        Self::Cuboid { size: Vec3::ONE }
    }
}

impl Collider {
    /// The shape of the physics engine, if it can be built without a mesh.
    ///
    /// Rapier's cylinder stands along Y: it goes in a compound that turns it.
    /// The character controller of Rapier reads the normals of a compound
    /// without turning them (a character would never be on the ground), so a
    /// `character` gets a prism with many sides instead.
    pub(crate) fn to_engine(self, character: bool) -> Option<rp::Collider> {
        Some(match self {
            Collider::Cuboid { size } => rp::Collider::cuboid(size.x / 2.0, size.y / 2.0, size.z / 2.0),
            Collider::Sphere { radius } => rp::Collider::ball(radius),
            Collider::Capsule { radius, height } => rp::Collider::capsule_z((height / 2.0 - radius).max(0.0), radius),
            Collider::Cylinder { radius, height } if character => {
                let rim = (0..CHARACTER_SIDES).map(|i| Vec2::from_angle(i as f32 / CHARACTER_SIDES as f32 * TAU) * radius);
                let points: Vec<Vec3> = rim.flat_map(|p| [over_ground(p, height / 2.0), over_ground(p, -height / 2.0)]).collect();
                rp::Collider::convex_hull(&points)?
            }
            Collider::Cylinder { radius, height } => {
                rp::Collider::compound(vec![(Vec3::ZERO, STAND, rp::Collider::cylinder(height / 2.0, radius))])
            }
            Collider::ConvexFromMesh | Collider::TrimeshFromMesh => return None,
        })
    }

    fn from_mesh(self) -> Option<rp::AsyncCollider> {
        match self {
            Collider::ConvexFromMesh => Some(rp::AsyncCollider(rp::ComputedColliderShape::ConvexHull)),
            Collider::TrimeshFromMesh => {
                Some(rp::AsyncCollider(rp::ComputedColliderShape::TriMesh(rp::TriMeshFlags::default())))
            }
            _ => None,
        }
    }
}

/// Friction and bounce of a surface.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct PhysicsMaterial {
    /// Friction coefficient: 0 = ice, 1 = rubber.
    pub friction: f32,
    /// Bounce: 0 = none, 1 = perfectly elastic.
    pub restitution: f32,
}

impl Default for PhysicsMaterial {
    fn default() -> Self {
        Self { friction: 0.5, restitution: 0.0 }
    }
}

/// Mass in kg. Without this component the mass is derived from the volume of the
/// collider (density 1).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Mass(pub f32);

impl Default for Mass {
    fn default() -> Self {
        Self(1.0)
    }
}

/// Damping: how fast a body loses speed by itself (1/s).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Damping {
    pub linear: f32,
    pub angular: f32,
    /// Multiplies gravity for this body (0 = floats).
    pub gravity_scale: f32,
}

impl Default for Damping {
    fn default() -> Self {
        Self { linear: 0.0, angular: 0.0, gravity_scale: 1.0 }
    }
}

/// A collider that does not block: it records who enters and who leaves and reports it with
/// [`TriggerEntered`] and [`TriggerExited`].
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct Sensor;

/// Collision layers: two colliders touch if each belongs to
/// at least one layer that the other filters. By default everything touches everything.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct CollisionLayers {
    /// Bits of the layers it belongs to.
    pub memberships: u32,
    /// Bits of the layers it interacts with.
    pub filters: u32,
}

impl Default for CollisionLayers {
    fn default() -> Self {
        Self::ALL
    }
}

impl CollisionLayers {
    pub const ALL: Self = Self { memberships: u32::MAX, filters: u32::MAX };
    pub const NONE: Self = Self { memberships: 0, filters: 0 };

    pub fn new(memberships: u32, filters: u32) -> Self {
        Self { memberships, filters }
    }

    pub fn interacts_with(self, other: Self) -> bool {
        self.memberships & other.filters != 0 && other.memberships & self.filters != 0
    }

    pub(crate) fn to_engine(self) -> rp::CollisionGroups {
        rp::CollisionGroups::new(
            rp::Group::from_bits_retain(self.memberships),
            rp::Group::from_bits_retain(self.filters),
        )
    }
}

/// Velocity of a body, in m/s and rad/s, in world space.
///
/// After every step it reports the velocity computed by the simulation; if the
/// game changes it, the new velocity applies from the next step.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Velocity {
    pub linear: Vec3,
    pub angular: Vec3,
}

/// Message: `other` entered the sensor `sensor`.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerEntered {
    pub sensor: Entity,
    pub other: Entity,
}

/// Message: `other` left the sensor `sensor`.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerExited {
    pub sensor: Entity,
    pub other: Entity,
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<RigidBody>()
        .register_type::<Collider>()
        .register_type::<PhysicsMaterial>()
        .register_type::<Mass>()
        .register_type::<Damping>()
        .register_type::<Sensor>()
        .register_type::<CollisionLayers>()
        .register_type::<Velocity>()
        .register_type::<crate::model::NoCollision>()
        .add_message::<TriggerEntered>()
        .add_message::<TriggerExited>()
        .add_systems(
            PreUpdate,
            (
                sync_bodies,
                (sync_colliders, scale_cylinders).chain(),
                crate::heightfield::sync_heightfields,
                crate::model::sync_models,
                sync_materials,
                sync_mass,
                sync_damping,
                sync_sensors,
                sync_layers,
                sync_velocity_components,
                cleanup_removed,
            ),
        )
        // The velocity written by the game enters before the step; the computed one
        // goes out right after, so `Update` and `FixedUpdate` systems see it.
        // Both inside the physics step: a game system `.before(PhysicsSystems)` that writes a
        // velocity is read in this step, one `.after(PhysicsSystems)` reads the new one.
        .add_systems(FixedUpdate, push_velocity.in_set(crate::PhysicsSystems).before(rp::PhysicsSet::SyncBackend))
        .add_systems(FixedUpdate, (pull_velocity, trigger_messages).in_set(crate::PhysicsSystems).after(rp::PhysicsSet::Writeback));
}

type BodyChanged = Or<(Changed<RigidBody>, Added<Copied>)>;

/// A body that is only a copy of the server's is not simulated here, or it would leave the
/// way that arrives: it is put along it, and pushes and stops who meets it.
#[allow(clippy::type_complexity)]
fn sync_bodies(
    mut commands: Commands,
    changed: Query<Entity, (With<RigidBody>, BodyChanged)>,
    mut no_longer_copied: RemovedComponents<Copied>,
    bodies: Query<(Entity, &RigidBody, Has<CharacterController>, Has<Copied>, Has<StillPlace>)>,
) {
    for (entity, body, character, copied, by_itself) in bodies.iter_many(changed.iter().chain(no_longer_copied.read())).flatten() {
        let engine = match body {
            RigidBody::Static => rp::RigidBody::Fixed,
            RigidBody::Dynamic if !copied => rp::RigidBody::Dynamic,
            _ => rp::RigidBody::KinematicPositionBased,
        };
        let mut entity = commands.entity(entity);
        entity.insert(engine);
        entity.remove::<(TransformInterpolation, TranslationInterpolation)>();
        // Rendering runs at a free frequency, physics at a fixed step: the
        // moving bodies are interpolated between the last two steps.
        // Characters are not: with interpolation active (full app, that is after
        // `App::finish`) Rapier's controller loses about 40% of the
        // movement at every step (6 m/s become ~3.7). Until the exact
        // point of the interaction between bevy_rapier and interpolation is found
        // the right speed is preferred over smoothness.
        // A copy is already put at every frame where it was at that moment, if it does not find
        // out by itself where it is, step by step.
        if *body != RigidBody::Static && !character && (!copied || by_itself) {
            entity.insert(TransformInterpolation);
        }
    }
}

type ColliderChanged = Or<(Changed<Collider>, Added<CharacterController>)>;

fn sync_colliders(mut commands: Commands, colliders: Query<(Entity, &Collider, Has<CharacterController>), ColliderChanged>) {
    for (entity, collider, character) in &colliders {
        let mut entity = commands.entity(entity);
        if let Some(shape) = collider.to_engine(character) {
            entity.remove::<rp::AsyncCollider>().insert(shape);
        } else if let Some(from_mesh) = collider.from_mesh() {
            // Rapier builds the collider when the `Mesh3d` is ready.
            entity.remove::<rp::Collider>().insert(from_mesh);
        }
    }
}

/// `bevy_rapier` scales the parts of a compound as if they were not turned: the
/// cylinders get the scale of their entity already along their own axes.
fn scale_cylinders(
    mut commands: Commands,
    colliders: Query<
        (Entity, &Collider, &GlobalTransform, Option<&rp::ColliderScale>, Has<CharacterController>),
        Or<(ColliderChanged, Changed<GlobalTransform>)>,
    >,
) {
    for (entity, collider, transform, current, character) in &colliders {
        if matches!(collider, Collider::Cylinder { .. }) && !character {
            let scale = y_up::size_back(transform.scale());
            if !matches!(current, Some(rp::ColliderScale::Absolute(current)) if current.abs_diff_eq(scale, 1e-4)) {
                commands.entity(entity).insert(rp::ColliderScale::Absolute(scale));
            }
        } else if current.is_some() {
            commands.entity(entity).remove::<rp::ColliderScale>();
        }
    }
}

fn sync_materials(mut commands: Commands, materials: Query<(Entity, &PhysicsMaterial), Changed<PhysicsMaterial>>) {
    for (entity, material) in &materials {
        commands.entity(entity).insert((
            rp::Friction::coefficient(material.friction),
            rp::Restitution::coefficient(material.restitution),
        ));
    }
}

fn sync_mass(mut commands: Commands, masses: Query<(Entity, &Mass), Changed<Mass>>) {
    for (entity, mass) in &masses {
        commands.entity(entity).insert(rp::ColliderMassProperties::Mass(mass.0.max(1e-4)));
    }
}

fn sync_damping(mut commands: Commands, damping: Query<(Entity, &Damping), Changed<Damping>>) {
    for (entity, damping) in &damping {
        commands.entity(entity).insert((
            rp::Damping { linear_damping: damping.linear, angular_damping: damping.angular },
            rp::GravityScale(damping.gravity_scale),
        ));
    }
}

fn sync_sensors(mut commands: Commands, sensors: Query<Entity, Added<Sensor>>) {
    for entity in &sensors {
        // Rapier leaves out the pairs without a dynamic body unless asked: a character
        // (kinematic) that walks into a volume standing still would not be noticed.
        // Static with static stays out: the floor a volume stands on is not news.
        let pairs = rp::ActiveCollisionTypes::default() | rp::ActiveCollisionTypes::KINEMATIC_STATIC | rp::ActiveCollisionTypes::KINEMATIC_KINEMATIC;
        commands.entity(entity).insert((rp::Sensor, rp::ActiveEvents::COLLISION_EVENTS, pairs));
    }
}

fn sync_layers(mut commands: Commands, layers: Query<(Entity, &CollisionLayers), Changed<CollisionLayers>>) {
    for (entity, layers) in &layers {
        commands.entity(entity).insert(layers.to_engine());
    }
}

/// Rapier's velocity is kept only on whoever has ours.
fn sync_velocity_components(mut commands: Commands, bodies: Query<(Entity, &Velocity), Added<Velocity>>) {
    for (entity, velocity) in &bodies {
        commands.entity(entity).insert(rp::Velocity { linear: velocity.linear, angular: velocity.angular });
    }
}

/// If the game removes one of our components, the engine's one is removed too.
#[allow(clippy::too_many_arguments)]
fn cleanup_removed(
    mut commands: Commands,
    mut bodies: RemovedComponents<RigidBody>,
    mut colliders: RemovedComponents<Collider>,
    mut materials: RemovedComponents<PhysicsMaterial>,
    mut masses: RemovedComponents<Mass>,
    mut damping: RemovedComponents<Damping>,
    mut sensors: RemovedComponents<Sensor>,
    mut layers: RemovedComponents<CollisionLayers>,
    mut velocities: RemovedComponents<Velocity>,
) {
    let mut with = |entity: Entity, f: &dyn Fn(&mut EntityCommands)| {
        if let Ok(mut entity) = commands.get_entity(entity) {
            f(&mut entity);
        }
    };
    for e in bodies.read() {
        with(e, &|c| {
            c.try_remove::<(rp::RigidBody, TransformInterpolation, TranslationInterpolation)>();
        });
    }
    for e in colliders.read() {
        with(e, &|c| {
            c.try_remove::<(rp::Collider, rp::AsyncCollider, rp::ColliderScale)>();
        });
    }
    for e in materials.read() {
        with(e, &|c| {
            c.try_remove::<(rp::Friction, rp::Restitution)>();
        });
    }
    for e in masses.read() {
        with(e, &|c| {
            c.try_remove::<rp::ColliderMassProperties>();
        });
    }
    for e in damping.read() {
        with(e, &|c| {
            c.try_remove::<(rp::Damping, rp::GravityScale)>();
        });
    }
    for e in sensors.read() {
        with(e, &|c| {
            c.try_remove::<(rp::Sensor, rp::ActiveEvents, rp::ActiveCollisionTypes)>();
        });
    }
    for e in layers.read() {
        with(e, &|c| {
            c.try_remove::<rp::CollisionGroups>();
        });
    }
    for e in velocities.read() {
        with(e, &|c| {
            c.try_remove::<rp::Velocity>();
        });
    }
}

fn push_velocity(mut bodies: Query<(&Velocity, &mut rp::Velocity), Changed<Velocity>>) {
    for (velocity, mut engine) in &mut bodies {
        engine.linear = velocity.linear;
        engine.angular = velocity.angular;
    }
}

fn pull_velocity(mut bodies: Query<(&mut Velocity, &rp::Velocity)>) {
    for (mut velocity, engine) in &mut bodies {
        // Without marking the change: `push_velocity` must see only the
        // game's changes, not ours.
        let velocity = velocity.bypass_change_detection();
        velocity.linear = engine.linear;
        velocity.angular = engine.angular;
    }
}

/// Translates the engine's collision events that concern a [`Sensor`].
///
/// A model or a terrain has several colliders: it enters with the first one that
/// touches and leaves with the last one, and the messages name the entity
/// the game knows.
fn trigger_messages(
    mut events: MessageReader<rp::CollisionEvent>,
    sensors: Query<(), With<Sensor>>,
    owners: Query<&crate::heightfield::ColliderOf>,
    // The owner of the colliders that touch: when they go away it cannot be asked.
    mut known: Local<bevy::ecs::entity::EntityHashMap<Entity>>,
    mut touching: Local<bevy::platform::collections::HashMap<(Entity, Entity), u32>>,
    mut entered: MessageWriter<TriggerEntered>,
    mut exited: MessageWriter<TriggerExited>,
) {
    for event in events.read() {
        let (a, b, started) = match *event {
            rp::CollisionEvent::Started(a, b, _) => (a, b, true),
            rp::CollisionEvent::Stopped(a, b, _) => (a, b, false),
        };
        let [a, b] = [a, b].map(|collider| match owners.get(collider) {
            Ok(owner) => {
                known.insert(collider, owner.0);
                owner.0
            }
            Err(_) => known.get(&collider).copied().unwrap_or(collider),
        });
        for (sensor, other) in [(a, b), (b, a)] {
            if !sensors.contains(sensor) {
                continue;
            }
            let count = touching.entry((sensor, other)).or_default();
            if started {
                *count += 1;
                if *count == 1 {
                    entered.write(TriggerEntered { sensor, other });
                }
            } else {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    touching.remove(&(sensor, other));
                    exited.write(TriggerExited { sensor, other });
                }
            }
        }
    }
    if touching.is_empty() {
        known.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(sync_colliders).initialize(&mut World::new());
        IntoSystem::into_system(scale_cylinders).initialize(&mut World::new());
        IntoSystem::into_system(crate::heightfield::sync_heightfields).initialize(&mut World::new());
    }
}
