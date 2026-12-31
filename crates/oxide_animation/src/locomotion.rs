//! [`CharacterAnimation`]: the state machine of a character follows how it moves.

use crate::{AnimationControlSystems, Animator};
use bevy::prelude::*;
use oxide_axes::ground;
use crate::animator::AnimatorRuntime;
use crate::curves::yaw_of;
use crate::matching::{Steering, follow_wish};
use oxide_physics::{CharacterController, CharacterInput, CharacterState};
use oxide_remote::editor::EditorState;

/// Drives the [`Animator`] of a character with how it really moves. The state machine gets
/// these parameters, whoever steers the character (a player, the game, a path):
///
/// - `speed`: over the ground (m/s), for a blend space between idle, walk and run;
/// - `rate`: 1, and more when the character is faster than the fastest clip;
/// - `grounded`: false in the air;
/// - `jump`: a trigger, when it leaves the ground upwards (a jump, a jump pad).
///
/// The motion matching nodes get where it goes: how it moves now, and what
/// [`CharacterInput`] asks for.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(CharacterMoves)]
pub struct CharacterAnimation {
    /// The speed of the fastest clip (m/s): past it the step quickens.
    pub fastest_clip: f32,
    /// It looks where it aims and walks sideways, instead of turning to where it goes.
    pub strafes: bool,
    /// How soon motion matching expects it to be at the speed that is wanted: seconds for
    /// half of the way. Less is quicker to answer, more is heavier.
    pub speed_halflife: f32,
    /// The same, to turn.
    pub turn_halflife: f32,
}

impl Default for CharacterAnimation {
    fn default() -> Self {
        // The sprint of the engine's Mannequin.
        Self { fastest_clip: 8.25, strafes: false, speed_halflife: 0.2, turn_halflife: 0.15 }
    }
}

/// How it was at the last frame.
#[derive(Component, Default)]
pub struct CharacterMoves {
    grounded: bool,
    /// It has touched the ground: before, it is only where the level put it.
    landed: bool,
    yaw: Option<f32>,
    /// How fast it should go by now, for motion matching: on the ground of the world.
    wished: Vec2,
}

/// An angle between -π and π.
fn wrapped(angle: f32) -> f32 {
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

/// Where the character goes, seen from itself.
fn steering(settings: &CharacterAnimation, rotation: Quat, velocity: Vec3, wanted: Vec3, turning: f32) -> Steering {
    let own = |velocity: Vec3| (Quat::from_rotation_z(-yaw_of(rotation)) * velocity).truncate();
    let wanted = own(wanted);
    Steering {
        velocity: own(velocity),
        wanted_velocity: wanted,
        turning,
        wanted_turn: if settings.strafes || wanted.length() < 0.1 { 0.0 } else { wanted.to_angle() },
        velocity_halflife: settings.speed_halflife,
        turn_halflife: settings.turn_halflife,
    }
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<CharacterAnimation>().add_systems(PostUpdate, follow.before(AnimationControlSystems::Drive));
}

/// Slower than this, upwards, is a step of the stairs and not a jump (m/s).
const JUMP_SPEED: f32 = 1.0;

#[allow(clippy::type_complexity)]
fn follow(
    editor: Option<Res<EditorState>>,
    time: Option<Res<Time>>,
    mut characters: Query<
        (&CharacterAnimation, &CharacterState, Option<&CharacterInput>, Option<&Transform>, &mut CharacterMoves, &mut Animator, Option<&mut AnimatorRuntime>, Has<oxide_net::Copied>),
        With<CharacterController>,
    >,
) {
    let dt = time.map_or(0.0, |time| time.delta_secs());
    let playing = editor.is_none_or(|editor| editor.playing);
    for (settings, state, input, place, mut last, mut animator, runtime, copied) in &mut characters {
        // While the level is edited the state machine keeps its own values, which a save must not find changed.
        if !playing {
            *last = CharacterMoves::default();
            continue;
        }
        // Until its first step it stands.
        last.landed |= state.grounded || state.velocity != Vec3::ZERO;
        let (speed, grounded) = if last.landed { (ground(state.velocity).length(), state.grounded) } else { (0.0, true) };
        animator.set_float("speed", speed);
        animator.set_float("rate", (speed / settings.fastest_clip.max(0.01)).max(1.0));
        animator.set_bool("grounded", grounded);
        if last.grounded && !grounded && state.velocity.z > JUMP_SPEED {
            animator.trigger("jump");
        }
        last.grounded = grounded;
        let rotation = place.map_or(Quat::IDENTITY, |place| place.rotation);
        let yaw = yaw_of(rotation);
        if let Some(mut runtime) = runtime
            && dt > 0.0
        {
            let turning = last.yaw.map_or(0.0, |before| wrapped(yaw - before) / dt);
            // Of somebody else in a match only how it moves is known here, not what it wants.
            let input = input.filter(|_| !copied);
            let wanted = input.map_or(state.velocity, |input| input.velocity);
            // Moved by its clips, it is them that have to go faster: see `follow_wish`.
            let moved = input.map_or(0.0, |input| input.root_motion.turns.min(1.0));
            let real = state.velocity.truncate();
            last.wished = if moved > 0.0 { follow_wish(last.wished, real, wanted.truncate(), settings.speed_halflife, dt) } else { real };
            runtime.state.steering = steering(settings, rotation, last.wished.extend(0.0), wanted, turning);
        }
        if dt > 0.0 {
            last.yaw = Some(yaw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnimValue;

    #[test]
    fn the_state_machine_follows_the_character() {
        let mut app = App::new();
        app.add_systems(PostUpdate, follow);
        let entity = app.world_mut().spawn((CharacterController::default(), CharacterAnimation::default(), Animator::default())).id();
        let mut at = |velocity: Vec3, grounded: bool| {
            let mut entity = app.world_mut().entity_mut(entity);
            entity.insert(CharacterState { velocity, grounded, ..default() });
            entity.get_mut::<Animator>().unwrap().params.retain(|param| param.name != "jump");
            app.update();
            let animator = app.world().get::<Animator>(entity_of(&app)).unwrap();
            let value = |name: &str| animator.params.iter().find(|param| param.name == name).map(|param| param.value);
            (value("speed"), value("rate"), value("grounded"), value("jump"))
        };
        fn entity_of(app: &App) -> Entity {
            app.world().iter_entities().find(|entity| entity.contains::<Animator>()).unwrap().id()
        }
        use AnimValue::{Bool, Float};
        assert_eq!(at(Vec3::ZERO, false), (Some(Float(0.0)), Some(Float(1.0)), Some(Bool(true)), None), "not falling before the first step");
        assert_eq!(at(Vec3::new(3.0, 4.0, 0.0), true), (Some(Float(5.0)), Some(Float(1.0)), Some(Bool(true)), None));
        assert_eq!(at(Vec3::new(16.5, 0.0, 0.0), true).1, Some(Float(2.0)));
        assert_eq!(at(Vec3::new(5.0, 0.0, 6.0), false), (Some(Float(5.0)), Some(Float(1.0)), Some(Bool(false)), Some(Bool(true))));
        assert_eq!(at(Vec3::new(5.0, 0.0, 4.0), false).3, None, "once per jump");
        at(Vec3::ZERO, true);
        assert_eq!(at(Vec3::new(5.0, 0.0, -0.5), false).3, None, "walking off a ledge");
    }

    #[test]
    fn the_animator_of_a_level_being_edited_is_left_alone() {
        let mut app = App::new();
        app.init_resource::<EditorState>().add_systems(PostUpdate, follow);
        let entity = app.world_mut().spawn((CharacterController::default(), CharacterAnimation::default(), Animator::default())).id();
        app.world_mut().resource_mut::<EditorState>().playing = false;
        app.update();
        assert!(app.world().get::<Animator>(entity).unwrap().params.is_empty());
        app.world_mut().resource_mut::<EditorState>().playing = true;
        app.update();
        assert!(!app.world().get::<Animator>(entity).unwrap().params.is_empty());
    }

    #[test]
    fn where_it_goes_is_seen_from_itself() {
        // It looks to the right (Y) and wants to go ahead of the world (X): that is its left.
        let turned = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let seen = steering(&CharacterAnimation::default(), turned, Vec3::Y * 2.0, Vec3::X * 3.0, 0.0);
        assert!((seen.velocity - Vec2::new(2.0, 0.0)).length() < 1e-5 && (seen.wanted_velocity - Vec2::new(0.0, -3.0)).length() < 1e-5);
        assert!((seen.wanted_turn + std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        let sideways = steering(&CharacterAnimation { strafes: true, ..default() }, turned, Vec3::Y * 2.0, Vec3::X * 3.0, 0.0);
        assert_eq!(sideways.wanted_turn, 0.0);
    }

    #[test]
    fn somebody_else_wants_to_go_where_it_goes() {
        let mut app = App::new();
        app.insert_resource(Time::<()>::default()).add_systems(PostUpdate, follow);
        app.world_mut().resource_mut::<Time>().advance_by(std::time::Duration::from_millis(16));
        let state = CharacterState { velocity: Vec3::X * 3.0, grounded: true, ..default() };
        let character = || (CharacterController::default(), CharacterAnimation::default(), Animator::default(), AnimatorRuntime::default(), CharacterInput::default(), state);
        let own = app.world_mut().spawn(character()).id();
        let other = app.world_mut().spawn((character(), oxide_net::Copied)).id();
        app.update();
        let wanted = |entity: Entity| app.world().get::<AnimatorRuntime>(entity).unwrap().state.steering.wanted_velocity;
        assert_eq!(wanted(own), Vec2::ZERO, "its input says to stop");
        assert_eq!(wanted(other), Vec2::X * 3.0);
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(follow).initialize(&mut World::new());
    }
}
