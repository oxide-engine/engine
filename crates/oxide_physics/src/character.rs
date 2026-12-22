//! Kinematic character controller: move-and-slide with slopes, steps,
//! ground snapping, "grounded" state and pushing of dynamic bodies.
//!
//! The game writes the desired velocity in [`CharacterInput`] (in `Update`, or in
//! `FixedUpdate` before [`CharacterSystems`]) and reads [`CharacterState`].
//! The shape is the entity's [`Collider`], a capsule by default. Underneath is
//! Rapier's character controller; gravity and jumping are handled by this module.
//!
//! ```ignore
//! commands.spawn((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 1.0)));
//! ```

use crate::components::{Collider, RigidBody};
use bevy::prelude::*;
use bevy::shape::Aabb3d;
use bevy_rapier3d::parry::bounding_volume::BoundingVolume;
use bevy_rapier3d::parry::query::{ContactManifold, DefaultQueryDispatcher, PersistentQueryDispatcher};
use bevy_rapier3d::prelude as rp;
use oxide_axes::{UP, ground, over_ground};

/// Controller parameters. Requires a kinematic body and a collider
/// (a capsule, if there is not one already).
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(
    RigidBody = RigidBody::Kinematic,
    Collider = Collider::Capsule { radius: 0.4, height: 1.8 },
    CharacterInput,
    CharacterState
)]
pub struct CharacterController {
    /// Maximum slope that can be walked, in degrees. Beyond it, the character slides down and
    /// does not climb.
    pub max_slope_degrees: f32,
    /// Maximum height of a step that is climbed without jumping (0 = none).
    pub step_height: f32,
    /// Acceleration of gravity, downwards along Z (m/s²).
    pub gravity: f32,
    /// Distance within which the character stays glued to the ground when
    /// going down slopes and steps (0 = never).
    pub snap_distance: f32,
    /// "Strength" of the push on dynamic bodies, expressed as a mass in kg.
    /// 0 = does not push.
    pub push_mass: f32,
}

impl Default for CharacterController {
    fn default() -> Self {
        Self { max_slope_degrees: 45.0, step_height: 0.3, gravity: 20.0, snap_distance: 0.2, push_mass: 80.0 }
    }
}

/// What the character wants to do.
#[derive(Component, Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct CharacterInput {
    /// Wanted velocity on the ground (X and Y of the world, m/s); Z is ignored.
    pub velocity: Vec3,
    /// If greater than zero and the character is on the ground, it jumps with
    /// this speed along Z. The next step consumes it.
    pub jump_speed: f32,
}

/// The state computed by the controller after every step.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct CharacterState {
    pub grounded: bool,
    /// Normal of the ground under the feet (Z in the air or when unknown).
    pub ground_normal: Vec3,
    /// Actual velocity of the last step.
    pub velocity: Vec3,
}

impl Default for CharacterState {
    fn default() -> Self {
        Self { grounded: false, ground_normal: UP, velocity: Vec3::ZERO }
    }
}

/// The controller systems in `FixedUpdate`, before the physics step.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterSystems;

/// In `PostUpdate`, before transforms propagate: characters get the position
/// between two physics steps. Whatever follows a character on screen (a
/// camera) goes after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterPresentationSystems;

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<CharacterController>()
        .register_type::<CharacterInput>()
        .register_type::<CharacterState>()
        .configure_sets(FixedUpdate, CharacterSystems.before(rp::PhysicsSet::SyncBackend).run_if(crate::everything_arrived))
        .add_systems(PreUpdate, configure_controllers)
        .add_systems(FixedUpdate, (apply_teleports, request_movement).chain().in_set(CharacterSystems))
        .add_systems(FixedUpdate, read_results.after(rp::PhysicsSet::Writeback))
        .add_systems(
            PostUpdate,
            (show_between_steps.in_set(CharacterPresentationSystems).before(TransformSystems::Propagate), put_back_after_showing.after(TransformSystems::Propagate)),
        );
}

/// Translates our parameters into those of Rapier's controller.
fn configure_controllers(
    mut commands: Commands,
    controllers: Query<(Entity, &CharacterController, Option<&rp::KinematicCharacterController>), Changed<CharacterController>>,
) {
    for (entity, controller, existing) in &controllers {
        let slope = controller.max_slope_degrees.clamp(0.0, 89.0).to_radians();
        let mut engine = existing.cloned().unwrap_or_default();
        engine.up = UP;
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
        // Do not walk over sensors.
        engine.filter_flags = rp::QueryFilterFlags::EXCLUDE_SENSORS;
        commands.entity(entity).insert(engine);
        if existing.is_none() {
            commands.entity(entity).insert(CharacterSync::default());
        }
    }
}

/// The position that physics wrote into the `Transform` at the last step.
/// If at the next step the `Transform` is elsewhere, the game moved it: it is a
/// teleport (new game, respawn, loading a save).
#[derive(Component, Default)]
pub(crate) struct CharacterSync {
    written: Option<Vec3>,
    /// Where the step before the last one left the character: the picture
    /// goes from here to `written` while the next step is due.
    previous: Option<Vec3>,
    /// The real position, while the `Transform` holds the one that is shown.
    held: Option<Vec3>,
    /// Where the character was last shown.
    shown: Option<Vec3>,
    /// Distance from the ground under the feet at the last step (m); 0 in the air.
    gap: f32,
}

/// The picture is drawn more often than the fixed step runs, so a character
/// drawn where the last step left it moves in jumps. Between two steps it is
/// shown part of the way from the step before to the last one.
///
/// Only the `GlobalTransform` (what is drawn, and what children hang from)
/// gets the in-between position: the `Transform` holds it just while the
/// transforms are propagated and [`put_back_after_showing`] restores it, so the
/// game and the physics always read where the character really is. (An
/// interpolation that leaves the in-between position in the `Transform` makes
/// Rapier's controller lose part of every step.)
pub(crate) fn show_between_steps(fixed: Res<Time<Fixed>>, mut characters: Query<(&mut Transform, &mut CharacterSync)>) {
    let part = fixed.overstep_fraction().clamp(0.0, 1.0);
    for (mut transform, mut sync) in &mut characters {
        let real = transform.translation;
        let wanted = match (sync.previous, sync.written) {
            // Somewhere else than the last step left it: the game moved it
            // (respawn, loading), and it is shown where it is.
            (Some(previous), Some(written)) if real.distance_squared(written) < 1e-8 => previous.lerp(written, part),
            _ => {
                sync.previous = None;
                real
            }
        };
        if wanted != real {
            transform.translation = wanted;
            sync.held = Some(real);
        } else if sync.shown != Some(wanted) {
            // Back on the real position: the drawn one must follow.
            transform.set_changed();
        }
        sync.shown = Some(wanted);
    }
}

pub(crate) fn put_back_after_showing(mut characters: Query<(&mut Transform, &mut CharacterSync)>) {
    for (mut transform, mut sync) in &mut characters {
        if let Some(real) = sync.held.take() {
            transform.bypass_change_detection().translation = real;
        }
    }
}

/// Below this distance the difference is noise (visual interpolation), not
/// a teleport.
pub(crate) const TELEPORT_DISTANCE: f32 = 0.25;

/// Rapier's controller starts from the position of its collider, which the
/// engine updates from the `Transform` only after moving it: without this
/// system a teleport would be undone at the next step.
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
        // The `GlobalTransform` is still the interpolated one of the last frame:
        // Rapier would take it for a move by the game and would bring the body
        // back (the character would go slower). It is aligned to the
        // `Transform`, which at the start of the step is the true position.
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

/// Desired velocity plus gravity → movement asked of Rapier's controller.
fn request_movement(
    time: Res<Time>,
    mut characters: Query<(
        &CharacterController,
        &mut CharacterInput,
        &mut CharacterState,
        &mut rp::KinematicCharacterController,
        Option<&CharacterSync>,
    )>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for (controller, mut input, mut state, mut engine, sync) in &mut characters {
        let mut vertical = state.velocity.z;
        if state.grounded && input.jump_speed > 0.0 {
            vertical = input.jump_speed;
            state.grounded = false;
        } else if state.grounded {
            vertical = 0.0;
        }
        input.jump_speed = 0.0;
        // Snapping to the ground keeps a walking character on slopes and steps
        // going down. In the air it would pull a falling (or jumping)
        // character onto whatever it brushes past. Standing still there is
        // nothing to follow, and Rapier's snap does harm: asked to move by
        // zero, every third step it sinks the capsule 12 cm into the floor
        // and the next one pushes it back out (seen from the height a level
        // starts at, for as long as the character does not walk).
        // It still has to come down the last centimetres after a landing,
        // which counts as "on the ground" a little above it.
        let walking = ground(input.velocity) != Vec2::ZERO;
        let above = sync.is_some_and(|sync| sync.gap > RESTING_GAP);
        engine.snap_to_ground = (state.grounded && (walking || above) && controller.snap_distance > 0.0)
            .then_some(rp::CharacterLength::Absolute(controller.snap_distance));
        // Gravity acts only in the air. On the ground we do not ask to go down:
        // Rapier's controller, with a downward movement within its
        // margin (`offset`), sometimes accepts it and the character sinks
        // by a few millimetres per step. Going downhill `snap_to_ground`
        // keeps it down; if the ground disappears, the next step is in the air.
        if !state.grounded {
            vertical -= controller.gravity * dt;
        }
        state.velocity.z = vertical;
        engine.translation = Some(over_ground(ground(input.velocity), vertical) * dt);
    }
}

/// How close (m) a walkable surface must be to count as ground: Rapier's own
/// prediction for an absolute `offset` of 0.01 (`offset + 0.05`).
const GROUND_PREDICTION: f32 = 0.06;

/// A character at rest stands this far from the ground at most (m): the
/// controller's `offset` of 0.01 and some slack.
const RESTING_GAP: f32 = 0.015;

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
) -> Option<(Vec3, f32)> {
    let pose = *collider.position();
    let aabb = collider.compute_aabb().loosened(GROUND_PREDICTION);
    let filter = rp::QueryFilter {
        flags: engine.filter_flags,
        groups: engine.filter_groups,
        exclude_collider: Some(character),
        ..default()
    };
    let mut manifolds: Vec<ContactManifold<(), ()>> = Vec::new();
    let mut best: Option<(Vec3, f32)> = None;
    context.intersect_aabb_conservative(Aabb3d::new((aabb.mins + aabb.maxs) * 0.5, aabb.half_extents()), filter, |_, other| {
        manifolds.clear();
        let pose12 = pose.inv_mul(other.position());
        let _ = DefaultQueryDispatcher.contact_manifolds(&pose12, collider.shape(), other.shape(), GROUND_PREDICTION, &mut manifolds, &mut None);
        for manifold in &manifolds {
            let normal = -(pose.rotation * manifold.local_n1);
            let nearest = manifold.points.iter().map(|p| p.dist).fold(f32::INFINITY, f32::min);
            if nearest <= GROUND_PREDICTION && normal.z >= walkable && best.is_none_or(|(b, _)| normal.z > b.z) {
                best = Some((normal, nearest));
            }
        }
        true
    });
    best
}

/// After the step: on the ground or not, actual velocity, ground normal.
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
        let mut sync = sync;
        if let Some(sync) = sync.as_mut() {
            // After a teleport the picture does not sweep across the level.
            let teleported = sync.written.is_none_or(|w| w.distance(transform.translation) > TELEPORT_DISTANCE);
            sync.previous = if teleported { None } else { sync.written };
            sync.written = Some(transform.translation);
        }
        let walkable = controller.max_slope_degrees.clamp(0.0, 89.0).to_radians().cos();
        let moved = output.effective_translation / dt;
        // A character on its way up (a jump) is not on the ground, even if
        // the floor is still within reach.
        let rising = state.velocity.z > 0.0;
        let floor = handle
            .and_then(|h| context.colliders.colliders.get(h.0))
            .filter(|_| !rising)
            .and_then(|collider| walkable_ground(&context, entity, collider, engine, walkable));
        state.grounded = floor.is_some();
        state.ground_normal = floor.map_or(UP, |(normal, _)| normal);
        if let Some(sync) = sync.as_mut() {
            sync.gap = floor.map_or(0.0, |(_, gap)| gap);
        }
        // Floors and ceilings stop the vertical speed.
        let vertical = if state.grounded {
            0.0
        } else if output.effective_translation.z.abs() < output.desired_translation.z.abs() - 1e-4 {
            moved.z
        } else {
            state.velocity.z
        };
        state.velocity = over_ground(ground(moved), vertical);
    }
}
