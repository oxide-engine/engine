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

/// Dopo il passo: a terra o no, velocità effettiva, normale del suolo.
fn read_results(
    time: Res<Time>,
    mut characters: Query<(
        &CharacterController,
        &mut CharacterState,
        &rp::KinematicCharacterControllerOutput,
        &Transform,
        Option<&mut CharacterSync>,
    )>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for (controller, mut state, output, transform, sync) in &mut characters {
        if let Some(mut sync) = sync {
            sync.written = Some(transform.translation);
        }
        let walkable = controller.max_slope_degrees.clamp(0.0, 89.0).to_radians().cos();
        let moved = output.effective_translation / dt;
        // Going up because it asked to (a jump) the character is in the air,
        // whatever Rapier says: touching the side of a rock or a box while
        // rising reads as grounded there, and would end the jump in the first
        // frame. Walking up a slope asks for no vertical movement, so it is
        // not affected.
        let rising = output.desired_translation.y > 0.0 && output.effective_translation.y > 1e-4;
        state.grounded = output.grounded && !rising;
        state.ground_normal = output
            .collisions
            .iter()
            .filter_map(|c| c.hit.details.map(|d| d.normal1))
            .filter(|n| n.y >= walkable)
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or(Vec3::Y);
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
