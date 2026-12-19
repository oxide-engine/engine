//! Hull forces (`docs/water.md`, *Buoyancy*, `Hull` mode): the water on the
//! triangles of a simplified hull, after Jacques Kerner, "Water interaction
//! model for boats in video games" (2015).
//!
//! Each triangle of the hull is cut along the surface of the water (the
//! height of the water is asked at its corners and taken as linear between
//! them); every piece under the surface gets:
//!
//! - the **hydrostatic pressure** `ρ g d` of its depth `d`, over its area,
//!   against its outward normal: what makes the hull float, heel back and
//!   trim;
//! - **pressure drag** on the faces that push into the water and suction on
//!   those that leave it, `½ ρ |u|² A` weighted by how squarely the face
//!   meets the flow (`cos θ` to the power ½, as Kerner);
//! - **skin friction** along the face, with the ITTC 1957 line
//!   `Cf = 0.075 / (log₁₀ Re − 2)²`.
//!
//! `u` is the velocity of the hull at the piece relative to the water there
//! (the current, the orbits of the waves). Nothing here knows Bevy: the
//! caller asks the water and applies the forces.

use glam::Vec3;

use crate::GRAVITY;

/// Density of water, kg/m³.
pub const WATER_DENSITY: f32 = 1000.0;
/// Kinematic viscosity of water at 15 °C, m²/s.
pub const WATER_VISCOSITY: f32 = 1.14e-6;

/// The water at one corner of the hull.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CornerWater {
    /// How far the corner is above the surface (negative: under it), metres.
    pub above: f32,
    /// Velocity of the water there.
    pub velocity: Vec3,
}

/// How the water drags the hull.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullDrag {
    /// Pressure drag of the faces pushing into the water (about 1 for a
    /// blunt face).
    pub pressure: f32,
    /// Suction of the faces leaving the water, as a share of `pressure`.
    pub suction: f32,
    /// Multiplies the skin friction (1: a smooth hull).
    pub friction: f32,
    /// Length of the hull along the flow, for the Reynolds number, metres.
    pub length: f32,
}

impl Default for HullDrag {
    fn default() -> Self {
        Self { pressure: 1.0, suction: 0.5, friction: 1.0, length: 4.0 }
    }
}

/// A force and where it acts, world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HullForce {
    pub force: Vec3,
    pub at: Vec3,
}

/// What the water does to the hull this step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HullForces {
    /// The pressure of the still water, per wet piece.
    pub hydrostatic: Vec<HullForce>,
    /// Drag and friction, per wet piece.
    pub drag: Vec<HullForce>,
    /// Wet area, m².
    pub wet_area: f32,
    /// Total hull area, m².
    pub area: f32,
}

impl HullForces {
    /// The sum of the hydrostatic forces.
    pub fn lift(&self) -> Vec3 {
        self.hydrostatic.iter().fold(Vec3::ZERO, |sum, f| sum + f.force)
    }

    /// The share of the hull under the water, 0–1.
    pub fn wet_share(&self) -> f32 {
        if self.area > 0.0 { (self.wet_area / self.area).clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// A corner of a piece of a triangle: where it is, how far under the
/// surface, the water's velocity there.
#[derive(Clone, Copy, Debug)]
struct Corner {
    at: Vec3,
    above: f32,
    water: Vec3,
}

/// The part of a triangle under the surface: 0, 3 or 4 corners, in order.
fn under_water(corners: [Corner; 3]) -> ([Corner; 4], usize) {
    let mut out = [corners[0]; 4];
    let mut count = 0;
    for i in 0..3 {
        let a = corners[i];
        let b = corners[(i + 1) % 3];
        let a_in = a.above < 0.0;
        let b_in = b.above < 0.0;
        if a_in {
            out[count] = a;
            count += 1;
        }
        if a_in != b_in {
            // Where the edge crosses the surface.
            let t = a.above / (a.above - b.above);
            out[count] = Corner { at: a.at.lerp(b.at, t), above: 0.0, water: a.water.lerp(b.water, t) };
            count += 1;
        }
    }
    (out, count)
}

/// Skin friction coefficient at a Reynolds number (ITTC 1957).
pub fn friction_coefficient(reynolds: f32) -> f32 {
    let log = reynolds.max(1.0e3).log10();
    0.075 / (log - 2.0).powi(2)
}

/// The forces of the water on a hull. `positions` are the hull's corners in
/// world space, `triangles` index them with outward normals (counter
/// clockwise seen from outside), `water` is the water at each corner,
/// `velocity_at` the velocity of the hull at a world point.
pub fn hull_forces(positions: &[Vec3], triangles: &[[u32; 3]], water: &[CornerWater], velocity_at: impl Fn(Vec3) -> Vec3, drag: HullDrag) -> HullForces {
    let mut out = HullForces::default();
    let reynolds_length = drag.length.max(0.1);
    for triangle in triangles {
        let [a, b, c] = triangle.map(|i| i as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() || a >= water.len() || b >= water.len() || c >= water.len() {
            continue;
        }
        let cross = (positions[b] - positions[a]).cross(positions[c] - positions[a]);
        let double_area = cross.length();
        if double_area < 1e-9 {
            continue;
        }
        out.area += 0.5 * double_area;
        let normal = cross / double_area;
        let corner = |i: usize| Corner { at: positions[i], above: water[i].above, water: water[i].velocity };
        let (piece, count) = under_water([corner(a), corner(b), corner(c)]);
        // A fan over the piece: one triangle, or two for a quad.
        for k in 1..count.saturating_sub(1) {
            let (p0, p1, p2) = (piece[0], piece[k], piece[k + 1]);
            let area = 0.5 * (p1.at - p0.at).cross(p2.at - p0.at).length();
            if area < 1e-9 {
                continue;
            }
            out.wet_area += area;
            let center = (p0.at + p1.at + p2.at) / 3.0;
            let depth = -(p0.above + p1.above + p2.above) / 3.0;
            // The water presses on the face, against its outward normal.
            out.hydrostatic.push(HullForce { force: -normal * (WATER_DENSITY * GRAVITY * depth.max(0.0) * area), at: center });

            let water_velocity = (p0.water + p1.water + p2.water) / 3.0;
            let relative = velocity_at(center) - water_velocity;
            let speed = relative.length();
            if speed < 1e-4 {
                continue;
            }
            let cos_theta = relative.dot(normal) / speed;
            let dynamic = 0.5 * WATER_DENSITY * speed * speed * area;
            let mut force = Vec3::ZERO;
            if cos_theta > 0.0 {
                // The face pushes into the water.
                force -= normal * (drag.pressure * dynamic * cos_theta.sqrt());
            } else {
                // The face leaves the water: it is sucked back.
                force += normal * (drag.pressure * drag.suction * dynamic * (-cos_theta).sqrt());
            }
            let along = relative - normal * relative.dot(normal);
            let along_speed = along.length();
            if along_speed > 1e-4 {
                let reynolds = speed * reynolds_length / WATER_VISCOSITY;
                force -= along * (0.5 * WATER_DENSITY * friction_coefficient(reynolds) * drag.friction * area * along_speed);
            }
            out.drag.push(HullForce { force, at: center });
        }
    }
    out
}

/// The hull of a box of `size` centred on the origin: 8 corners and 12
/// triangles with outward normals.
pub fn box_hull(size: Vec3) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let h = size * 0.5;
    let corners = (0..8).map(|i| Vec3::new(if i & 1 == 0 { -h.x } else { h.x }, if i & 2 == 0 { -h.y } else { h.y }, if i & 4 == 0 { -h.z } else { h.z })).collect();
    // Corner i: bit 0 x, bit 1 y, bit 2 z.
    let triangles = vec![
        [0, 2, 3], [0, 3, 1], // bottom, -z
        [4, 5, 7], [4, 7, 6], // top, +z
        [0, 1, 5], [0, 5, 4], // -y
        [2, 6, 7], [2, 7, 3], // +y
        [0, 4, 6], [0, 6, 2], // -x
        [1, 3, 7], [1, 7, 5], // +x
    ];
    (corners, triangles)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn still(positions: &[Vec3], level: f32) -> Vec<CornerWater> {
        positions.iter().map(|p| CornerWater { above: p.z - level, velocity: Vec3::ZERO }).collect()
    }

    #[test]
    fn the_box_has_outward_normals() {
        let (corners, triangles) = box_hull(Vec3::new(2.0, 1.0, 0.5));
        for t in &triangles {
            let [a, b, c] = t.map(|i| corners[i as usize]);
            let normal = (b - a).cross(c - a);
            let center = (a + b + c) / 3.0;
            assert!(normal.dot(center) > 0.0, "{t:?}");
        }
    }

    #[test]
    fn a_half_sunk_box_is_lifted_by_the_water_it_displaces() {
        let (corners, triangles) = box_hull(Vec3::new(2.0, 1.0, 1.0));
        let forces = hull_forces(&corners, &triangles, &still(&corners, 0.0), |_| Vec3::ZERO, HullDrag::default());
        let lift = forces.lift();
        // Archimedes: 1 m³ of water under the surface.
        let expected = WATER_DENSITY * GRAVITY * 1.0;
        assert!((lift.z - expected).abs() < expected * 1e-3, "{lift}");
        assert!(lift.x.abs() < 1e-2 && lift.y.abs() < 1e-2, "{lift}");
        assert!((forces.wet_share() - 0.5).abs() < 1e-3, "{}", forces.wet_share());
        assert!(forces.drag.is_empty());
    }

    #[test]
    fn a_heeled_box_turns_back_upright() {
        // A wide flat box rolled 10° about its length: the water it pushes
        // aside moves to the low side and rights it.
        let (corners, triangles) = box_hull(Vec3::new(4.0, 2.0, 0.6));
        let roll = glam::Quat::from_rotation_x(10f32.to_radians());
        let world: Vec<Vec3> = corners.iter().map(|p| roll * *p).collect();
        let forces = hull_forces(&world, &triangles, &still(&world, 0.0), |_| Vec3::ZERO, HullDrag::default());
        let torque = forces.hydrostatic.iter().fold(Vec3::ZERO, |sum, f| sum + f.at.cross(f.force));
        assert!(torque.x < 0.0, "the torque turns it back: {torque}");
    }

    #[test]
    fn moving_through_the_water_is_resisted() {
        let (corners, triangles) = box_hull(Vec3::new(4.0, 1.5, 1.0));
        let forward = Vec3::new(2.0, 0.0, 0.0);
        let forces = hull_forces(&corners, &triangles, &still(&corners, 0.0), |_| forward, HullDrag::default());
        let total = forces.drag.iter().fold(Vec3::ZERO, |sum, f| sum + f.force);
        assert!(total.x < 0.0, "{total}");
        // The blunt bow alone: ½ ρ v² A with A = 1.5 × 0.5 m.
        assert!(-total.x > 0.5 * WATER_DENSITY * 4.0 * 0.75, "{total}");
        // A current carrying the box at its own speed drags nothing.
        let carried: Vec<CornerWater> = corners.iter().map(|p| CornerWater { above: p.z, velocity: forward }).collect();
        let none = hull_forces(&corners, &triangles, &carried, |_| forward, HullDrag::default());
        assert!(none.drag.is_empty());
    }

    #[test]
    fn friction_follows_the_ittc_line() {
        assert!((friction_coefficient(1.0e7) - 0.075 / 25.0).abs() < 1e-6);
        assert!(friction_coefficient(1.0e6) > friction_coefficient(1.0e8));
    }
}
