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
//!
//! In the `Hull` mode the water acts instead on the triangles of the body's
//! shape (its collider, or the convex hull of its mesh): the pressure of
//! the water on each wet piece, drag and friction ([`oxide_water_core::hull`]).
//! Heel and trim come out right, and a boat slows down bow first; it costs a
//! query per corner of the hull.

use bevy::prelude::*;
use oxide_physics::{Collider, Forces};
use oxide_water_core::GRAVITY;
use oxide_water_core::hull::{CornerWater, HullDrag, box_hull, hull_forces};

use crate::query::WaterQuery;

pub use oxide_water_core::hull::WATER_DENSITY;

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
    /// Points that float, or the triangles of the hull.
    pub mode: BuoyancyMode,
    /// `Hull`: pressure drag of the faces that push into the water, about 1
    /// for a blunt face, less for a fine bow.
    pub hull_drag: f32,
}

impl Default for Buoyancy {
    fn default() -> Self {
        Self { pontoons: Vec::new(), strength: 1.0, drag: 1.2, angular_drag: 1.0, mode: BuoyancyMode::Pontoons, hull_drag: 1.0 }
    }
}

/// How the water carries a body.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum BuoyancyMode {
    /// Points with a volume: cheap, for crates, barrels, debris.
    #[default]
    Pontoons,
    /// The triangles of the body's shape: heel, trim and drag as a hull has
    /// them, for boats.
    Hull,
}

/// The hull of a body in `Hull` mode, in its own space (made from the
/// collider or the mesh when either changes).
#[derive(Component, Clone, Debug, PartialEq)]
pub struct BuoyancyHull {
    pub corners: Vec<Vec3>,
    /// Outward normals.
    pub triangles: Vec<[u32; 3]>,
    /// Length along the body's forward axis (X), for the friction.
    pub length: f32,
    made_from: (Option<Collider>, Option<AssetId<Mesh>>),
}

/// Most corners a hull made from a mesh keeps: each is a water query per
/// physics step.
pub const MAX_HULL_POINTS: usize = 512;

/// The points of a collider's surface, for its convex hull (the box has its
/// own triangles). Standing shapes stand along Z.
fn collider_points(collider: &Collider) -> Option<Vec<Vec3>> {
    use std::f32::consts::TAU;
    let ring = |radius: f32, z: f32, count: usize| (0..count).map(move |i| Vec3::new((i as f32 / count as f32 * TAU).cos() * radius, (i as f32 / count as f32 * TAU).sin() * radius, z));
    match *collider {
        Collider::Sphere { radius } | Collider::Capsule { radius, .. } => {
            let half = match *collider {
                Collider::Capsule { radius, height } => (height * 0.5 - radius).max(0.0),
                _ => 0.0,
            };
            let mut points = vec![Vec3::Z * (half + radius), -Vec3::Z * (half + radius)];
            for k in 1..6 {
                let angle = k as f32 / 6.0 * std::f32::consts::PI;
                let (r, z) = (angle.sin() * radius, angle.cos() * radius);
                let shift = if z >= 0.0 { half } else { -half };
                points.extend(ring(r, z + shift, 12));
                if k == 3 && half > 0.0 {
                    points.extend(ring(r, -half, 12));
                }
            }
            Some(points)
        }
        Collider::Cylinder { radius, height } => Some(ring(radius, height * 0.5, 16).chain(ring(radius, -height * 0.5, 16)).collect()),
        _ => None,
    }
}

/// The convex hull of points, its triangles turned outward.
pub fn convex_hull(points: &[Vec3]) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
    if points.len() < 4 {
        return None;
    }
    let stride = points.len().div_ceil(MAX_HULL_POINTS).max(1);
    let input: Vec<parry3d::math::Vector> = points.iter().step_by(stride).map(|p| parry3d::math::Vector::new(p.x, p.y, p.z)).collect();
    let (vertices, mut triangles) = parry3d::transformation::convex_hull(&input);
    if triangles.is_empty() {
        return None;
    }
    let corners: Vec<Vec3> = vertices.iter().map(|v| Vec3::new(v.x, v.y, v.z)).collect();
    let middle = corners.iter().fold(Vec3::ZERO, |sum, p| sum + *p) / corners.len() as f32;
    for t in &mut triangles {
        let [a, b, c] = t.map(|i| corners[i as usize]);
        if (b - a).cross(c - a).dot((a + b + c) / 3.0 - middle) < 0.0 {
            t.swap(1, 2);
        }
    }
    Some((corners, triangles))
}

/// Makes the hull of the bodies in `Hull` mode when their shape changes.
pub(crate) fn build_hulls(
    mut commands: Commands,
    bodies: Query<(Entity, &Buoyancy, Option<&Collider>, Option<&Mesh3d>, Option<&BuoyancyHull>)>,
    meshes: Res<Assets<Mesh>>,
) {
    for (entity, buoyancy, collider, mesh, hull) in &bodies {
        if buoyancy.mode != BuoyancyMode::Hull {
            if hull.is_some() {
                commands.entity(entity).try_remove::<BuoyancyHull>();
            }
            continue;
        }
        let made_from = (collider.cloned(), mesh.map(|m| m.id()));
        if hull.is_some_and(|h| h.made_from == made_from) {
            continue;
        }
        let shape = match collider {
            Some(Collider::Cuboid { size }) => Some(box_hull(*size)),
            Some(c @ (Collider::Sphere { .. } | Collider::Capsule { .. } | Collider::Cylinder { .. })) => collider_points(c).and_then(|p| convex_hull(&p)),
            // A mesh (or a body without collider): the convex hull of its
            // mesh, once the mesh is loaded.
            _ => {
                let Some(mesh) = mesh.and_then(|m| meshes.get(&m.0)) else { continue };
                let Some(positions) = mesh.attribute(Mesh::ATTRIBUTE_POSITION).and_then(|a| a.as_float3()) else { continue };
                let points: Vec<Vec3> = positions.iter().map(|p| Vec3::from(*p)).collect();
                convex_hull(&points)
            }
        };
        let Some((corners, triangles)) = shape else { continue };
        let (min, max) = corners.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
        commands.entity(entity).try_insert(BuoyancyHull { corners, triangles, length: (max.x - min.x).max(0.1), made_from });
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
pub(crate) fn float(mut bodies: Query<(&Buoyancy, &mut Forces, &GlobalTransform, Option<&Collider>, Option<&BuoyancyHull>)>, water: WaterQuery, time: Res<Time>) {
    if water.is_empty() {
        return;
    }
    // The fixed step: the drag must never undo more speed than there is.
    let step = time.delta_secs().max(1e-4);
    for (buoyancy, mut forces, transform, collider, hull) in &mut bodies {
        let mass = forces.mass();
        if mass <= 0.0 {
            continue;
        }
        if buoyancy.mode == BuoyancyMode::Hull {
            // Not made yet (the mesh is loading): nothing this step.
            if let Some(hull) = hull {
                float_hull(buoyancy, hull, &mut forces, transform, mass, &water, step);
            }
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

/// `Hull` mode: the water on the triangles of the hull.
fn float_hull(buoyancy: &Buoyancy, hull: &BuoyancyHull, forces: &mut Forces, transform: &GlobalTransform, mass: f32, water: &WaterQuery, step: f32) {
    let corners: Vec<Vec3> = hull.corners.iter().map(|p| transform.transform_point(*p)).collect();
    // Far above the water where there is none.
    let waters: Vec<CornerWater> = corners
        .iter()
        .map(|p| match water.at(*p) {
            Some(hit) => CornerWater { above: p.z - hit.sample.height, velocity: hit.sample.velocity },
            None => CornerWater { above: 1.0e3, velocity: Vec3::ZERO },
        })
        .collect();
    let length = hull.length * transform.compute_transform().scale.x.abs();
    let drag = HullDrag { pressure: buoyancy.hull_drag.max(0.0), length, ..HullDrag::default() };
    let result = hull_forces(&corners, &hull.triangles, &waters, |p| forces.velocity_at(p), drag);
    // As the pontoons: a body far lighter than water rides high instead of
    // being thrown out of it.
    let lift = result.lift().z;
    let most = mass * GRAVITY * MAX_LIFT;
    let scale = if lift > most { most / lift } else { 1.0 } * buoyancy.strength.max(0.0);
    for piece in &result.hydrostatic {
        forces.add_force_at(piece.force * scale, piece.at);
    }
    // Drag grows with the square of the speed: in one explicit step it could
    // push back harder than the body moves, and the next step harder still.
    // It never takes away more than the speed relative to the water.
    let total = result.drag.iter().fold(Vec3::ZERO, |sum, piece| sum + piece.force);
    let relative = forces.linear_velocity() - waters.iter().fold(Vec3::ZERO, |sum, w| sum + w.velocity) / waters.len().max(1) as f32;
    let undo = total.length() * step / mass;
    let limit = if undo > relative.length() && undo > 0.0 { relative.length() / undo } else { 1.0 };
    for piece in &result.drag {
        forces.add_force_at(piece.force * limit, piece.at);
    }
    let wet = result.wet_share();
    if wet > 0.0 {
        let turning = forces.angular_velocity();
        forces.add_torque(-turning * mass * buoyancy.angular_drag.max(0.0) * wet);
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
    fn hulls_of_round_shapes_are_closed_and_face_out() {
        for collider in [Collider::Sphere { radius: 0.5 }, Collider::Capsule { radius: 0.4, height: 2.0 }, Collider::Cylinder { radius: 0.5, height: 1.0 }] {
            let points = collider_points(&collider).unwrap();
            let (corners, triangles) = convex_hull(&points).unwrap();
            let middle = corners.iter().fold(Vec3::ZERO, |s, p| s + *p) / corners.len() as f32;
            // Outward, and closed: the signed volume is positive.
            let mut volume = 0.0;
            for t in &triangles {
                let [a, b, c] = t.map(|i| corners[i as usize]);
                assert!((b - a).cross(c - a).dot((a + b + c) / 3.0 - middle) >= 0.0);
                volume += a.dot(b.cross(c)) / 6.0;
            }
            assert!(volume > 0.0, "{collider:?}");
        }
        // A cylinder of radius 0.5 and height 1: about π/4 m³ (16 sides).
        let (corners, triangles) = convex_hull(&collider_points(&Collider::Cylinder { radius: 0.5, height: 1.0 }).unwrap()).unwrap();
        let volume: f32 = triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| corners[i as usize]);
            a.dot(b.cross(c)) / 6.0
        }).sum();
        assert!((volume - std::f32::consts::FRAC_PI_4).abs() < 0.03, "{volume}");
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(build_hulls).initialize(&mut World::new());
        IntoSystem::into_system(float).initialize(&mut World::new());
    }
}
