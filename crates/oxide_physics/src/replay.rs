//! Taking the last steps of a character again (`docs/multiplayer.md`, *What a client does*).
//!
//! On a machine that joined somebody else's match the player's own character moves at once,
//! before the server says where it is. A [`CharacterHistory`] keeps its last steps; when the
//! server's word about one of them arrives ([`CharacterHistory::hear`]) and it is not what
//! happened here, the character goes back to it and takes the steps after it again, in the
//! same frame. The picture glides to the new place.
//!
//! The steps are the ones of [`crate::character`]: the same functions, asking the same
//! questions of the world. What the character stands on and has moved since is taken as
//! standing still, with the character in the same place *on it*.

use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier;
use bevy_rapier3d::rapier::dynamics::RigidBodyType;
use bevy_rapier3d::rapier::math::Pose;
use std::collections::VecDeque;

use oxide_net::{Copied, Step, StepSystems};

use crate::character::{
    CharacterController, CharacterInput, CharacterState, CharacterSync, CharacterSystems, GROUND_PREDICTION, StandingOn, ask, settle, walkable_ground, walkable_slope,
};

/// A character at the end of a step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CharacterNow {
    pub translation: Vec3,
    pub rotation: Quat,
    pub velocity: Vec3,
    pub grounded: bool,
}

#[derive(Clone, Debug)]
struct Taken {
    step: u32,
    input: CharacterInput,
    /// Before the step: what the game wrote since the one before (a jump pad) is in it.
    from: CharacterState,
    to: CharacterNow,
    standing: StandingOn,
    gap: f32,
}

/// The last steps of a character that is moved here before the server's word arrives.
#[derive(Component, Clone, Debug, Default)]
pub struct CharacterHistory {
    steps: VecDeque<Taken>,
    /// The newest word of the server, until it is compared.
    heard: Option<(u32, CharacterNow)>,
    /// The step in progress.
    now: Option<(CharacterInput, CharacterState)>,
    /// How far the last word was from what happened here (m).
    pub off: f32,
    /// How many times the character was put right.
    pub corrections: u32,
}

/// Two seconds: whoever is farther behind than that is put where the server says.
const MOST_STEPS: usize = 128;

/// Nearer than this (m) nobody is wrong: it is rounding.
const NEAR: f32 = 0.01;
/// Speeds closer than this (m/s) are the same.
const SAME_SPEED: f32 = 0.05;
/// Turns smaller than this (radians) are left to the input.
const SAME_TURN: f32 = 0.1;
/// From this far (m) the picture does not glide to the right place: it is somewhere else.
const FAR: f32 = 3.0;

impl CharacterHistory {
    /// The server's word about a step.
    pub fn hear(&mut self, step: u32, now: CharacterNow) {
        let sound = now.translation.is_finite() && now.velocity.is_finite() && now.rotation.is_finite() && now.rotation.length_squared() > 0.5;
        if !sound {
            return;
        }
        if self.heard.is_none_or(|(before, _)| step.wrapping_sub(before) as i32 > 0) {
            self.heard = Some((step, now));
        }
    }

    /// Nothing that was predicted counts any more: the clock leapt.
    pub fn forget(&mut self) {
        self.steps.clear();
        self.now = None;
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<Step>()
        .add_systems(FixedUpdate, before_the_step.in_set(CharacterSystems).before(crate::character::apply_teleports))
        .add_systems(FixedUpdate, after_the_step.after(crate::character::read_results))
        // Before the input of the new step is read: it starts from the right place.
        .add_systems(FixedFirst, put_right.after(StepSystems).run_if(crate::everything_arrived));
}

fn before_the_step(mut characters: Query<(&mut CharacterHistory, &CharacterInput, &CharacterState)>) {
    for (mut history, input, state) in &mut characters {
        history.now = Some((*input, *state));
    }
}

fn after_the_step(step: Res<Step>, mut characters: Query<(&mut CharacterHistory, &Transform, &CharacterState, &StandingOn, Option<&CharacterSync>)>) {
    for (mut history, transform, state, standing, sync) in &mut characters {
        let Some((input, from)) = history.now.take() else { continue };
        let to = CharacterNow { translation: transform.translation, rotation: transform.rotation, velocity: state.velocity, grounded: state.grounded };
        history.steps.push_back(Taken { step: step.0, input, from, to, standing: *standing, gap: sync.map_or(0.0, |sync| sync.gap) });
        while history.steps.len() > MOST_STEPS {
            history.steps.pop_front();
        }
    }
}

type Predicting<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut CharacterHistory,
        &'static CharacterController,
        &'static rp::KinematicCharacterController,
        &'static rp::RapierColliderHandle,
        &'static rp::RapierRigidBodyHandle,
        &'static mut Transform,
        &'static mut CharacterState,
        &'static mut StandingOn,
        &'static mut CharacterSync,
    ),
    (Without<ChildOf>, Without<Copied>),
>;

/// Compares the server's word with what happened here, and takes again the steps after it.
fn put_right(
    fixed: Res<Time<Fixed>>,
    mut contexts: rp::WriteRapierContext,
    places: Query<&GlobalTransform>,
    handles: Query<&rp::RapierColliderHandle>,
    mut characters: Predicting,
) {
    let dt = fixed.timestep().as_secs_f32();
    for (entity, mut history, controller, engine, collider, body, mut transform, mut state, mut standing, mut sync) in &mut characters {
        let Some((step, word)) = history.heard.take() else { continue };
        while history.steps.front().is_some_and(|taken| step.wrapping_sub(taken.step) as i32 > 0) {
            history.steps.pop_front();
        }
        let Some(taken) = history.steps.front().filter(|taken| taken.step == step).cloned() else {
            // Of a step that was not predicted (just born, a clock that leapt), or too old.
            if history.steps.is_empty() {
                put(&mut contexts, &mut transform, &mut state, &mut sync, body, collider, &word, false);
            }
            continue;
        };
        history.off = taken.to.translation.distance(word.translation);
        let agree = history.off < NEAR && taken.to.velocity.distance(word.velocity) < SAME_SPEED && taken.to.grounded == word.grounded;
        // It turns by itself, from the input: only a turn that the server gave it is news.
        let turned = taken.to.rotation.angle_between(word.rotation);
        if agree && turned < SAME_TURN {
            continue;
        }

        let (first_standing, first_gap) = (taken.standing, taken.gap);
        let shown = transform.translation;
        let mut now = CharacterState { grounded: word.grounded, velocity: word.velocity, ground_normal: state.ground_normal };
        let mut at = word.translation;
        // On what it stood on then, in the place where that is now.
        let floor_now = |standing: &StandingOn| standing.entity.and_then(|floor| places.get(floor).ok()).copied();
        if let Some(floor) = floor_now(&first_standing).filter(|_| word.grounded) {
            at = floor.affine().transform_point3(first_standing.pose.affine().inverse().transform_point3(at));
        }
        let mut gap = first_gap;
        let mut on = first_standing;
        // Normalised: it is multiplied into the rotation at every correction, and the error of
        // one that is not quite a rotation grows without end.
        let turn = if turned < SAME_TURN { Quat::IDENTITY } else { (word.rotation * taken.to.rotation.inverse()).normalize() };
        let Ok(mut context) = contexts.single_mut() else { return };
        let mut before = history.steps[0].to;
        for index in 1..history.steps.len() {
            let taken = &history.steps[index];
            // What the game wrote between two steps, it writes again.
            if taken.from.velocity != before.velocity || taken.from.grounded != before.grounded {
                now.velocity += taken.from.velocity - before.velocity;
                now.grounded = taken.from.grounded;
            }
            before = taken.to;
            let input = taken.input;
            // It has to go with the new end of the step before, or the difference between the
            // two would be taken for something the game wrote, again at every correction.
            history.steps[index].from = now;
            let floor = on.entity.and_then(|floor| handles.get(floor).ok()).copied();
            let (went, asked, ground) = again(&mut context, entity, controller, engine, collider, floor, at, &input, &mut now, gap, dt);
            at += went;
            settle(&mut now, asked, went, Vec3::ZERO, ground.as_ref(), dt);
            gap = ground.as_ref().map_or(0.0, |ground| ground.gap);
            on = StandingOn { entity: ground.map(|ground| ground.entity), ..default() };
            on.pose = floor_now(&on).unwrap_or_default();
            let taken = &mut history.steps[index];
            taken.to = CharacterNow { translation: at, rotation: (turn * taken.to.rotation).normalize(), velocity: now.velocity, grounded: now.grounded };
            (taken.standing, taken.gap) = (on, gap);
        }
        drop(context);
        history.steps[0].to = CharacterNow { rotation: word.rotation.normalize(), ..word };
        history.corrections += 1;
        *standing = on;
        sync.gap = gap;
        let last = CharacterNow { translation: at, rotation: (turn * transform.rotation).normalize(), velocity: now.velocity, grounded: now.grounded };
        let astray = shown - at;
        put(&mut contexts, &mut transform, &mut state, &mut sync, body, collider, &last, true);
        // Drawn where it was, and from there to its place.
        sync.astray = if astray.length() < FAR { sync.astray + astray } else { Vec3::ZERO };
    }
}

/// A step like the ones of `crate::character`, for one character and without pushing anybody.
#[allow(clippy::too_many_arguments)]
fn again(
    context: &mut rp::RapierContextMut,
    entity: Entity,
    controller: &CharacterController,
    engine: &rp::KinematicCharacterController,
    collider: &rp::RapierColliderHandle,
    floor: Option<rp::RapierColliderHandle>,
    at: Vec3,
    input: &CharacterInput,
    now: &mut CharacterState,
    gap: f32,
    dt: f32,
) -> (Vec3, Vec3, Option<crate::character::Floor>) {
    let asked = ask(controller, input, now, gap, Vec3::ZERO, dt);
    // See `hold_floors`: what it stands on counts as still.
    let held = floor
        .and_then(|floor| context.colliders.colliders.get(floor.0))
        .and_then(|collider| collider.parent())
        .filter(|body| context.rigidbody_set.bodies.get(*body).is_some_and(|body| body.body_type() == RigidBodyType::KinematicPositionBased));
    if let Some(body) = held.and_then(|body| context.rigidbody_set.bodies.get_mut(body)) {
        body.set_body_type(RigidBodyType::Fixed, false);
    }
    let mut went = asked.translation;
    let mut ground = None;
    if let Some(shape) = context.colliders.colliders.get(collider.0) {
        let own = shape.position_wrt_parent().copied().unwrap_or(Pose::IDENTITY);
        let pose = Pose::from_parts(at, shape.position().rotation * own.rotation.inverse()) * own;
        let mut filter = rapier::pipeline::QueryFilter { flags: engine.filter_flags, groups: engine.filter_groups.map(Into::into), ..Default::default() };
        filter = match shape.parent() {
            Some(body) => filter.exclude_rigid_body(body),
            None => filter.exclude_collider(collider.0),
        };
        let raw = rapier::control::KinematicCharacterController {
            up: engine.up,
            offset: engine.offset,
            slide: engine.slide,
            autostep: engine.autostep.map(|step| rapier::control::CharacterAutostep {
                max_height: step.max_height,
                min_width: step.min_width,
                include_dynamic_bodies: step.include_dynamic_bodies,
            }),
            max_slope_climb_angle: engine.max_slope_climb_angle,
            min_slope_slide_angle: engine.min_slope_slide_angle,
            snap_to_ground: asked.snap,
            normal_nudge_factor: engine.normal_nudge_factor,
        };
        let pipeline = context.simulation.broad_phase.as_query_pipeline(
            context.simulation.narrow_phase.query_dispatcher(),
            &context.rigidbody_set.bodies,
            &context.colliders.colliders,
            filter,
        );
        went = raw.move_shape(dt, &pipeline, shape.shape(), &pose, asked.translation, |_| {}).translation;
        if now.velocity.z <= 0.0 {
            let pose = Pose::from_parts(pose.translation + went, pose.rotation);
            let read = rp::RapierContext {
                simulation: &context.simulation,
                colliders: &context.colliders,
                joints: &context.joints,
                rigidbody_set: &context.rigidbody_set,
            };
            ground = walkable_ground(&read, entity, shape, pose, engine, walkable_slope(controller), GROUND_PREDICTION);
        }
    }
    if let Some(body) = held.and_then(|body| context.rigidbody_set.bodies.get_mut(body)) {
        body.set_body_type(RigidBodyType::KinematicPositionBased, true);
    }
    (went, asked.translation, ground)
}

/// Puts a character somewhere, inside Rapier too. `near`: the picture goes on from where it is.
#[allow(clippy::too_many_arguments)]
fn put(
    contexts: &mut rp::WriteRapierContext,
    transform: &mut Transform,
    state: &mut CharacterState,
    sync: &mut CharacterSync,
    body: &rp::RapierRigidBodyHandle,
    collider: &rp::RapierColliderHandle,
    at: &CharacterNow,
    near: bool,
) {
    transform.translation = at.translation;
    transform.rotation = at.rotation;
    state.velocity = at.velocity;
    state.grounded = at.grounded;
    // The picture between the last two steps moves along with the last one.
    let moved = sync.written.map(|written| at.translation - written);
    sync.previous = if near { sync.previous.zip(moved).map(|(previous, moved)| previous + moved) } else { None };
    sync.written = Some(at.translation);
    if !near {
        sync.astray = Vec3::ZERO;
    }
    let Ok(mut context) = contexts.single_mut() else { return };
    let pose = Pose::from_parts(at.translation, at.rotation);
    if let Some(body) = context.rigidbody_set.bodies.get_mut(body.0) {
        body.set_position(pose, true);
    }
    if let Some(collider) = context.colliders.colliders.get_mut(collider.0) {
        collider.set_position(pose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use bevy::time::TimeUpdateStrategy;
    use oxide_axes::{FORWARD, RIGHT};
    use std::time::Duration;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(put_right).initialize(&mut World::new());
        IntoSystem::into_system(before_the_step).initialize(&mut World::new());
        IntoSystem::into_system(after_the_step).initialize(&mut World::new());
    }

    /// A floor, a step to climb, a slope and a wall.
    fn world() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin, OxidePhysicsPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
            .add_systems(FixedFirst, (|mut step: ResMut<Step>| step.0 += 1).in_set(StepSystems));
        let solid = |size: Vec3, at: Transform| (RigidBody::Static, Collider::Cuboid { size }, at);
        app.world_mut().spawn(solid(Vec3::new(80.0, 80.0, 1.0), Transform::from_xyz(0.0, 0.0, -0.5)));
        app.world_mut().spawn(solid(Vec3::new(3.0, 6.0, 0.4), Transform::from_xyz(4.0, 0.0, 0.0)));
        app.world_mut().spawn(solid(Vec3::new(8.0, 6.0, 0.4), Transform::from_xyz(9.0, 0.0, 0.6).with_rotation(Quat::from_rotation_y(-0.3))));
        app.world_mut().spawn(solid(Vec3::new(40.0, 1.0, 4.0), Transform::from_xyz(0.0, 4.0, 2.0)));
        let character = app.world_mut().spawn((CharacterController::default(), CharacterHistory::default(), Transform::from_xyz(0.0, 0.0, 0.92))).id();
        for _ in 0..30 {
            app.update();
        }
        (app, character)
    }

    fn walk(app: &mut App, character: Entity, frame: usize) {
        let mut input = app.world_mut().get_mut::<CharacterInput>(character).unwrap();
        let turn = (frame as f32 * 0.02).sin();
        input.velocity = (FORWARD + RIGHT * turn).normalize() * 5.0;
        if frame % 50 == 20 {
            input.jump_speed = 6.0;
        }
        app.update();
    }

    fn now(app: &App, character: Entity) -> CharacterNow {
        let (at, state) = (app.world().get::<Transform>(character).unwrap(), app.world().get::<CharacterState>(character).unwrap());
        CharacterNow { translation: at.translation, rotation: at.rotation, velocity: state.velocity, grounded: state.grounded }
    }

    /// The word of the server is what happened here: nothing moves. Then the same way is
    /// taken with a word that is wrong for a moment: the steps taken again end in the same
    /// place as the ones taken once.
    #[test]
    fn steps_taken_again_go_the_same_way() {
        let (mut truth, a) = world();
        let (mut here, b) = world();
        let mut words = Vec::new();
        for frame in 0..220 {
            walk(&mut truth, a, frame);
            words.push((truth.world().resource::<Step>().0, now(&truth, a)));
            // Somebody else moves it here: a prediction that goes wrong.
            if frame % 40 == 5 {
                here.world_mut().get_mut::<Transform>(b).unwrap().translation += Vec3::new(-0.15, -0.1, 0.0);
            }
            walk(&mut here, b, frame);
            // The word of ten steps ago arrives.
            if frame >= 10 && frame % 2 == 0 {
                let (step, word) = words[frame - 10];
                here.world_mut().get_mut::<CharacterHistory>(b).unwrap().hear(step, word);
            }
            if frame % 40 == 39 {
                let (truth, here) = (now(&truth, a), now(&here, b));
                assert!(truth.translation.distance(here.translation) < 0.02, "frame {frame}: {truth:?} {here:?}");
            }
        }
        let history = here.world().get::<CharacterHistory>(b).unwrap();
        assert!((4..20).contains(&history.corrections), "{} corrections", history.corrections);
        assert!(now(&truth, a).translation.x > 8.0, "it went over the step and up the slope: {:?}", now(&truth, a));
    }

    /// The way it faces is put right too, and stays a rotation however many times it is.
    #[test]
    fn many_turns_put_right() {
        let (mut app, character) = world();
        for turn in 0..300 {
            let step = app.world().resource::<Step>().0;
            let place = now(&app, character);
            let word = CharacterNow { rotation: Quat::from_rotation_z(turn as f32 * 0.7), translation: place.translation + FORWARD * 0.02, ..place };
            app.world_mut().get_mut::<CharacterHistory>(character).unwrap().hear(step, word);
            app.update();
            let rotation = now(&app, character).rotation;
            assert!(rotation.is_normalized() && rotation.angle_between(word.rotation) < 0.11, "{turn}: {rotation}");
        }
    }

    /// Put right, the character is drawn where it was and glides to its place.
    #[test]
    fn the_picture_does_not_jump() {
        let (mut app, character) = world();
        let shown = |app: &App| app.world().get::<GlobalTransform>(character).unwrap().translation();
        let before = shown(&app);
        let step = app.world().resource::<Step>().0;
        let place = now(&app, character);
        app.world_mut().get_mut::<CharacterHistory>(character).unwrap().hear(step, CharacterNow { translation: place.translation + FORWARD, ..place });
        app.update();
        assert!(now(&app, character).translation.distance(place.translation + FORWARD) < 0.02);
        let mut last = before;
        for frame in 0..40 {
            let at = shown(&app);
            assert!(at.x >= last.x - 1e-4 && at.x - last.x < 0.25, "frame {frame}: from {last} to {at}");
            last = at;
            app.update();
        }
        assert!(last.distance(place.translation + FORWARD) < 0.02, "{last}");
        // Somewhere else altogether: at once.
        let step = app.world().resource::<Step>().0;
        app.world_mut().get_mut::<CharacterHistory>(character).unwrap().hear(step, CharacterNow { translation: place.translation - FORWARD * 20.0, ..place });
        app.update();
        assert!(shown(&app).distance(place.translation - FORWARD * 20.0) < 0.02, "{}", shown(&app));
    }
}
