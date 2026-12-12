//! An example of a gameplay component.
//!
//! The OxideEngine convention: a game component with
//!
//! ```ignore
//! #[derive(Component, Reflect)]
//! #[reflect(Component)]
//! ```
//!
//! registers itself in the type registry (Bevy's `reflect_auto_register`
//! feature, on by default), shows up in the editor's Details panel and in
//! its Add Component menu, is saved in levels, can be read and changed with
//! `world.get_components`/`world.mutate_components`, and keeps its value
//! across hot-restarts. `Default` lets the editor add it to an entity with a
//! sensible value.

use bevy::prelude::*;

/// Spins the entity around the vertical (the Z axis); a positive speed
/// turns it to the right.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Rotator {
    /// Radians per second.
    pub speed: f32,
}

impl Default for Rotator {
    fn default() -> Self {
        Self { speed: 1.0 }
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(Update, rotate);
}

fn rotate(time: Res<Time>, mut query: Query<(&mut Transform, &Rotator)>) {
    for (mut transform, rotator) in &mut query {
        transform.rotate_z(rotator.speed * time.delta_secs());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn systems_have_no_access_conflicts() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::rotate).initialize(&mut World::new());
    }
}
