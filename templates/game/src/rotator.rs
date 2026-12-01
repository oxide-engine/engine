//! Esempio di componente di gameplay.
//!
//! Convenzione di OxideEngine: un componente del gioco con
//!
//! ```ignore
//! #[derive(Component, Reflect)]
//! #[reflect(Component)]
//! ```
//!
//! viene registrato da solo nel type registry (feature `reflect_auto_register`
//! di Bevy, attiva di default), compare in `registry.schema` via BRP e quindi
//! nell'inspector dell'editor, si può leggere e modificare con
//! `world.get_components`/`world.mutate_components`, e il suo valore
//! sopravvive all'hot-restart. `Default` permette all'editor di aggiungerlo
//! a un'entità partendo da un valore sensato.

use bevy::prelude::*;

/// Fa ruotare l'entità attorno all'asse Y.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Rotator {
    /// Radianti al secondo.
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
        transform.rotate_y(rotator.speed * time.delta_secs());
    }
}
