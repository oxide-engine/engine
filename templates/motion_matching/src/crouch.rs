//! Going down and up again with C (B on a gamepad).
//!
//! The animation has one Motion Matching node for everything. In its motion set the clips of who
//! sneaks have the tag `crouch`, and the node asks for them while the parameter `crouch` is on:
//! there is no crouched state, and no transition to draw.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::gameplay::prelude::*;

/// Who can crouch, and how fast it goes then.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Crouch {
    /// Metres per second.
    pub speed: f32,
    pub down: bool,
    /// Walking and running, to go back to.
    #[reflect(ignore)]
    standing: Option<(f32, f32)>,
}

impl Default for Crouch {
    fn default() -> Self {
        Self { speed: 0.8, down: false, standing: None }
    }
}

pub fn plugin(app: &mut App) {
    app.add_input_action(ActionDef::new("crouch", ActionKind::Button, "gameplay").bind(KeyCode::KeyC).bind(GamepadButton::East))
        .add_input_context("gameplay", 0, true)
        // At the fixed step, as the controllers: `PlayerInput` is what a player does in one step,
        // and a system that runs at every frame would see the same press more than once.
        .add_systems(FixedUpdate, crouch.in_set(CharacterControlSystems));
}

fn crouch(players: Query<&PlayerInput>, mut pawns: Query<(&mut Crouch, &ControlledBy, &mut ThirdPersonController, &mut Animator)>) {
    for (mut crouch, controlled, mut controller, mut animator) in &mut pawns {
        if players.get(controlled.0).is_ok_and(|input| input.just_pressed("crouch")) {
            crouch.down = !crouch.down;
        }
        animator.set_bool("crouch", crouch.down);
        match (crouch.down, crouch.standing) {
            (true, None) => {
                crouch.standing = Some((controller.walk_speed, controller.run_speed));
                (controller.walk_speed, controller.run_speed) = (crouch.speed, crouch.speed);
            }
            (false, Some((walk, run))) => {
                (controller.walk_speed, controller.run_speed) = (walk, run);
                crouch.standing = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(crouch).initialize(&mut World::new());
    }
}
