//! I componenti di fisica di Oxide e la loro traduzione nei tipi del motore.
//!
//! Il gioco e le scene vedono solo questi tipi: sono `Reflect`, si salvano
//! nelle scene e si modificano dall'inspector. Un sistema li traduce nei
//! componenti di Rapier ogni volta che cambiano; il motore resta un dettaglio
//! di questo crate.

use crate::character::CharacterController;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_transform_interpolation::prelude::{TransformInterpolation, TranslationInterpolation};
use oxide_axes::{over_ground, y_up};
use std::f32::consts::TAU;

/// Come si muove un corpo.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub enum RigidBody {
    /// Mosso dalla simulazione: gravità, urti, forze.
    #[default]
    Dynamic,
    /// Non si muove mai (pavimenti, muri). Il più economico.
    Static,
    /// Lo muove il gioco attraverso il `Transform` (o il
    /// [`CharacterController`]); spinge i corpi dinamici ma non ne è spinto.
    Kinematic,
}

/// La forma usata per urti e interrogazioni, nello spazio locale dell'entità
/// (la scala del `Transform` si applica).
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
    /// Inviluppo convesso della `Mesh3d` dell'entità. Buono per oggetti dinamici.
    ConvexFromMesh,
    /// I triangoli della `Mesh3d` dell'entità. Solo per corpi statici o cinematici.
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

/// Attrito e rimbalzo di una superficie.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct PhysicsMaterial {
    /// Coefficiente d'attrito: 0 = ghiaccio, 1 = gomma.
    pub friction: f32,
    /// Rimbalzo: 0 = nessuno, 1 = perfettamente elastico.
    pub restitution: f32,
}

impl Default for PhysicsMaterial {
    fn default() -> Self {
        Self { friction: 0.5, restitution: 0.0 }
    }
}

/// Massa in kg. Senza questo componente la massa si ricava dal volume del
/// collider (densità 1).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Mass(pub f32);

impl Default for Mass {
    fn default() -> Self {
        Self(1.0)
    }
}

/// Smorzamento: quanto in fretta un corpo perde velocità da solo (1/s).
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Damping {
    pub linear: f32,
    pub angular: f32,
    /// Moltiplica la gravità per questo corpo (0 = fluttua).
    pub gravity_scale: f32,
}

impl Default for Damping {
    fn default() -> Self {
        Self { linear: 0.0, angular: 0.0, gravity_scale: 1.0 }
    }
}

/// Un collider che non blocca: registra chi entra e chi esce e lo segnala con
/// [`TriggerEntered`] e [`TriggerExited`].
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct Sensor;

/// Layer di collisione: due collider si toccano se ciascuno appartiene ad
/// almeno un layer che l'altro filtra. Di default tutto tocca tutto.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq)]
#[reflect(Component, Default)]
pub struct CollisionLayers {
    /// Bit dei layer a cui appartiene.
    pub memberships: u32,
    /// Bit dei layer con cui interagisce.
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

/// Velocità di un corpo, in m/s e rad/s, nello spazio del mondo.
///
/// Dopo ogni passo riporta la velocità calcolata dalla simulazione; se il
/// gioco la cambia, la nuova velocità vale dal passo successivo.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Velocity {
    pub linear: Vec3,
    pub angular: Vec3,
}

/// Messaggio: `other` è entrato nel sensore `sensor`.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerEntered {
    pub sensor: Entity,
    pub other: Entity,
}

/// Messaggio: `other` è uscito dal sensore `sensor`.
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
        .add_message::<TriggerEntered>()
        .add_message::<TriggerExited>()
        .add_systems(
            PreUpdate,
            (
                sync_bodies,
                (sync_colliders, scale_cylinders).chain(),
                crate::heightfield::sync_heightfields,
                sync_materials,
                sync_mass,
                sync_damping,
                sync_sensors,
                sync_layers,
                sync_velocity_components,
                cleanup_removed,
            ),
        )
        // La velocità scritta dal gioco entra prima del passo; quella calcolata
        // esce subito dopo, così i sistemi di `Update` e `FixedUpdate` la vedono.
        .add_systems(FixedUpdate, push_velocity.before(rp::PhysicsSet::SyncBackend))
        .add_systems(FixedUpdate, (pull_velocity, trigger_messages).after(rp::PhysicsSet::Writeback));
}

fn sync_bodies(mut commands: Commands, bodies: Query<(Entity, &RigidBody, Has<CharacterController>), Changed<RigidBody>>) {
    for (entity, body, character) in &bodies {
        let engine = match body {
            RigidBody::Dynamic => rp::RigidBody::Dynamic,
            RigidBody::Static => rp::RigidBody::Fixed,
            RigidBody::Kinematic => rp::RigidBody::KinematicPositionBased,
        };
        let mut entity = commands.entity(entity);
        entity.insert(engine);
        entity.remove::<(TransformInterpolation, TranslationInterpolation)>();
        // Il rendering gira a frequenza libera, la fisica a passo fisso: i
        // corpi che si muovono vengono interpolati fra gli ultimi due passi.
        // I personaggi no: con l'interpolazione attiva (app completa, cioè dopo
        // `App::finish`) il controller di Rapier perde circa il 40% dello
        // spostamento a ogni passo (6 m/s diventano ~3,7). Finché non si trova
        // il punto esatto dell'interazione fra bevy_rapier e l'interpolazione
        // si preferisce la velocità giusta alla fluidità.
        match (body, character) {
            (RigidBody::Static, _) | (_, true) => {}
            (_, false) => {
                entity.insert(TransformInterpolation);
            }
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
            // Rapier costruisce il collider quando la `Mesh3d` è pronta.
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
        commands.entity(entity).insert((rp::Sensor, rp::ActiveEvents::COLLISION_EVENTS));
    }
}

fn sync_layers(mut commands: Commands, layers: Query<(Entity, &CollisionLayers), Changed<CollisionLayers>>) {
    for (entity, layers) in &layers {
        commands.entity(entity).insert(layers.to_engine());
    }
}

/// La velocità di Rapier si tiene solo su chi ha la nostra.
fn sync_velocity_components(mut commands: Commands, bodies: Query<(Entity, &Velocity), Added<Velocity>>) {
    for (entity, velocity) in &bodies {
        commands.entity(entity).insert(rp::Velocity { linear: velocity.linear, angular: velocity.angular });
    }
}

/// Se il gioco toglie un nostro componente, si toglie anche quello del motore.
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
            c.try_remove::<(rp::Sensor, rp::ActiveEvents)>();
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
        // Senza segnare il cambiamento: `push_velocity` deve vedere solo le
        // modifiche del gioco, non le nostre.
        let velocity = velocity.bypass_change_detection();
        velocity.linear = engine.linear;
        velocity.angular = engine.angular;
    }
}

/// Traduce gli eventi di collisione del motore che riguardano un [`Sensor`].
fn trigger_messages(
    mut events: MessageReader<rp::CollisionEvent>,
    sensors: Query<(), With<Sensor>>,
    mut entered: MessageWriter<TriggerEntered>,
    mut exited: MessageWriter<TriggerExited>,
) {
    for event in events.read() {
        let (a, b, started) = match *event {
            rp::CollisionEvent::Started(a, b, _) => (a, b, true),
            rp::CollisionEvent::Stopped(a, b, _) => (a, b, false),
        };
        for (sensor, other) in [(a, b), (b, a)] {
            if !sensors.contains(sensor) {
                continue;
            }
            if started {
                entered.write(TriggerEntered { sensor, other });
            } else {
                exited.write(TriggerExited { sensor, other });
            }
        }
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
