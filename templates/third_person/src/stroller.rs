//! A character that strolls: the Mannequin (Quaternius' Universal Animation
//! Library, CC0) walking in circles around the campfire.
//!
//! The animation is data: `Content/characters/mannequin/mannequin.oxanim`
//! says which clips to use and how to blend them (a blend space on the speed,
//! the wave on a layer that only moves the right arm, the feet on the ground, the
//! head that turns). The code only sets the parameters: `speed` (the real speed,
//! in m/s), `wave`, and `look_at`, the player when it is near.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;
use oxide_runtime::axes::{facing, ground};
use oxide_runtime::physics::CharacterController;

/// Walks in a circle changing pace: walks, jogs, stops to wave.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Stroller {
    pub center: Vec3,
    pub radius: f32,
    /// Seconds since it started (the phase of the round).
    pub time: f32,
}

impl Default for Stroller {
    fn default() -> Self {
        Self { center: Vec3::ZERO, radius: 2.5, time: 0.0 }
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(Update, stroll);
}

/// Speed in m/s over time: still (waving), walking, jogging, walking.
fn speed_at(t: f32) -> f32 {
    match t % 16.0 {
        t if t < 3.0 => 0.0,
        t if t < 8.0 => 0.975,
        t if t < 12.0 => 3.0,
        _ => 0.975,
    }
}

/// Nearer than this, the player is looked at (metres).
const NOTICES: f32 = 6.0;

#[allow(clippy::type_complexity)]
fn stroll(
    time: Res<Time>,
    mut query: Query<(&mut Stroller, &mut Transform, &mut Animator)>,
    players: Query<(Entity, &GlobalTransform), (With<CharacterController>, Without<Stroller>)>,
) {
    let dt = time.delta_secs();
    for (mut stroller, mut transform, mut animator) in &mut query {
        stroller.time += dt;
        // The speed follows the wanted one with some inertia.
        let wanted = speed_at(stroller.time);
        let current = animator.float("speed").unwrap_or(0.0);
        let speed = current + (wanted - current).clamp(-3.0 * dt, 3.0 * dt);
        animator.set_float("speed", speed);
        animator.set_bool("wave", wanted == 0.0);
        let near = players.iter().map(|(player, at)| (player, at.translation().distance(transform.translation))).filter(|(_, distance)| *distance < NOTICES);
        animator.set_entity("look_at", near.min_by(|a, b| a.1.total_cmp(&b.1)).map(|(player, _)| player));
        // Along the circle, facing where it goes.
        let angle = ground(transform.translation - stroller.center);
        let angle = angle.y.atan2(angle.x) + speed * dt / stroller.radius.max(0.1);
        transform.translation = stroller.center + Vec3::new(angle.cos(), angle.sin(), 0.0) * stroller.radius;
        transform.rotation = facing(Vec3::new(-angle.sin(), angle.cos(), 0.0));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::stroll).initialize(&mut World::new());
    }
}
