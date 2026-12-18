//! A boat to steer on the water of the Ocean and River levels: the arrow keys
//! push it forward and turn it while the game plays. It floats by its own
//! `Buoyancy` (the engine's water), and the engine pushes it along `Forces`,
//! so the waves rock it and the current carries it.

use bevy::prelude::*;
use oxide_runtime::axes::{UP, front};
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::Forces;

/// Steered with the arrow keys.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Boat {
    /// Newtons of push at full throttle.
    pub thrust: f32,
    /// Newton-metres of turn.
    pub turn: f32,
}

impl Default for Boat {
    fn default() -> Self {
        Self { thrust: 6000.0, turn: 4000.0 }
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, steer.in_set(GameplaySystems).run_if(game_running));
}

fn steer(keys: Res<ButtonInput<KeyCode>>, mut boats: Query<(&Boat, &GlobalTransform, &mut Forces)>) {
    let axis = |plus: KeyCode, minus: KeyCode| keys.pressed(plus) as i32 as f32 - keys.pressed(minus) as i32 as f32;
    let throttle = axis(KeyCode::ArrowUp, KeyCode::ArrowDown);
    let turn = axis(KeyCode::ArrowLeft, KeyCode::ArrowRight);
    for (boat, at, mut forces) in &mut boats {
        let (_, rotation, _) = at.to_scale_rotation_translation();
        // Pushed along the water, not into it: the bow's direction on the ground.
        let ahead = front(rotation).with_z(0.0).normalize_or_zero();
        if throttle != 0.0 {
            forces.add_force(ahead * boat.thrust * throttle);
        }
        if turn != 0.0 {
            forces.add_torque(UP * boat.turn * turn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steering_has_compatible_access() {
        IntoSystem::into_system(steer).initialize(&mut World::new());
    }
}
