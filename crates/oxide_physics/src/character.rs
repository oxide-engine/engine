//! Character controller cinematico: move-and-slide con pendenze, gradini,
//! aggancio al suolo, stato "a terra" e spinta dei corpi dinamici.
//!
//! Il gioco scrive la velocità voluta in [`CharacterInput`] (in `Update`, o in
//! `FixedUpdate` prima di [`CharacterSystems`]) e legge [`CharacterState`].
//! La forma è il [`Collider`] dell'entità, di default una capsula. Sotto c'è il
//! character controller di Rapier; gravità e salto li gestisce questo modulo.
//!
//! ```ignore
//! commands.spawn((CharacterController::default(), Transform::from_xyz(0.0, 1.0, 0.0)));
//! ```

use crate::components::{Collider, RigidBody};
use bevy::prelude::*;
use bevy::shape::Aabb3d;
use bevy_rapier3d::parry::bounding_volume::BoundingVolume;
use bevy_rapier3d::parry::query::{ContactManifold, DefaultQueryDispatcher, PersistentQueryDispatcher};
use bevy_rapier3d::prelude as rp;

/// Parametri del controller. Richiede un corpo cinematico e un collider
/// (una capsula, se non ce n'è già uno).
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(
    RigidBody = RigidBody::Kinematic,
    Collider = Collider::Capsule { radius: 0.4, height: 1.8 },
    CharacterInput,
    CharacterState
)]
pub struct CharacterController {
    /// Pendenza massima su cui si cammina, in gradi. Oltre, si scivola giù e
    /// non si sale.
    pub max_slope_degrees: f32,
    /// Altezza massima di un gradino che si sale senza saltare (0 = nessuno).
    pub step_height: f32,
    /// Accelerazione di gravità verso il basso (m/s²).
    pub gravity: f32,
    /// Distanza entro cui il personaggio resta incollato al suolo quando
    /// scende pendenze e gradini (0 = mai).
    pub snap_distance: f32,
    /// "Forza" della spinta sui corpi dinamici, espressa come massa in kg.
    /// 0 = non spinge.
    pub push_mass: f32,
}

impl Default for CharacterController {
    fn default() -> Self {
        Self { max_slope_degrees: 45.0, step_height: 0.3, gravity: 20.0, snap_distance: 0.2, push_mass: 80.0 }
    }
}

/// Cosa vuole fare il personaggio.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct CharacterInput {
    /// Velocità orizzontale voluta nello spazio del mondo (m/s); la Y è ignorata.
    pub velocity: Vec3,
    /// Se maggiore di zero e il personaggio è a terra, salta con questa
    /// velocità verticale. Consumato dal passo successivo.
    pub jump_speed: f32,
}

/// Lo stato calcolato dal controller dopo ogni passo.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct CharacterState {
    pub grounded: bool,
    /// Normale del suolo sotto i piedi (Y se in aria o se non nota).
    pub ground_normal: Vec3,
    /// Velocità effettiva dell'ultimo passo.
    pub velocity: Vec3,
}

impl Default for CharacterState {
    fn default() -> Self {
        Self { grounded: false, ground_normal: Vec3::Y, velocity: Vec3::ZERO }
    }
}

/// I sistemi del controller in `FixedUpdate`, prima del passo di fisica.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterSystems;

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<CharacterController>()
        .register_type::<CharacterInput>()
        .register_type::<CharacterState>()
        .configure_sets(FixedUpdate, CharacterSystems.before(rp::PhysicsSet::SyncBackend))
        .add_systems(PreUpdate, configure_controllers)
        .add_systems(FixedUpdate, (apply_teleports, request_movement).chain().in_set(CharacterSystems))
        .add_systems(FixedUpdate, read_results.after(rp::PhysicsSet::Writeback));
}

/// Traduce i nostri parametri in quelli del controller di Rapier.
fn configure_controllers(
    mut commands: Commands,
    controllers: Query<(Entity, &CharacterController, Option<&rp::KinematicCharacterController>), Changed<CharacterController>>,
) {
    for (entity, controller, existing) in &controllers {
        let slope = controller.max_slope_degrees.clamp(0.0, 89.0).to_radians();
        let mut engine = existing.cloned().unwrap_or_default();
        engine.up = Vec3::Y;
        engine.offset = rp::CharacterLength::Absolute(0.01);
        engine.slide = true;
        engine.max_slope_climb_angle = slope;
        engine.min_slope_slide_angle = slope;
        engine.autostep = (controller.step_height > 0.0).then(|| rp::CharacterAutostep {
            max_height: rp::CharacterLength::Absolute(controller.step_height),
            min_width: rp::CharacterLength::Absolute(0.1),
            include_dynamic_bodies: false,
        });
        engine.snap_to_ground = (controller.snap_distance > 0.0).then_some(rp::CharacterLength::Absolute(controller.snap_distance));
        engine.apply_impulse_to_dynamic_bodies = controller.push_mass > 0.0;
        engine.custom_mass = Some(controller.push_mass.max(1e-3));
        // Non si cammina sopra i sensori.
        engine.filter_flags = rp::QueryFilterFlags::EXCLUDE_SENSORS;
        commands.entity(entity).insert(engine);
        if existing.is_none() {
            commands.entity(entity).insert(CharacterSync::default());
        }
    }
}

/// La posizione che la fisica ha scritto nel `Transform` all'ultimo passo.
/// Se al passo dopo il `Transform` è altrove, l'ha spostato il gioco: è un
/// teletrasporto (nuova partita, rinascita, caricamento di un salvataggio).
#[derive(Component, Default)]
pub(crate) struct CharacterSync {
    written: Option<Vec3>,
}

/// Sotto questa distanza la differenza è rumore (interpolazione visiva), non
/// un teletrasporto.
pub(crate) const TELEPORT_DISTANCE: f32 = 0.25;

/// Il controller di Rapier parte dalla posizione del suo collider, che il
/// motore aggiorna dal `Transform` solo dopo averlo mosso: senza questo
/// sistema un teletrasporto verrebbe annullato al passo successivo.
fn apply_teleports(
    mut context: rp::WriteRapierContext,
    mut characters: Query<
        (&Transform, &mut GlobalTransform, &CharacterSync, &rp::RapierRigidBodyHandle, Option<&rp::RapierColliderHandle>),
        (With<CharacterController>, Without<ChildOf>),
    >,
) {
    let Ok(mut context) = context.single_mut() else {
        return;
    };
    for (transform, mut global, sync, body, collider) in &mut characters {
        // Il `GlobalTransform` è ancora quello interpolato dell'ultimo frame:
        // Rapier lo prenderebbe per uno spostamento del gioco e riporterebbe
        // indietro il corpo (il personaggio andrebbe più piano). Si allinea al
        // `Transform`, che a inizio passo è la posizione vera.
        let aligned = GlobalTransform::from(*transform);
        if *global != aligned {
            *global = aligned;
        }
        let Some(written) = sync.written else { continue };
        if transform.translation.distance(written) < TELEPORT_DISTANCE {
            continue;
        }
        let pose = bevy_rapier3d::rapier::math::Pose::from_parts(transform.translation, transform.rotation);
        if let Some(body) = context.rigidbody_set.bodies.get_mut(body.0) {
            body.set_position(pose, true);
        }
        if let Some(collider) = collider.and_then(|c| context.colliders.colliders.get_mut(c.0)) {
            collider.set_position(pose);
        }
    }
}

/// Velocità voluta più gravità → spostamento chiesto al controller di Rapier.
fn request_movement(
    time: Res<Time>,
    mut characters: Query<(&CharacterController, &mut CharacterInput, &mut CharacterState, &mut rp::KinematicCharacterController)>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for (controller, mut input, mut state, mut engine) in &mut characters {
        let mut vertical = state.velocity.y;
        if state.grounded && input.jump_speed > 0.0 {
            vertical = input.jump_speed;
            state.grounded = false;
        } else if state.grounded {
            vertical = 0.0;
        }
        input.jump_speed = 0.0;
        // Snapping to the ground keeps a walking character on slopes and steps
        // going down. In the air it would pull a falling (or jumping)
        // character onto whatever it brushes past.
        engine.snap_to_ground = (state.grounded && controller.snap_distance > 0.0)
            .then_some(rp::CharacterLength::Absolute(controller.snap_distance));
        // La gravità agisce solo in aria. A terra non si chiede di scendere:
        // il controller di Rapier, con uno spostamento verso il basso dentro il
        // suo margine (`offset`), a volte lo accetta e il personaggio affonda
        // di qualche millimetro a passo. In discesa lo tiene giù lo
        // `snap_to_ground`; se il suolo sparisce, il passo dopo è in aria.
        if !state.grounded {
            vertical -= controller.gravity * dt;
        }
        state.velocity.y = vertical;
        let horizontal = Vec3::new(input.velocity.x, 0.0, input.velocity.z);
        engine.translation = Some((horizontal + Vec3::Y * vertical) * dt);
    }
}

/// How close (m) a walkable surface must be to count as ground: Rapier's own
/// prediction for an absolute `offset` of 0.01 (`offset + 0.05`).
const GROUND_PREDICTION: f32 = 0.06;

/// The most upright walkable surface the character's collider touches (or
/// nearly touches), if any.
///
/// Rapier's `grounded` counts any contact whose normal points even slightly
/// upwards (up to 89.94° from vertical): the side of a sphere or of a capsule
/// next to the character, or a steep slope. Coming down from a jump next to
/// a rock, the character stopped on the rock's steep flank, in mid-air and
/// "grounded", for good; rising next to it, the jump ended after one step.
fn walkable_ground(
    context: &rp::RapierContext,
    character: Entity,
    collider: &bevy_rapier3d::rapier::geometry::Collider,
    engine: &rp::KinematicCharacterController,
    walkable: f32,
) -> Option<Vec3> {
    let pose = *collider.position();
    let aabb = collider.compute_aabb().loosened(GROUND_PREDICTION);
    let filter = rp::QueryFilter {
        flags: engine.filter_flags,
        groups: engine.filter_groups,
        exclude_collider: Some(character),
        ..default()
    };
    let mut manifolds: Vec<ContactManifold<(), ()>> = Vec::new();
    let mut best: Option<Vec3> = None;
    context.intersect_aabb_conservative(Aabb3d::new((aabb.mins + aabb.maxs) * 0.5, aabb.half_extents()), filter, |_, other| {
        manifolds.clear();
        let pose12 = pose.inv_mul(other.position());
        let _ = DefaultQueryDispatcher.contact_manifolds(&pose12, collider.shape(), other.shape(), GROUND_PREDICTION, &mut manifolds, &mut None);
        for manifold in &manifolds {
            let normal = -(pose.rotation * manifold.local_n1);
            let touching = manifold.points.iter().any(|p| p.dist <= GROUND_PREDICTION);
            if touching && normal.y >= walkable && best.is_none_or(|b| normal.y > b.y) {
                best = Some(normal);
            }
        }
        true
    });
    best
}

/// Dopo il passo: a terra o no, velocità effettiva, normale del suolo.
fn read_results(
    time: Res<Time>,
    context: rp::ReadRapierContext,
    mut characters: Query<(
        Entity,
        &CharacterController,
        &mut CharacterState,
        &rp::KinematicCharacterController,
        &rp::KinematicCharacterControllerOutput,
        &Transform,
        Option<&rp::RapierColliderHandle>,
        Option<&mut CharacterSync>,
    )>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let Ok(context) = context.single() else {
        return;
    };
    for (entity, controller, mut state, engine, output, transform, handle, sync) in &mut characters {
        if let Some(mut sync) = sync {
            sync.written = Some(transform.translation);
        }
        let walkable = controller.max_slope_degrees.clamp(0.0, 89.0).to_radians().cos();
        let moved = output.effective_translation / dt;
        // A character on its way up (a jump) is not on the ground, even if
        // the floor is still within reach.
        let rising = state.velocity.y > 0.0;
        let ground = handle
            .and_then(|h| context.colliders.colliders.get(h.0))
            .filter(|_| !rising)
            .and_then(|collider| walkable_ground(&context, entity, collider, engine, walkable));
        state.grounded = ground.is_some();
        state.ground_normal = ground.unwrap_or(Vec3::Y);
        // Pavimenti e soffitti fermano la velocità verticale.
        let vertical = if state.grounded {
            0.0
        } else if output.effective_translation.y.abs() < output.desired_translation.y.abs() - 1e-4 {
            moved.y
        } else {
            state.velocity.y
        };
        state.velocity = Vec3::new(moved.x, vertical, moved.z);
    }
}
