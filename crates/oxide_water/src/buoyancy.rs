//! Floating (`docs/water.md`, *Buoyancy*).
//!
//! A dynamic body with [`Buoyancy`] floats on any water the query answers:
//! a set of **pontoons** (points with a radius and a volume) each asks the
//! water at its place and pushes the body up by the weight of the water it
//! displaces, drags it towards the water's velocity (the current, the
//! orbits of the waves) and damps its turning. On Surface water and baked
//! Flow the answer is computed on the CPU, the same on every machine.
//!
//! Without pontoons written by hand they are made from the collider: a grid
//! over its footprint, with the collider's volume shared among them.

use bevy::prelude::*;
use oxide_physics::{Collider, Forces};
use oxide_water_core::GRAVITY;

use crate::query::WaterQuery;

/// Density of water, kg/m³.
pub const WATER_DENSITY: f32 = 1000.0;

/// Makes a dynamic body float.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Forces)]
pub struct Buoyancy {
    /// The points that float, in the body's space. Empty: made from the
    /// collider.
    pub pontoons: Vec<Pontoon>,
    /// How strongly the water carries the body: 1 as water would, more to
    /// ride higher.
    pub strength: f32,
    /// How quickly the body takes the water's velocity, per second.
    pub drag: f32,
    /// How quickly the water stops the body turning, per second.
    pub angular_drag: f32,
}

impl Default for Buoyancy {
    fn default() -> Self {
        Self { pontoons: Vec::new(), strength: 1.0, drag: 1.2, angular_drag: 1.0 }
    }
}

/// A point that floats.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct Pontoon {
    /// In the body's space.
    pub offset: Vec3,
    /// Half its height: it is fully under when the water is this much above
    /// its centre.
    pub radius: f32,
    /// Water it displaces fully under, m³.
    pub volume: f32,
}

impl Default for Pontoon {
    fn default() -> Self {
        Self { offset: Vec3::ZERO, radius: 0.5, volume: 0.5 }
    }
}

/// Pontoons for a collider: a grid over its footprint (2×2 for a cube, more
/// along a long side), at its middle height, sharing its volume.
pub fn pontoons_for(collider: &Collider, scale: Vec3) -> Vec<Pontoon> {
    let size = match *collider {
        Collider::Cuboid { size } => size,
        Collider::Sphere { radius } => Vec3::splat(radius * 2.0),
        Collider::Capsule { radius, height } | Collider::Cylinder { radius, height } => Vec3::new(radius * 2.0, radius * 2.0, height),
        _ => Vec3::ONE,
    } * scale.abs();
    let volume = match *collider {
        Collider::Sphere { radius } => 4.0 / 3.0 * std::f32::consts::PI * (radius * scale.x.abs()).powi(3),
        Collider::Cylinder { .. } | Collider::Capsule { .. } => std::f32::consts::FRAC_PI_4 * size.x * size.y * size.z,
        _ => size.x * size.y * size.z,
    };
    let along = |length: f32, other: f32| ((length / other.max(0.01)) * 2.0).round().clamp(2.0, 6.0) as usize;
    let (nx, ny) = (along(size.x, size.y), along(size.y, size.x));
    let mut out = Vec::with_capacity(nx * ny);
    let share = volume / (nx * ny) as f32;
    for y in 0..ny {
        for x in 0..nx {
            let u = (x as f32 + 0.5) / nx as f32 - 0.5;
            let v = (y as f32 + 0.5) / ny as f32 - 0.5;
            // In the body's space: undo the scale.
            let offset = Vec3::new(u * size.x, v * size.y, 0.0) / scale.abs().max(Vec3::splat(1e-3));
            out.push(Pontoon { offset, radius: size.z * 0.5, volume: share });
        }
    }
    out
}

/// How much of a pontoon is under water, 0–1.
pub fn submerged(pontoon_z: f32, radius: f32, surface: f32) -> f32 {
    ((surface - (pontoon_z - radius)) / (2.0 * radius).max(1e-3)).clamp(0.0, 1.0)
}

/// The most a pontoon lifts, in times its share of the body's weight, when it
/// is all under: as if the body were at least a third as dense as water.
pub const MAX_LIFT: f32 = 3.0;

/// Every fixed step, before physics: the forces of the water.
pub(crate) fn float(mut bodies: Query<(&Buoyancy, &mut Forces, &GlobalTransform, Option<&Collider>)>, water: WaterQuery) {
    if water.is_empty() {
        return;
    }
    for (buoyancy, mut forces, transform, collider) in &mut bodies {
        let mass = forces.mass();
        if mass <= 0.0 {
            continue;
        }
        let generated;
        let pontoons = if buoyancy.pontoons.is_empty() {
            let scale = transform.compute_transform().scale;
            generated = collider.map_or_else(|| pontoons_for(&Collider::default(), scale), |c| pontoons_for(c, scale));
            &generated
        } else {
            &buoyancy.pontoons
        };
        let count = pontoons.len().max(1) as f32;
        let mut wet = 0.0;
        for pontoon in pontoons {
            let at = transform.transform_point(pontoon.offset);
            let Some(hit) = water.at(at) else { continue };
            let under = submerged(at.z, pontoon.radius, hit.sample.height);
            if under <= 0.0 {
                continue;
            }
            wet += under;
            // Archimedes, along the up of the world (the surface normal tilts
            // only the push of the waves, through the drag). A body much
            // lighter than water (a physics cube has the density of air) would
            // be thrown out of it in one step: the lift never passes
            // `MAX_LIFT` times its share of the weight, so it rides high and
            // stays.
            let archimedes = WATER_DENSITY * GRAVITY * pontoon.volume * under;
            let lift = archimedes.min(mass / count * GRAVITY * MAX_LIFT * under) * buoyancy.strength.max(0.0);
            forces.add_force_at(Vec3::Z * lift, at);
            // Towards the water's velocity: the current and the waves carry it.
            let relative = forces.velocity_at(at) - hit.sample.velocity;
            let drag = -relative * (mass / count) * buoyancy.drag.max(0.0) * under;
            forces.add_force_at(drag, at);
        }
        if wet > 0.0 {
            let turning = forces.angular_velocity();
            let torque = -turning * mass * buoyancy.angular_drag.max(0.0) * (wet / count);
            forces.add_torque(torque);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cube_gets_four_pontoons_with_its_volume() {
        let pontoons = pontoons_for(&Collider::Cuboid { size: Vec3::new(2.0, 2.0, 1.0) }, Vec3::ONE);
        assert_eq!(pontoons.len(), 4);
        let volume: f32 = pontoons.iter().map(|p| p.volume).sum();
        assert!((volume - 4.0).abs() < 1e-4);
        assert!(pontoons.iter().all(|p| p.radius == 0.5));
        // A long hull gets more along its length.
        let boat = pontoons_for(&Collider::Cuboid { size: Vec3::new(6.0, 2.0, 1.0) }, Vec3::ONE);
        assert_eq!(boat.len(), 6 * 2);
    }

    #[test]
    fn submersion_goes_from_dry_to_under() {
        assert_eq!(submerged(10.0, 0.5, 9.0), 0.0);
        assert_eq!(submerged(10.0, 0.5, 10.0), 0.5);
        assert_eq!(submerged(10.0, 0.5, 12.0), 1.0);
    }

    #[test]
    fn a_light_body_settles_instead_of_flying() {
        // A 1 m cube of 1 kg on flat water, stepped like the physics.
        let (mass, area) = (1.0f32, 1.0f32);
        let (mut z, mut speed) = (0.0f32, 0.0f32);
        for _ in 0..600 {
            let under = submerged(z, 0.5, 0.0);
            let archimedes = WATER_DENSITY * GRAVITY * area * under;
            let lift = archimedes.min(mass * GRAVITY * MAX_LIFT * under);
            let drag = -speed * mass * 1.2 * under;
            speed += ((lift + drag) / mass - GRAVITY) / 60.0;
            z += speed / 60.0;
        }
        assert!(z.abs() < 0.5, "settled at {z}");
        assert!(speed.abs() < 0.2, "still moving at {speed}");
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(float).initialize(&mut World::new());
    }
}
