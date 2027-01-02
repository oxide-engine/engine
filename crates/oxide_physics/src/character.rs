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

use crate::components::{Collider, CollisionLayers, Held, RigidBody};
use bevy::prelude::*;
use bevy::shape::Aabb3d;
use bevy_rapier3d::parry::bounding_volume::BoundingVolume;
use bevy_rapier3d::parry::query::{ContactManifold, DefaultQueryDispatcher, PersistentQueryDispatcher};
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier::dynamics::RigidBodyType;
use oxide_axes::{UP, ground, over_ground};
use oxide_net::Copied;

/// Controller parameters. Requires a kinematic body and a collider
/// (a capsule, if there is not one already).
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(
    RigidBody = RigidBody::Kinematic,
    Collider = Collider::Capsule { radius: 0.4, height: 1.8 },
    CharacterInput,
    CharacterState,
    StandingOn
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
    /// What the animation adds, until it says otherwise.
    pub root_motion: RootMotion,
}

/// The way that a clip goes by itself, given to the character that plays it.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct RootMotion {
    /// On the ground (m/s).
    pub velocity: Vec3,
    /// How much it counts instead of [`CharacterInput::velocity`], 0 to 1.
    pub weight: f32,
    /// How fast the clip turns the character (radians per second, around Z).
    pub turning: f32,
    /// How much of the turning is the clip's too, 0 to 1: what turns the character towards
    /// where it goes leaves it that much.
    pub turns: f32,
}

impl CharacterInput {
    /// The velocity on the ground that the next step gives to the character, root motion included.
    pub fn wanted(&self) -> Vec2 {
        ground(self.velocity) * (1.0 - self.root_motion.weight.clamp(0.0, 1.0)) + ground(self.root_motion.velocity)
    }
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

/// What the character stands on. A platform that moves takes the character
/// along, at any speed a person could stand on.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct StandingOn {
    /// The collider under the feet; `None` in the air.
    pub entity: Option<Entity>,
    /// Where that collider was at the last step.
    pub(crate) pose: GlobalTransform,
    /// How far it took the character at the last step.
    pub(crate) carried: Vec3,
    /// How far it took the character in this frame, as it is drawn.
    pub taken: Vec3,
    /// The part of its steps that is not drawn yet.
    pub(crate) not_drawn: Vec3,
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
        .add_systems(PreUpdate, (configure_controllers, follow_layers).chain())
        .add_systems(FixedUpdate, (apply_teleports, turn_with_clips, request_movement).chain().in_set(CharacterSystems))
        .init_resource::<StillFloors>()
        .add_systems(
            FixedUpdate,
            (
                hold_floors.before(rp::systems::update_character_controls),
                release_floors.after(rp::systems::update_character_controls).before(rp::RapierTransformPropagateSet),
            )
                .in_set(rp::PhysicsSet::SyncBackend),
        )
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

/// A character walks through what its [`CollisionLayers`] ignore. Rapier's controller
/// does not read the layers of the collider it moves: it has a filter of its own.
fn follow_layers(
    mut characters: Query<(&mut rp::KinematicCharacterController, Option<Ref<CollisionLayers>>)>,
    mut removed: RemovedComponents<CollisionLayers>,
) {
    let groups = |layers: Option<Ref<CollisionLayers>>| layers.map(|layers| layers.to_engine());
    for (mut engine, layers) in &mut characters {
        if engine.is_added() || layers.as_ref().is_some_and(|layers| layers.is_changed()) {
            engine.filter_groups = groups(layers);
        }
    }
    for entity in removed.read() {
        if let Ok((mut engine, layers)) = characters.get_mut(entity) {
            engine.filter_groups = groups(layers);
        }
    }
}

/// The position that physics wrote into the `Transform` at the last step.
/// If at the next step the `Transform` is elsewhere, the game moved it: it is a
/// teleport (new game, respawn, loading a save).
#[derive(Component, Default)]
pub(crate) struct CharacterSync {
    pub(crate) written: Option<Vec3>,
    /// Where the step before the last one left the character: the picture
    /// goes from here to `written` while the next step is due.
    pub(crate) previous: Option<Vec3>,
    /// The real position, while the `Transform` holds the one that is shown.
    held: Option<Vec3>,
    /// Where the character was last shown.
    shown: Option<Vec3>,
    /// The same for the way it faces: the last step, the one before, the real one. A game
    /// that turns the character between the steps is shown as it is.
    turned: Option<Quat>,
    turned_before: Option<Quat>,
    held_turn: Option<Quat>,
    shown_turn: Option<Quat>,
    /// Distance from the ground under the feet at the last step (m); 0 in the air.
    pub(crate) gap: f32,
    /// How far from where it is the character is drawn, for a moment after it was put right:
    /// it glides to its place instead of jumping there (m).
    pub(crate) astray: Vec3,
}

impl CharacterSync {
    /// The game put it here, at rest: nothing of before is drawn or taken for a teleport.
    pub(crate) fn placed(&mut self, at: &Transform) {
        *self = Self { written: Some(at.translation), turned: Some(at.rotation), ..default() };
    }
}

/// The picture is drawn more often than the fixed step runs, so a character
/// drawn where the last step left it moves in jumps. Between two steps it is
/// shown part of the way from the step before to the last one.
///
/// Only the `GlobalTransform` (what is drawn, and what children hang from)
/// gets the in-between place: the `Transform` holds it just while the
/// transforms are propagated and [`put_back_after_showing`] restores it, so the
/// game and the physics always read where the character really is. (An
/// interpolation that leaves the in-between position in the `Transform` makes
/// Rapier's controller lose part of every step.)
pub(crate) fn show_between_steps((fixed, frame): (Res<Time<Fixed>>, Res<Time>), mut characters: Query<(&mut Transform, &mut CharacterSync, Option<&mut StandingOn>), Without<Copied>>) {
    let part = fixed.overstep_fraction().clamp(0.0, 1.0);
    for (mut transform, mut sync, floor) in &mut characters {
        let real = transform.translation;
        let mut to_come = 1.0 - part;
        let wanted = match (sync.previous, sync.written) {
            // Somewhere else than the last step left it: the game moved it
            // (respawn, loading), and it is shown where it is.
            (Some(previous), Some(written)) if real.distance_squared(written) < 1e-8 => previous.lerp(written, part),
            _ => {
                sync.previous = None;
                to_come = 0.0;
                real
            }
        };
        if let Some(mut floor) = floor
            && (floor.not_drawn != Vec3::ZERO || floor.taken != Vec3::ZERO)
        {
            let left = floor.carried * to_come;
            (floor.taken, floor.not_drawn) = (floor.not_drawn - left, left);
        }
        if sync.astray != Vec3::ZERO {
            let left = sync.astray * (-frame.delta_secs() / PUT_RIGHT_SECONDS).exp();
            sync.astray = if left.length_squared() < 1e-6 { Vec3::ZERO } else { left };
        }
        let wanted = wanted + sync.astray;
        if wanted != real {
            transform.translation = wanted;
            sync.held = Some(real);
        } else if sync.shown != Some(wanted) {
            // Back on the real position: the drawn one must follow.
            transform.set_changed();
        }
        sync.shown = Some(wanted);

        let real = transform.rotation;
        let wanted = match (sync.turned_before, sync.turned) {
            (Some(before), Some(turned)) if real == turned && before != turned => before.slerp(turned, part),
            _ => real,
        };
        if wanted != real {
            transform.rotation = wanted;
            sync.held_turn = Some(real);
        } else if sync.shown_turn != Some(wanted) {
            transform.set_changed();
        }
        sync.shown_turn = Some(wanted);
    }
}

/// How long most of the way takes to a place that was put right (s).
const PUT_RIGHT_SECONDS: f32 = 0.08;

pub(crate) fn put_back_after_showing(mut characters: Query<(&mut Transform, &mut CharacterSync)>) {
    for (mut transform, mut sync) in &mut characters {
        if let Some(real) = sync.held.take() {
            transform.bypass_change_detection().translation = real;
        }
        if let Some(real) = sync.held_turn.take() {
            transform.bypass_change_detection().rotation = real;
        }
    }
}

/// Below this distance the difference is noise (visual interpolation), not
/// a teleport.
pub(crate) const TELEPORT_DISTANCE: f32 = 0.25;

/// Rapier's controller starts from the position of its collider, which the
/// engine updates from the `Transform` only after moving it: without this
/// system a teleport would be undone at the next step.
pub(crate) fn apply_teleports(
    mut context: rp::WriteRapierContext,
    mut characters: Query<
        (&Transform, &mut GlobalTransform, &CharacterSync, &rp::RapierRigidBodyHandle, Option<&rp::RapierColliderHandle>),
        (With<CharacterController>, Without<ChildOf>, Without<Copied>),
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

/// What the controller of Rapier is asked for in a step.
pub(crate) struct Asked {
    pub translation: Vec3,
    pub snap: Option<rp::CharacterLength>,
}

/// Wanted velocity, jump and gravity → the movement of a step. `gap`: how far the ground was
/// at the end of the last one; `carried`: how far the floor takes the character.
pub(crate) fn ask(controller: &CharacterController, input: &CharacterInput, state: &mut CharacterState, gap: f32, carried: Vec3, dt: f32) -> Asked {
    let mut vertical = state.velocity.z;
    if state.grounded && input.jump_speed > 0.0 {
        vertical = input.jump_speed;
        state.grounded = false;
    } else if state.grounded {
        vertical = 0.0;
    }
    // Snapping to the ground keeps a walking character on slopes and steps
    // going down. In the air it would pull a falling (or jumping)
    // character onto whatever it brushes past. Standing still there is
    // nothing to follow, and Rapier's snap does harm: asked to move by
    // zero, every third step it sinks the capsule 12 cm into the floor
    // and the next one pushes it back out (seen from the height a level
    // starts at, for as long as the character does not walk).
    // It still has to come down the last centimetres after a landing,
    // which counts as "on the ground" a little above it.
    let wanted = input.wanted();
    let walking = wanted != Vec2::ZERO;
    let snap = (state.grounded && (walking || gap > RESTING_GAP) && controller.snap_distance > 0.0)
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
    Asked { translation: over_ground(wanted, vertical) * dt + carried, snap }
}

/// How far a character goes in a step, and what it is standing on then, become its state.
/// `asked` and `went` are movements of the step.
pub(crate) fn settle(state: &mut CharacterState, asked: Vec3, went: Vec3, carried: Vec3, floor: Option<&Floor>, dt: f32) {
    // The speed of the character is its own, not that of what carries it.
    let moved = (went - carried) / dt;
    state.grounded = floor.is_some();
    state.ground_normal = floor.map_or(UP, |floor| floor.normal);
    // Floors and ceilings stop the vertical speed.
    let vertical = if state.grounded {
        0.0
    } else if went.z.abs() < asked.z.abs() - 1e-4 {
        moved.z
    } else {
        state.velocity.z
    };
    state.velocity = over_ground(ground(moved), vertical);
}

/// The slope that a controller walks on, as the least upward part of a normal.
pub(crate) fn walkable_slope(controller: &CharacterController) -> f32 {
    controller.max_slope_degrees.clamp(0.0, 89.0).to_radians().cos()
}

/// The clips that turn a character do it at its steps, as they move it.
fn turn_with_clips(time: Res<Time>, mut characters: Query<(&CharacterInput, &mut Transform), (With<CharacterController>, Without<Copied>, Without<Held>)>) {
    for (input, mut transform) in &mut characters {
        let turn = input.root_motion.turning * time.delta_secs();
        if turn != 0.0 {
            transform.rotate_z(turn);
        }
    }
}

/// Desired velocity plus gravity → movement asked of Rapier's controller.
fn request_movement(
    time: Res<Time>,
    // The platforms moved in this very step: their `GlobalTransform` is not there yet.
    places: TransformHelper,
    mut characters: Query<
        (
            Entity,
            &CharacterController,
            &mut CharacterInput,
            &mut CharacterState,
            &mut StandingOn,
            &mut rp::KinematicCharacterController,
            Option<&CharacterSync>,
        ),
        (Without<Copied>, Without<Held>),
    >,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for (entity, controller, mut input, mut state, mut standing, mut engine, sync) in &mut characters {
        standing.carried = Vec3::ZERO;
        if let Some(now) = standing.entity.and_then(|floor| places.compute_global_transform(floor).ok())
            && now != standing.pose
            && let Ok(feet) = places.compute_global_transform(entity)
        {
            let moved = now.affine().transform_point3(standing.pose.affine().inverse().transform_point3(feet.translation())) - feet.translation();
            // Farther than this in one step it was put somewhere else.
            if moved.is_finite() && moved.length() < CARRY_DISTANCE {
                standing.carried = moved;
            }
        }

        let asked = ask(controller, &input, &mut state, sync.map_or(0.0, |sync| sync.gap), standing.carried, dt);
        input.jump_speed = 0.0;
        engine.snap_to_ground = asked.snap;
        engine.translation = Some(asked.translation);
    }
}

/// The kinematic bodies that are fixed ones while the controllers move.
#[derive(Resource, Default)]
struct StillFloors(Vec<bevy_rapier3d::rapier::dynamics::RigidBodyHandle>);

/// Rapier's controller adds the speed of a kinematic floor by itself, but only in the
/// steps in which it happens to meet the floor, and then stops there: a character that
/// walks on a platform goes in jerks. The way of the platform is already in what is asked
/// of the controller, so for it the floor is one that stands still.
fn hold_floors(
    mut context: rp::WriteRapierContext,
    characters: Query<&StandingOn, With<CharacterController>>,
    colliders: Query<&rp::RapierColliderHandle>,
    mut still: ResMut<StillFloors>,
) {
    let Ok(mut context) = context.single_mut() else { return };
    for floor in characters.iter().filter_map(|on| colliders.get(on.entity?).ok()) {
        let Some(handle) = context.colliders.colliders.get(floor.0).and_then(|collider| collider.parent()) else { continue };
        // Reading first: a body that is borrowed to be changed counts as changed.
        if context.rigidbody_set.bodies.get(handle).is_some_and(|body| body.body_type() == RigidBodyType::KinematicPositionBased)
            && let Some(body) = context.rigidbody_set.bodies.get_mut(handle)
        {
            body.set_body_type(RigidBodyType::Fixed, false);
            still.0.push(handle);
        }
    }
}

fn release_floors(mut context: rp::WriteRapierContext, mut still: ResMut<StillFloors>) {
    if still.0.is_empty() {
        return;
    }
    let Ok(mut context) = context.single_mut() else { return };
    for handle in still.0.drain(..) {
        if let Some(body) = context.rigidbody_set.bodies.get_mut(handle) {
            body.set_body_type(RigidBodyType::KinematicPositionBased, true);
        }
    }
}

/// The most a floor takes a character along in a step (m): 60 m/s at 60 steps
/// per second.
const CARRY_DISTANCE: f32 = 1.0;

/// How close (m) a walkable surface must be to count as ground: Rapier's own
/// prediction for an absolute `offset` of 0.01 (`offset + 0.05`).
pub(crate) const GROUND_PREDICTION: f32 = 0.06;

/// A character at rest stands this far from the ground at most (m): the
/// controller's `offset` of 0.01 and some slack.
const RESTING_GAP: f32 = 0.015;

pub(crate) struct Floor {
    /// The one with the collider.
    pub entity: Entity,
    pub normal: Vec3,
    pub gap: f32,
}

/// The most upright walkable surface the character's collider touches (or
/// nearly touches), if any.
///
/// Rapier's `grounded` counts any contact whose normal points even slightly
/// upwards (up to 89.94° from vertical): the side of a sphere or of a capsule
/// next to the character, or a steep slope. Coming down from a jump next to
/// a rock, the character stopped on the rock's steep flank, in mid-air and
/// "grounded", for good; rising next to it, the jump ended after one step.
pub(crate) fn walkable_ground(
    context: &rp::RapierContext,
    character: Entity,
    collider: &bevy_rapier3d::rapier::geometry::Collider,
    pose: bevy_rapier3d::rapier::math::Pose,
    engine: &rp::KinematicCharacterController,
    walkable: f32,
    reach: f32,
) -> Option<Floor> {
    let aabb = collider.shape().compute_aabb(&pose).loosened(reach);
    let filter = rp::QueryFilter {
        flags: engine.filter_flags,
        groups: engine.filter_groups,
        exclude_collider: Some(character),
        // What hangs from the character (a hat, a sword) is part of it.
        exclude_rigid_body: Some(character),
        ..default()
    };
    let mut manifolds: Vec<ContactManifold<(), ()>> = Vec::new();
    let mut best: Option<Floor> = None;
    context.intersect_aabb_conservative(Aabb3d::new((aabb.mins + aabb.maxs) * 0.5, aabb.half_extents()), filter, |entity, other| {
        manifolds.clear();
        let pose12 = pose.inv_mul(other.position());
        let _ = DefaultQueryDispatcher.contact_manifolds(&pose12, collider.shape(), other.shape(), reach, &mut manifolds, &mut None);
        for manifold in &manifolds {
            let normal = -(pose.rotation * manifold.local_n1);
            let nearest = manifold.points.iter().map(|p| p.dist).fold(f32::INFINITY, f32::min);
            if nearest <= reach && normal.z >= walkable && best.as_ref().is_none_or(|best| normal.z > best.normal.z) {
                best = Some(Floor { entity, normal, gap: nearest });
            }
        }
        true
    });
    best
}

/// After the step: on the ground or not, actual velocity, ground normal.
pub(crate) fn read_results(
    time: Res<Time>,
    context: rp::ReadRapierContext,
    places: TransformHelper,
    mut characters: Query<
        (
            Entity,
            &CharacterController,
            &mut CharacterState,
            &mut StandingOn,
            &rp::KinematicCharacterController,
            &rp::KinematicCharacterControllerOutput,
            &Transform,
            Option<&rp::RapierColliderHandle>,
            Option<&mut CharacterSync>,
        ),
        (Without<Copied>, Without<Held>),
    >,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    let Ok(context) = context.single() else {
        return;
    };
    for (entity, controller, mut state, mut standing, engine, output, transform, handle, sync) in &mut characters {
        let mut sync = sync;
        if let Some(sync) = sync.as_mut() {
            // After a teleport the picture does not sweep across the level. How far it
            // went in the step says nothing: a jump pad throws it many metres a second.
            let started = transform.translation - output.effective_translation;
            let teleported = sync.written.is_none_or(|w| w.distance(started) > TELEPORT_DISTANCE);
            sync.previous = if teleported { None } else { sync.written };
            sync.written = Some(transform.translation);
            sync.turned_before = if teleported { None } else { sync.turned };
            sync.turned = Some(transform.rotation);
        }
        // A character on its way up (a jump) is not on the ground, even if
        // the floor is still within reach.
        let rising = state.velocity.z > 0.0;
        let floor = handle
            .and_then(|h| context.colliders.colliders.get(h.0))
            .filter(|_| !rising)
            // A platform on its way down is already lower: the character gets there at the next step.
            .and_then(|collider| walkable_ground(&context, entity, collider, *collider.position(), engine, walkable_slope(controller), GROUND_PREDICTION + (-standing.carried.z).max(0.0)));
        let carried = standing.carried;
        standing.not_drawn += carried;
        settle(&mut state, output.desired_translation, output.effective_translation, standing.carried, floor.as_ref(), dt);
        if let Some(sync) = sync.as_mut() {
            sync.gap = floor.as_ref().map_or(0.0, |floor| floor.gap);
        }
        standing.entity = floor.map(|floor| floor.entity);
        standing.pose = standing.entity.and_then(|floor| places.compute_global_transform(floor).ok()).unwrap_or_default();
    }
}
