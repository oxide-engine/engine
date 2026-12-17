//! A free camera for looking around the showcase levels during Play.
//!
//! Hold the right mouse button and move the mouse to look, WASD to move, E and
//! Q to go up and down, Shift to go fast. It runs only while the game is
//! playing, so in the editor it leaves the level's camera where it is.

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use oxide_runtime::axes::{DOWN, UP, angles_of, look_angles, look_right};
use oxide_runtime::gameplay::prelude::*;

/// Flies the camera it is on.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct FlyCamera {
    /// Metres per second.
    pub speed: f32,
    /// Metres per second with Shift held.
    pub fast_speed: f32,
    /// Radians per pixel of mouse movement.
    pub sensitivity: f32,
}

impl Default for FlyCamera {
    fn default() -> Self {
        Self { speed: 4.0, fast_speed: 14.0, sensitivity: 0.003 }
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(Update, fly.in_set(GameplaySystems).run_if(game_running));
}

fn fly(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cameras: Query<(&mut Transform, &FlyCamera)>,
) {
    for (mut transform, fly) in &mut cameras {
        if buttons.pressed(MouseButton::Right) {
            let (yaw, pitch) = angles_of(transform.rotation);
            let yaw = yaw + motion.delta.x * fly.sensitivity;
            let pitch = (pitch - motion.delta.y * fly.sensitivity).clamp(-1.5, 1.5);
            transform.rotation = look_angles(yaw, pitch);
        }
        let right = look_right(transform.rotation);
        let mut direction = Vec3::ZERO;
        for (key, dir) in [
            (KeyCode::KeyW, transform.forward().as_vec3()),
            (KeyCode::KeyS, transform.back().as_vec3()),
            (KeyCode::KeyA, -right),
            (KeyCode::KeyD, right),
            (KeyCode::KeyE, UP),
            (KeyCode::KeyQ, DOWN),
        ] {
            if keys.pressed(key) {
                direction += dir;
            }
        }
        let speed = if keys.pressed(KeyCode::ShiftLeft) { fly.fast_speed } else { fly.speed };
        transform.translation += direction.normalize_or_zero() * speed * time.delta_secs();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::fly).initialize(&mut World::new());
    }
}
