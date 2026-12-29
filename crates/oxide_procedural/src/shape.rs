//! Where: the rectangle that is worked out, and the shapes on the ground that nodes make and ask.

use std::sync::Arc;

use glam::{Vec2, Vec3, Vec3Swizzles};

/// A rectangle of the world, from `min` up to `max`, which is not in it: cells side by side have
/// each point once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub min: Vec2,
    pub max: Vec2,
}

impl Area {
    pub fn new(min: Vec2, max: Vec2) -> Self {
        Self { min, max }
    }

    pub fn grown(self, by: f32) -> Self {
        Self { min: self.min - by, max: self.max + by }
    }

    pub fn has(&self, at: Vec2) -> bool {
        at.cmpge(self.min).all() && at.cmplt(self.max).all()
    }

    pub fn size(&self) -> Vec2 {
        self.max - self.min
    }
}

/// A line in the world: a road, a river, a fence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    points: Vec<Vec3>,
    /// How far along the line each point is, in metres on the ground.
    along: Vec<f32>,
}

impl Path {
    /// The points in order; a line that closes ends where it begins.
    pub fn new(points: Vec<Vec3>) -> Self {
        let mut far = 0.0;
        let steps = points.windows(2).map(|pair| {
            far += pair[0].xy().distance(pair[1].xy());
            far
        });
        let along = std::iter::once(0.0).take(points.len()).chain(steps).collect();
        Self { points, along }
    }

    pub fn length(&self) -> f32 {
        self.along.last().copied().unwrap_or_default()
    }

    /// The rectangle around it.
    pub fn bounds(&self) -> Area {
        let points = || self.points.iter().map(|point| point.xy());
        Area { min: points().fold(Vec2::INFINITY, Vec2::min), max: points().fold(Vec2::NEG_INFINITY, Vec2::max) }
    }

    pub fn is_closed(&self) -> bool {
        self.points.len() > 3 && self.points[0].distance(self.points[self.points.len() - 1]) < 0.01
    }

    /// Where it is after some metres, and which way it goes there.
    pub fn at(&self, metres: f32) -> Option<(Vec3, Vec2)> {
        let next = self.along.partition_point(|far| *far < metres).clamp(1, self.points.len().max(2) - 1);
        let (from, to) = (*self.points.get(next - 1)?, *self.points.get(next)?);
        let (start, end) = (self.along[next - 1], self.along[next]);
        let part = if end > start { ((metres - start) / (end - start)).clamp(0.0, 1.0) } else { 0.0 };
        Some((from.lerp(to, part), (to - from).xy().normalize_or(Vec2::X)))
    }

    /// Metres from the line, on the ground.
    fn distance(&self, at: Vec2) -> f32 {
        let sides = self.points.windows(2).map(|pair| to_side(at, pair[0].xy(), pair[1].xy()));
        sides.fold(f32::INFINITY, f32::min).sqrt()
    }

    fn surrounds(&self, at: Vec2) -> bool {
        let crossed = self.points.windows(2).filter(|pair| {
            let (a, b) = (pair[0].xy(), pair[1].xy());
            (a.y > at.y) != (b.y > at.y) && at.x < a.x + (at.y - a.y) / (b.y - a.y) * (b.x - a.x)
        });
        crossed.count() % 2 == 1
    }
}

/// The square of the distance from a stretch of a line.
fn to_side(at: Vec2, from: Vec2, to: Vec2) -> f32 {
    let side = to - from;
    let part = ((at - from).dot(side) / side.length_squared().max(1e-12)).clamp(0.0, 1.0);
    at.distance_squared(from + side * part)
}

/// A piece of the ground.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Everywhere,
    Circle { center: Vec2, radius: f32 },
    /// A rectangle that is turned, in radians.
    Rect { center: Vec2, half: Vec2, turn: f32 },
    /// What is within `width` metres from a line, both sides together.
    Along { path: Arc<Path>, width: f32 },
    /// What a line that closes has inside.
    Within(Arc<Path>),
    /// In one or the other.
    Either(Arc<Shape>, Arc<Shape>),
    /// In the first and not in the second.
    Without(Arc<Shape>, Arc<Shape>),
}

impl Shape {
    /// Metres from its edge: less than zero inside.
    pub fn distance(&self, at: Vec2) -> f32 {
        match self {
            Self::Everywhere => f32::NEG_INFINITY,
            Self::Circle { center, radius } => at.distance(*center) - radius,
            Self::Rect { center, half, turn } => {
                let out = Vec2::from_angle(-turn).rotate(at - *center).abs() - *half;
                out.max(Vec2::ZERO).length() + out.max_element().min(0.0)
            }
            Self::Along { path, width } => path.distance(at) - width / 2.0,
            Self::Within(path) => path.distance(at) * if path.surrounds(at) { -1.0 } else { 1.0 },
            Self::Either(a, b) => a.distance(at).min(b.distance(at)),
            Self::Without(a, b) => a.distance(at).max(-b.distance(at)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(points: &[(f32, f32)]) -> Arc<Path> {
        Arc::new(Path::new(points.iter().map(|(x, y)| Vec3::new(*x, *y, 0.0)).collect()))
    }

    #[test]
    fn distances_from_the_edges() {
        let near = |shape: &Shape, x: f32, y: f32, metres: f32| {
            let distance = shape.distance(Vec2::new(x, y));
            assert!((distance - metres).abs() < 1e-4, "{shape:?} at {x}, {y}: {distance}");
        };
        let circle = Shape::Circle { center: Vec2::new(10.0, 0.0), radius: 4.0 };
        near(&circle, 10.0, 0.0, -4.0);
        near(&circle, 20.0, 0.0, 6.0);
        let rect = Shape::Rect { center: Vec2::ZERO, half: Vec2::new(4.0, 1.0), turn: std::f32::consts::FRAC_PI_2 };
        near(&rect, 0.0, 3.0, -1.0);
        near(&rect, 3.0, 0.0, 2.0);
        let road = Shape::Along { path: line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]), width: 4.0 };
        near(&road, 5.0, 1.0, -1.0);
        near(&road, 13.0, 5.0, 1.0);
        let field = line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
        assert!(field.is_closed());
        let field = Shape::Within(field);
        near(&field, 5.0, 2.0, -2.0);
        near(&field, 5.0, -2.0, 2.0);
        near(&Shape::Without(Arc::new(field.clone()), Arc::new(road)), 9.0, 5.0, 1.0);
        near(&Shape::Either(Arc::new(field), Arc::new(circle)), 11.0, 0.0, -3.0);
    }

    #[test]
    fn a_line_is_walked_by_metres() {
        let path = line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
        assert_eq!(path.length(), 15.0);
        assert_eq!(path.bounds(), Area::new(Vec2::ZERO, Vec2::new(10.0, 5.0)));
        assert_eq!(path.at(0.0), Some((Vec3::ZERO, Vec2::X)));
        assert_eq!(path.at(12.0), Some((Vec3::new(10.0, 2.0, 0.0), Vec2::Y)));
        assert_eq!(path.at(99.0).unwrap().0, Vec3::new(10.0, 5.0, 0.0));
        assert_eq!(Path::default().at(1.0), None);
    }
}
