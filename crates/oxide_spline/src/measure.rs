//! A spline measured in metres: from a distance along the curve to its `t`.
//!
//! `t` advances one segment at a time, so moving it evenly goes faster where
//! the points are far apart. Whoever travels along a spline works in distance.

use bevy::math::Affine3A;
use bevy::prelude::*;

use crate::Spline;

/// Pieces per segment a curve is measured with.
const STEPS: usize = 48;

/// A spline in the world with its length at many places of the curve. Build it
/// once and again when the spline or its transform changes
/// ([`MeasuredSpline::is_of`]).
#[derive(Clone, Debug, PartialEq)]
pub struct MeasuredSpline {
    spline: Spline,
    place: Affine3A,
    /// The distance from the start at `t = index / STEPS`.
    reached: Vec<f32>,
}

impl MeasuredSpline {
    pub fn new(spline: &Spline, place: Affine3A) -> Self {
        let pieces = spline.segments() * STEPS;
        let mut reached = Vec::with_capacity(pieces + 1);
        let mut total = 0.0;
        let mut previous = place.transform_point3(spline.position(0.0));
        reached.push(0.0);
        for piece in 1..=pieces {
            let here = place.transform_point3(spline.position(piece as f32 / STEPS as f32));
            total += previous.distance(here);
            reached.push(total);
            previous = here;
        }
        Self { spline: spline.clone(), place, reached }
    }

    /// Whether it still measures this spline in this place.
    pub fn is_of(&self, spline: &Spline, place: &Affine3A) -> bool {
        self.place == *place && self.spline == *spline
    }

    /// In metres of the world.
    pub fn length(&self) -> f32 {
        self.reached.last().copied().unwrap_or(0.0)
    }

    pub fn is_closed(&self) -> bool {
        self.spline.closed && self.spline.segments() > 0
    }

    /// The distance inside the curve: an outline goes round, a path stops at its ends.
    pub fn wrap(&self, distance: f32) -> f32 {
        let length = self.length();
        if !distance.is_finite() || length <= 0.0 {
            0.0
        } else if self.is_closed() {
            distance.rem_euclid(length)
        } else {
            distance.clamp(0.0, length)
        }
    }

    /// The `t` of the spline at a distance from its start.
    pub fn t_at(&self, distance: f32) -> f32 {
        let distance = self.wrap(distance);
        // The first place farther than the distance: it lies in the piece before.
        let after = self.reached.partition_point(|reached| *reached <= distance);
        if after == 0 {
            return 0.0;
        }
        let piece = after - 1;
        let Some(end) = self.reached.get(after) else { return piece as f32 / STEPS as f32 };
        let start = self.reached[piece];
        let stretch = end - start;
        if stretch <= 0.0 {
            return piece as f32 / STEPS as f32;
        }
        // Inside a piece the curve speeds up or slows down: `t` follows a
        // smooth line that leaves and arrives at the right speed.
        let u = (distance - start) / stretch;
        let slope = |t: f32| {
            let speed = self.place.transform_vector3(self.spline.velocity(t)).length() / STEPS as f32;
            // Up to 3 it cannot go back.
            if speed * 3.0 > stretch { stretch / speed } else { 3.0 }
        };
        // Just inside the piece: at a corner the two sides differ.
        let (t0, t1) = (piece as f32 / STEPS as f32, after as f32 / STEPS as f32);
        let inside = 1e-3 / STEPS as f32;
        let (leaves, arrives) = (slope(t0 + inside), slope(t1 - inside));
        let (u2, u3) = (u * u, u * u * u);
        let along = leaves * (u3 - 2.0 * u2 + u) + (3.0 * u2 - 2.0 * u3) + arrives * (u3 - u2);
        (piece as f32 + along.clamp(0.0, 1.0)) / STEPS as f32
    }

    /// The distance from the start of the place at `t` (whole numbers are the points).
    pub fn distance_at(&self, t: f32) -> f32 {
        let place = (t * STEPS as f32).clamp(0.0, (self.reached.len() - 1) as f32);
        let piece = place.floor() as usize;
        let start = self.reached[piece];
        let end = self.reached.get(piece + 1).copied().unwrap_or(start);
        start + (end - start) * place.fract()
    }

    /// Where the curve is, in the world. Past the ends of a path it goes on
    /// straight, so looking ahead from close to the end still has a direction.
    pub fn position(&self, distance: f32) -> Vec3 {
        let inside = self.wrap(distance);
        let at = self.world_position(inside);
        if self.is_closed() || !distance.is_finite() || self.length() <= 0.0 {
            return at;
        }
        at + self.direction(inside) * (distance - inside)
    }

    fn world_position(&self, distance: f32) -> Vec3 {
        // The end of a path, not the start `position` would come back to when closed.
        self.place.transform_point3(self.spline.position(self.t_at(distance)))
    }

    /// Which way the curve goes, in the world (length 1; zero when the spline
    /// is a single place).
    pub fn direction(&self, distance: f32) -> Vec3 {
        let length = self.length();
        if length <= 0.0 {
            return Vec3::ZERO;
        }
        // Over a short stretch, not from the derivative: that is zero where
        // two points sit on each other.
        let reach = (length * 1e-3).clamp(1e-3, 0.05).min(length * 0.5);
        let distance = self.wrap(distance);
        let (from, to) = if self.is_closed() {
            (distance - reach, distance + reach)
        } else {
            ((distance - reach).max(0.0), (distance + reach).min(length))
        };
        (self.world_position(to) - self.world_position(from)).normalize_or_zero()
    }

    /// The tilt around the curve, in degrees: it eases from point to point, so
    /// the tilt does not start or stop turning all at once.
    pub fn roll(&self, distance: f32) -> f32 {
        let t = self.t_at(distance);
        let segments = self.spline.segments();
        if segments == 0 {
            return self.spline.points.first().map_or(0.0, |point| point.roll);
        }
        let segment = (t.floor() as usize).min(segments - 1);
        let u = (t - segment as f32).clamp(0.0, 1.0);
        let (start, end) = (self.spline.points[segment].roll, self.spline.points[(segment + 1) % self.spline.points.len()].roll);
        start + (end - start) * u * u * (3.0 - 2.0 * u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(spline: &Spline) -> MeasuredSpline {
        MeasuredSpline::new(spline, Affine3A::IDENTITY)
    }

    #[test]
    fn equal_distances_are_equal_steps_in_space() {
        // Points close together and then far apart.
        let path = Spline::path([Vec3::ZERO, Vec3::new(1.0, 0.5, 0.0), Vec3::new(2.0, 0.0, 0.0), Vec3::new(40.0, 10.0, 5.0), Vec3::new(41.0, 12.0, 5.0)]);
        let mut round = Spline::outline(path.points.iter().map(|point| point.position));
        round.points[2].mode = crate::Tangent::Linear;
        for spline in [path, round] {
            let measured = measured(&spline);
            let step = measured.length() / 2000.0;
            let mut off = 0;
            for index in 0..2000 {
                let moved = measured.position(index as f32 * step).distance(measured.position((index + 1) as f32 * step));
                // Across a corner the straight line is shorter than the way.
                assert!(moved < step * 1.03, "step {index}: {moved} instead of {step}");
                off += usize::from((moved - step).abs() > step * 0.03);
            }
            assert!(off < 10, "{off} steps out of 2000 are shorter");
        }
    }

    #[test]
    fn distance_and_t_agree() {
        let path = Spline::path([Vec3::ZERO, Vec3::new(3.0, 0.0, 0.0), Vec3::new(9.0, 0.0, 0.0)]);
        let measured = measured(&path);
        for t in [0.0, 0.4, 1.0, 1.37, 2.0] {
            assert!((measured.t_at(measured.distance_at(t)) - t).abs() < 1e-3, "{t}");
        }
        assert!((measured.distance_at(1.0) - 3.0).abs() < 0.05, "the distance of a point");
    }

    #[test]
    fn the_transform_of_the_spline_counts() {
        let path = Spline::path([Vec3::ZERO, Vec3::X]);
        let place = Affine3A::from_scale_rotation_translation(Vec3::splat(3.0), Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::new(5.0, 0.0, 0.0));
        let measured = MeasuredSpline::new(&path, place);
        assert!((measured.length() - 3.0).abs() < 1e-4);
        assert!(measured.position(3.0).distance(Vec3::new(5.0, 3.0, 0.0)) < 1e-4);
        assert!(measured.is_of(&path, &place) && !measured.is_of(&path, &Affine3A::IDENTITY));
    }

    #[test]
    fn a_closed_curve_has_no_seam_and_a_path_goes_on_straight() {
        let circle = measured(&Spline::circle(10.0, 8));
        let length = circle.length();
        assert!(circle.position(length - 0.01).distance(circle.position(length + 0.01)) < 0.03);
        assert!(circle.direction(length - 0.01).dot(circle.direction(0.01)) > 0.999);
        let path = measured(&Spline::path([Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0)]));
        assert!(path.position(12.0).distance(Vec3::new(12.0, 0.0, 0.0)) < 1e-3);
        assert!(path.position(-2.0).distance(Vec3::new(-2.0, 0.0, 0.0)) < 1e-3);
    }

    #[test]
    fn degenerate_splines_do_not_break() {
        let same = Spline::path([Vec3::ONE, Vec3::ONE, Vec3::ONE]);
        let mut folded = Spline::path([Vec3::ZERO, Vec3::ZERO, Vec3::X, Vec3::X]);
        folded.points[1].mode = crate::Tangent::Linear;
        for spline in [Spline::default(), Spline::path([Vec3::ONE]), same, folded, Spline { closed: true, ..default() }, Spline::outline([Vec3::ONE])] {
            let measured = measured(&spline);
            for distance in [0.0, 0.5, 100.0, -3.0, f32::NAN, f32::INFINITY] {
                assert!(measured.position(distance).is_finite() && measured.direction(distance).is_finite() && measured.roll(distance).is_finite(), "{spline:?} at {distance}");
            }
        }
    }

    #[test]
    fn the_roll_eases_between_the_points() {
        let mut path = Spline::path([Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0), Vec3::new(20.0, 0.0, 0.0)]);
        path.points[1].roll = 20.0;
        let measured = measured(&path);
        assert!((measured.roll(measured.distance_at(1.0)) - 20.0).abs() < 0.1);
        assert!((measured.roll(measured.distance_at(0.5)) - 10.0).abs() < 0.2);
        assert!(measured.roll(0.0).abs() < 1e-4 && measured.roll(20.0).abs() < 0.1);
    }
}
