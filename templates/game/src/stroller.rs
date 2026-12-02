//! Un personaggio animato: il manichino (Universal Animation Library di
//! Quaternius, CC0) che passeggia in cerchio intorno al falò.
//!
//! L'animazione è dati: `Content/characters/mannequin/mannequin.oxanim` dice
//! quali clip usare e come mescolarle (un blend space sulla velocità, il
//! saluto su un layer che anima solo il braccio destro). Il codice imposta
//! solo i parametri: `speed` (la velocità vera, in m/s) e `wave`.
//! Doppio click sul file nel Content Browser per vederlo nell'editor delle
//! animazioni.

use bevy::prelude::*;
use oxide_runtime::animation::prelude::*;

/// Gira in cerchio cambiando passo: cammina, corre, si ferma a salutare.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Stroller {
    pub center: Vec3,
    pub radius: f32,
    /// Secondi da quando è partito (la fase del giro).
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

/// Velocità in m/s nel tempo: ferma (saluta), cammina, corre, cammina.
fn speed_at(t: f32) -> f32 {
    match t % 16.0 {
        t if t < 3.0 => 0.0,
        t if t < 8.0 => 0.975,
        t if t < 12.0 => 3.0,
        _ => 0.975,
    }
}

fn stroll(time: Res<Time>, mut query: Query<(&mut Stroller, &mut Transform, &mut Animator)>) {
    let dt = time.delta_secs();
    for (mut stroller, mut transform, mut animator) in &mut query {
        stroller.time += dt;
        // La velocità segue quella voluta con un po' di inerzia.
        let wanted = speed_at(stroller.time);
        let current = animator.float("speed").unwrap_or(0.0);
        let speed = current + (wanted - current).clamp(-3.0 * dt, 3.0 * dt);
        animator.set_float("speed", speed);
        animator.set_bool("wave", wanted == 0.0);
        // Avanti lungo il cerchio, guardando dove va (il glTF guarda +Z).
        let angle = (transform.translation - stroller.center).xz();
        let angle = angle.y.atan2(angle.x) + speed * dt / stroller.radius.max(0.1);
        transform.translation = stroller.center + Vec3::new(angle.cos(), 0.0, angle.sin()) * stroller.radius;
        let tangent = Vec3::new(-angle.sin(), 0.0, angle.cos());
        transform.rotation = Quat::from_rotation_arc(Vec3::Z, tangent);
    }
}
