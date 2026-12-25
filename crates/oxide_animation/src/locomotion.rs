//! [`CharacterAnimation`]: the state machine of a character follows how it moves.

use crate::{AnimationControlSystems, Animator};
use bevy::prelude::*;
use oxide_axes::ground;
use oxide_physics::{CharacterController, CharacterState};
use oxide_remote::editor::EditorState;

/// Drives the [`Animator`] of a character with how it really moves. The state machine gets
/// these parameters, whoever steers the character (a player, the game, a path):
///
/// - `speed`: over the ground (m/s), for a blend space between idle, walk and run;
/// - `rate`: 1, and more when the character is faster than the fastest clip;
/// - `grounded`: false in the air;
/// - `jump`: a trigger, when it leaves the ground upwards (a jump, a jump pad).
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(CharacterMoves)]
pub struct CharacterAnimation {
    /// The speed of the fastest clip (m/s): past it the step quickens.
    pub fastest_clip: f32,
}

impl Default for CharacterAnimation {
    fn default() -> Self {
        // The sprint of the engine's Mannequin.
        Self { fastest_clip: 8.25 }
    }
}

/// How it was at the last frame.
#[derive(Component, Default)]
pub struct CharacterMoves {
    grounded: bool,
    /// It has touched the ground: before, it is only where the level put it.
    landed: bool,
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<CharacterAnimation>().add_systems(PostUpdate, follow.before(AnimationControlSystems::Drive));
}

/// Slower than this, upwards, is a step of the stairs and not a jump (m/s).
const JUMP_SPEED: f32 = 1.0;

fn follow(
    editor: Option<Res<EditorState>>,
    mut characters: Query<(&CharacterAnimation, &CharacterState, &mut CharacterMoves, &mut Animator), With<CharacterController>>,
) {
    let playing = editor.is_none_or(|editor| editor.playing);
    for (settings, state, mut last, mut animator) in &mut characters {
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
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(follow).initialize(&mut World::new());
    }
}
