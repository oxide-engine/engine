//! Splines: paths and outlines drawn in the level (`docs/zones.md`).
//!
//! A [`Spline`] is a component: a list of points in the space of its entity,
//! joined by smooth or straight segments, open (a path: a river, a road) or
//! closed (an outline: the region of a zone, a lake). Who uses it reads the
//! curve with [`Spline::position`], or as a line of short straight pieces with
//! [`Spline::polyline`].
//!
//! A position on the curve is a number `t`: the whole part is the segment,
//! the fraction is how far along it (`1.5` is halfway between the second and
//! the third point). To move along it at an even speed, measure it first:
//! [`MeasuredSpline`] works in metres.
//!
//! [`EaseCurve`] is the other curve: how something goes from start to end over
//! time, to put in a component (`docs/curves.md`).

mod ease;
mod measure;

use bevy::prelude::*;

pub use ease::EaseCurve;
pub use measure::MeasuredSpline;
pub use oxide_curve;

/// Registers the spline types.
pub struct SplinePlugin;

impl Plugin for SplinePlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Spline>().register_type::<SplinePoint>().register_type::<Tangent>().register_type::<EaseCurve>();
    }
}

/// How the curve passes through a point.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[reflect(Default)]
pub enum Tangent {
    /// Smooth, with the direction worked out from the neighbours.
    #[default]
    Auto,
    /// A corner: straight towards both neighbours.
    Linear,
    /// Smooth, with the direction and the reach given by [`SplinePoint::tangent`].
    Free,
}

/// A point of a spline.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct SplinePoint {
    /// In the space of the entity.
    pub position: Vec3,
    pub mode: Tangent,
    /// For [`Tangent::Free`]: the direction the curve leaves the point in, as
    /// long as the pull it has (the curve arrives along the same line).
    pub tangent: Vec3,
    /// For who needs it (a river, a road): the width at this point, in metres.
    pub width: f32,
    /// For who needs it: the tilt around the curve at this point, in degrees.
    pub roll: f32,
}

impl Default for SplinePoint {
    fn default() -> Self {
        Self { position: Vec3::ZERO, mode: Tangent::Auto, tangent: Vec3::ZERO, width: 1.0, roll: 0.0 }
    }
}

impl SplinePoint {
    pub fn at(position: Vec3) -> Self {
        Self { position, ..default() }
    }
}

/// A path or an outline: points in the space of the entity.
#[derive(Component, Reflect, Clone, Debug, PartialEq, Default)]
#[reflect(Component, Default)]
#[require(Transform)]
pub struct Spline {
    pub points: Vec<SplinePoint>,
    /// The last point joins the first.
    pub closed: bool,
}

impl Spline {
    /// An open path through the positions.
    pub fn path(positions: impl IntoIterator<Item = Vec3>) -> Self {
        Self { points: positions.into_iter().map(SplinePoint::at).collect(), closed: false }
    }

    /// A closed outline through the positions.
    pub fn outline(positions: impl IntoIterator<Item = Vec3>) -> Self {
        Self { closed: true, ..Self::path(positions) }
    }

    /// A closed outline of `points` points on a circle in the ground plane.
    pub fn circle(radius: f32, points: usize) -> Self {
        let points = points.max(3);
        Self::outline((0..points).map(|i| {
            let angle = i as f32 / points as f32 * std::f32::consts::TAU;
            Vec3::new(angle.cos() * radius, angle.sin() * radius, 0.0)
        }))
    }

    /// How many segments join the points.
    pub fn segments(&self) -> usize {
        match self.points.len() {
            0 | 1 => 0,
            n if self.closed => n,
            n => n - 1,
        }
    }

    /// The point `offset` places after `index`, around the outline when closed.
    fn neighbour(&self, index: usize, offset: isize) -> Option<&SplinePoint> {
        let n = self.points.len() as isize;
        let i = index as isize + offset;
        if self.closed { self.points.get(i.rem_euclid(n) as usize) } else { usize::try_from(i).ok().and_then(|i| self.points.get(i)) }
    }

    /// The pull of the curve where it arrives at a point and where it leaves it.
    fn tangents(&self, index: usize) -> (Vec3, Vec3) {
        let point = self.points[index];
        let previous = self.neighbour(index, -1).map(|p| p.position);
        let next = self.neighbour(index, 1).map(|p| p.position);
        let towards_next = next.map(|next| next - point.position);
        let from_previous = previous.map(|previous| point.position - previous);
        match point.mode {
            Tangent::Free => (point.tangent, point.tangent),
            Tangent::Linear => (from_previous.unwrap_or_default(), towards_next.unwrap_or_default()),
            Tangent::Auto => {
                // Through the neighbours (Catmull-Rom); at the ends of a path,
                // straight towards the only one.
                let smooth = match (previous, next) {
                    (Some(previous), Some(next)) => (next - previous) * 0.5,
                    _ => towards_next.or(from_previous).unwrap_or_default(),
                };
                (smooth, smooth)
            }
        }
    }

    /// The two ends of a segment, with the pull at each.
    fn segment(&self, segment: usize) -> Option<(Vec3, Vec3, Vec3, Vec3)> {
        if segment >= self.segments() {
            return None;
        }
        let end = (segment + 1) % self.points.len();
        let (start_out, end_in) = (self.tangents(segment).1, self.tangents(end).0);
        Some((self.points[segment].position, start_out, self.points[end].position, end_in))
    }

    fn split(&self, t: f32) -> (usize, f32) {
        let segments = self.segments();
        if segments == 0 {
            return (0, 0.0);
        }
        let t = if self.closed { t.rem_euclid(segments as f32) } else { t.clamp(0.0, segments as f32) };
        let segment = (t.floor() as usize).min(segments - 1);
        (segment, t - segment as f32)
    }

    /// Where the curve is at `t`, in the space of the entity. A path stops at
    /// its ends; an outline goes round.
    pub fn position(&self, t: f32) -> Vec3 {
        let (segment, u) = self.split(t);
        let Some((p0, m0, p1, m1)) = self.segment(segment) else {
            return self.points.first().map_or(Vec3::ZERO, |p| p.position);
        };
        let (u2, u3) = (u * u, u * u * u);
        p0 * (2.0 * u3 - 3.0 * u2 + 1.0) + m0 * (u3 - 2.0 * u2 + u) + p1 * (-2.0 * u3 + 3.0 * u2) + m1 * (u3 - u2)
    }

    /// The direction the curve goes in at `t` (not normalised: zero where the
    /// curve stands still).
    pub fn velocity(&self, t: f32) -> Vec3 {
        let (segment, u) = self.split(t);
        let Some((p0, m0, p1, m1)) = self.segment(segment) else { return Vec3::ZERO };
        let u2 = u * u;
        p0 * (6.0 * u2 - 6.0 * u) + m0 * (3.0 * u2 - 4.0 * u + 1.0) + p1 * (-6.0 * u2 + 6.0 * u) + m1 * (3.0 * u2 - 2.0 * u)
    }

    /// Width and roll at `t`, between those of the two points of the segment.
    pub fn width_and_roll(&self, t: f32) -> (f32, f32) {
        let (segment, u) = self.split(t);
        let Some(start) = self.points.get(segment) else { return (0.0, 0.0) };
        let end = self.neighbour(segment, 1).unwrap_or(start);
        (start.width + (end.width - start.width) * u, start.roll + (end.roll - start.roll) * u)
    }

    /// The curve as straight pieces, `steps` per segment, in the space of the
    /// entity. An outline does not repeat its first point at the end.
    pub fn polyline(&self, steps: usize) -> Vec<Vec3> {
        let segments = self.segments();
        if segments == 0 {
            return self.points.iter().map(|p| p.position).collect();
        }
        let steps = steps.max(1);
        let mut line = Vec::with_capacity(segments * steps + 1);
        for segment in 0..segments {
            // A straight segment needs no pieces in between.
            let straight = self.points[segment].mode == Tangent::Linear && self.neighbour(segment, 1).is_some_and(|p| p.mode == Tangent::Linear);
            let pieces = if straight { 1 } else { steps };
            for step in 0..pieces {
                line.push(self.position(segment as f32 + step as f32 / pieces as f32));
            }
        }
        if !self.closed {
            line.push(self.points[self.points.len() - 1].position);
        }
        line
    }

    /// The length of the curve, measured on its [`Self::polyline`].
    pub fn length(&self, steps: usize) -> f32 {
        let line = self.polyline(steps);
        let open: f32 = line.windows(2).map(|pair| pair[0].distance(pair[1])).sum();
        match (self.closed, line.first(), line.last()) {
            (true, Some(first), Some(last)) => open + last.distance(*first),
            _ => open,
        }
    }

    /// The `t` of the place on the curve nearest to `point` (in the space of
    /// the entity), and how far it is.
    pub fn nearest(&self, point: Vec3, steps: usize) -> Option<(f32, f32)> {
        let segments = self.segments();
        if segments == 0 {
            return self.points.first().map(|p| (0.0, p.position.distance(point)));
        }
        let steps = steps.max(1);
        let mut best: Option<(f32, f32)> = None;
        for piece in 0..segments * steps {
            let (t0, t1) = (piece as f32 / steps as f32, (piece + 1) as f32 / steps as f32);
            let (a, b) = (self.position(t0), if !self.closed && piece + 1 == segments * steps { self.points[self.points.len() - 1].position } else { self.position(t1) });
            let along = b - a;
            let u = if along.length_squared() > 0.0 { ((point - a).dot(along) / along.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
            let distance = (a + along * u).distance(point);
            if best.is_none_or(|(_, nearest)| distance < nearest) {
                best = Some((t0 + (t1 - t0) * u, distance));
            }
        }
        best
    }

    /// Adds a point on the curve at `t`, between the two it falls between, and
    /// gives its index. The shape of the curve stays close to what it was.
    pub fn insert(&mut self, t: f32) -> Option<usize> {
        if self.segments() == 0 {
            return None;
        }
        let (segment, _) = self.split(t);
        let (width, roll) = self.width_and_roll(t);
        let point = SplinePoint { position: self.position(t), width, roll, ..default() };
        self.points.insert(segment + 1, point);
        Some(segment + 1)
    }
}

/// Whether a point of the ground is inside an outline (its `.xy`; `.z` is
/// not looked at). An outline that crosses itself counts as inside where it
/// goes round an odd number of times.
pub fn inside(outline: &[Vec2], point: Vec2) -> bool {
    let mut inside = false;
    let mut previous = match outline.last() {
        Some(last) => *last,
        None => return false,
    };
    for &current in outline {
        if (current.y > point.y) != (previous.y > point.y) {
            let x = previous.x + (point.y - previous.y) / (current.y - previous.y) * (current.x - previous.x);
            if point.x < x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

/// How far a point of the ground is from an outline.
pub fn distance_to_outline(outline: &[Vec2], point: Vec2) -> f32 {
    let Some(mut previous) = outline.last().copied() else { return f32::INFINITY };
    let mut nearest = f32::INFINITY;
    for &current in outline {
        let along = current - previous;
        let u = if along.length_squared() > 0.0 { ((point - previous).dot(along) / along.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
        nearest = nearest.min((previous + along * u).distance(point));
        previous = current;
    }
    nearest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square() -> Spline {
        let mut spline = Spline::outline([Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0), Vec3::new(10.0, 10.0, 0.0), Vec3::new(0.0, 10.0, 0.0)]);
        for point in &mut spline.points {
            point.mode = Tangent::Linear;
        }
        spline
    }

    #[test]
    fn the_curve_passes_through_its_points() {
        let path = Spline::path([Vec3::ZERO, Vec3::new(5.0, 3.0, 1.0), Vec3::new(10.0, 0.0, 2.0)]);
        assert_eq!(path.segments(), 2);
        for (index, point) in path.points.iter().enumerate() {
            assert!(path.position(index as f32).distance(point.position) < 1e-5);
        }
        // A path stops at its ends.
        assert_eq!(path.position(-3.0), path.position(0.0));
        assert!(path.position(99.0).distance(Vec3::new(10.0, 0.0, 2.0)) < 1e-5);
        assert_eq!(Spline::default().segments(), 0);
        assert_eq!(Spline::path([Vec3::X]).position(0.5), Vec3::X);
    }

    #[test]
    fn an_outline_goes_round() {
        let square = square();
        assert_eq!(square.segments(), 4);
        assert!(square.position(3.5).distance(Vec3::new(0.0, 5.0, 0.0)) < 1e-5, "the last segment joins the first point");
        assert!(square.position(4.5).distance(square.position(0.5)) < 1e-5);
        assert!((square.length(8) - 40.0).abs() < 1e-4);
        assert_eq!(square.polyline(8).len(), 4, "straight segments are one piece each, and the first point is not repeated");
    }

    #[test]
    fn linear_points_make_straight_segments_and_auto_points_smooth_ones() {
        let square = square();
        assert!(square.position(0.25).distance(Vec3::new(2.5, 0.0, 0.0)) < 1e-5);
        let mut round = square.clone();
        for point in &mut round.points {
            point.mode = Tangent::Auto;
        }
        // The smooth outline bulges out of the square between its corners.
        assert!(round.position(0.5).y < -0.5, "{}", round.position(0.5));
        // The curve leaves a smooth point in the direction it arrived.
        let before = round.velocity(0.999).normalize();
        let after = round.velocity(1.001).normalize();
        assert!(before.dot(after) > 0.999);
    }

    #[test]
    fn a_free_point_follows_its_tangent() {
        let mut path = Spline::path([Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0)]);
        path.points[0].mode = Tangent::Free;
        path.points[0].tangent = Vec3::new(0.0, 20.0, 0.0);
        assert!(path.velocity(0.0).normalize().distance(Vec3::Y) < 1e-5);
        assert!(path.position(0.3).y > 1.0);
    }

    #[test]
    fn a_circle_of_points_is_close_to_a_circle() {
        let circle = Spline::circle(10.0, 8);
        for step in 0..64 {
            let radius = circle.position(step as f32 / 8.0).length();
            assert!((radius - 10.0).abs() < 0.2, "{radius}");
        }
        assert!((circle.length(16) - std::f32::consts::TAU * 10.0).abs() < 0.5);
    }

    #[test]
    fn the_nearest_place_on_the_curve() {
        let square = square();
        let (t, distance) = square.nearest(Vec3::new(5.0, -3.0, 0.0), 4).unwrap();
        assert!((t - 0.5).abs() < 1e-4 && (distance - 3.0).abs() < 1e-4);
        let (t, _) = square.nearest(Vec3::new(-1.0, 5.0, 0.0), 4).unwrap();
        assert!((t - 3.5).abs() < 1e-4, "{t}");
        assert!(Spline::default().nearest(Vec3::ZERO, 4).is_none());
    }

    #[test]
    fn inserting_a_point_keeps_the_curve() {
        let mut path = Spline::path([Vec3::ZERO, Vec3::new(5.0, 3.0, 0.0), Vec3::new(10.0, 0.0, 0.0)]);
        path.points[1].width = 4.0;
        let at = path.position(0.5);
        assert_eq!(path.insert(0.5), Some(1));
        assert_eq!(path.points.len(), 4);
        assert!(path.points[1].position.distance(at) < 1e-5);
        assert!((path.points[1].width - 2.5).abs() < 1e-5, "between the widths of its neighbours");
        assert!(Spline::path([Vec3::ZERO]).insert(0.0).is_none());
    }

    #[test]
    fn inside_and_distance_on_the_ground() {
        let outline: Vec<Vec2> = square().polyline(4).iter().map(|p| p.truncate()).collect();
        assert!(inside(&outline, Vec2::new(5.0, 5.0)));
        assert!(!inside(&outline, Vec2::new(-1.0, 5.0)) && !inside(&outline, Vec2::new(5.0, 11.0)));
        assert!((distance_to_outline(&outline, Vec2::new(5.0, 2.0)) - 2.0).abs() < 1e-5);
        assert!((distance_to_outline(&outline, Vec2::new(13.0, 14.0)) - 5.0).abs() < 1e-5);
        // A concave outline: the notch is outside.
        let l = [Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 4.0), Vec2::new(4.0, 4.0), Vec2::new(4.0, 10.0), Vec2::new(0.0, 10.0)];
        assert!(inside(&l, Vec2::new(2.0, 8.0)) && inside(&l, Vec2::new(8.0, 2.0)));
        assert!(!inside(&l, Vec2::new(8.0, 8.0)));
        assert!(!inside(&[], Vec2::ZERO));
    }
}
