//! The player's animation: the Mannequin's state machine
//! (`Content/characters/mannequin/mannequin.oxanim`) follows the character
//! controller. Walk, jog and sprint blend on the real speed; a jump plays its
//! take-off, fall and landing.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterInput, CharacterState};

/// Root-motion speed of the sprint clip: faster than that, the step quickens.
const SPRINT_SPEED: f32 = 8.25;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, animate.after(CharacterControlSystems).in_set(GameplaySystems));
}

fn animate(mut players: Query<(&CharacterState, &CharacterInput, &mut Animator), With<ThirdPersonController>>, mut jumping: Local<bool>) {
    for (state, input, mut animator) in &mut players {
        let speed = state.velocity.with_y(0.0).length();
        animator.set_float("speed", speed);
        animator.set_float("rate", (speed / SPRINT_SPEED).max(1.0));
        animator.set_bool("grounded", state.grounded);
        // The take-off asked of the controller, once per jump.
        let jump = input.jump_speed > 0.0;
        if jump && !*jumping {
            animator.trigger("jump");
        }
        *jumping = jump;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::animate).initialize(&mut World::new());
    }
}
