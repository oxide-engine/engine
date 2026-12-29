//! Points, and the choices about them that are the same wherever the work begins.

use glam::{IVec2, Quat, Vec2, Vec3, Vec3Swizzles};

use crate::shape::Area;

/// A place found by a graph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
    /// Which way the ground faces there.
    pub normal: Vec3,
    /// What every random choice about it comes from. No two points of a graph have the same.
    pub seed: u64,
}

impl Point {
    pub fn new(position: Vec3, seed: u64) -> Self {
        Self { position, rotation: Quat::IDENTITY, scale: Vec3::ONE, normal: Vec3::Z, seed }
    }

    /// Degrees from the flat.
    pub fn slope(&self) -> f32 {
        self.normal.z.clamp(-1.0, 1.0).acos().to_degrees()
    }
}

/// A number that depends on two others, and looks like chance.
pub(crate) fn mix(a: u64, b: u64) -> u64 {
    let mut h = (a ^ b.wrapping_mul(0xff51_afd7_ed55_8ccd)).wrapping_add(0x9e37_79b9_7f4a_7c15);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

fn at_square(square: IVec2, seed: u64) -> u64 {
    mix(seed, u64::from(square.x as u32) << 32 | u64::from(square.y as u32))
}

/// From 0 up to 1, which it never is.
pub(crate) fn unit(chance: u64) -> f32 {
    (chance >> 40) as f32 / (1u64 << 24) as f32
}

/// The numbers of chance of one point in one node.
pub(crate) struct Chance(u64);

impl Chance {
    pub fn new(point: &Point, node: u64) -> Self {
        Self(mix(point.seed, node))
    }

    pub fn next(&mut self) -> f32 {
        self.0 = mix(self.0, 1);
        unit(self.0)
    }

    pub fn between(&mut self, from: f32, to: f32) -> f32 {
        from + (to - from) * self.next()
    }
}

/// How many times the points that lost to a neighbour are looked at again: each time fills the
/// holes that the one before left.
const ROUNDS: usize = 3;
/// Whether a point stays depends on those within as many times the distance: at each round on
/// the neighbours, and on theirs.
pub(crate) const REACH: f32 = 2.0 * ROUNDS as f32;
/// The side of the squares of [`scattered`], in distances between the points.
const SQUARE: f32 = 0.7;

/// How many squares [`scattered`] looks at.
pub(crate) fn squares(area: Area, spacing: f32) -> f32 {
    let sides = area.grown(REACH * spacing).size() / (SQUARE * spacing);
    sides.x * sides.y
}

/// Points at least `spacing` metres from each other, everywhere on the plane: those in `area`,
/// each with its own seed.
pub(crate) fn scattered(area: Area, spacing: f32, seed: u64) -> Vec<(Vec2, u64)> {
    let side = SQUARE * spacing;
    let wide = area.grown(REACH * spacing);
    let (low, high) = ((wide.min / side).floor().as_ivec2(), (wide.max / side).floor().as_ivec2());
    let count = high - low + 1;
    let all: Vec<(Vec2, u64)> = (0..count.x * count.y)
        .map(|index| {
            let square = low + IVec2::new(index % count.x, index / count.x);
            let own = at_square(square, seed);
            ((square.as_vec2() + Vec2::new(unit(mix(own, 1)), unit(mix(own, 2)))) * side, own)
        })
        .collect();
    let near = |index: usize| {
        let (x, y) = (index as i32 % count.x, index as i32 / count.x);
        let all = &all;
        let rows = (y - 2).max(0)..=(y + 2).min(count.y - 1);
        rows.flat_map(move |v| ((x - 2).max(0)..=(x + 2).min(count.x - 1)).map(move |u| (v * count.x + u) as usize))
            .filter(move |other| *other != index && all[*other].0.distance_squared(all[index].0) < spacing * spacing)
    };
    let kept = choose(all.len(), |index| all[index].1, near);
    all.iter().zip(kept).filter(|((at, _), kept)| *kept && area.has(*at)).map(|(point, _)| *point).collect()
}

/// Which of the points stay, when two that are `near` each other may not: the one that counts
/// more does, and those that lost only to points that went away have another chance.
fn choose<K: Ord, N: Iterator<Item = usize>>(count: usize, counts: impl Fn(usize) -> K, near: impl Fn(usize) -> N) -> Vec<bool> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Waits,
        Stays,
        Goes,
    }
    let mut state = vec![State::Waits; count];
    for _ in 0..ROUNDS {
        let wins = |index: usize| near(index).all(|other| state[other] != State::Waits || counts(other) < counts(index));
        let chosen: Vec<usize> = (0..count).filter(|&index| state[index] == State::Waits && wins(index)).collect();
        for index in chosen {
            state[index] = State::Stays;
            near(index).for_each(|other| state[other] = State::Goes);
        }
    }
    state.into_iter().map(|state| state == State::Stays).collect()
}

/// Which points stay when no two may be nearer than `distance`: the larger first.
pub(crate) fn spaced(points: &[Point], distance: f32) -> Vec<bool> {
    let near = Near::new(points, distance);
    let counts = |index: usize| ((points[index].scale.z * 1024.0) as i64, points[index].seed);
    choose(points.len(), counts, |index| near.of(points, points[index].position.xy()).filter(move |other| *other != index))
}

/// Finds the points around a place.
pub(crate) struct Near {
    low: Vec2,
    side: f32,
    count: IVec2,
    /// Where the points of each square begin in `order`.
    first: Vec<u32>,
    order: Vec<u32>,
    distance: f32,
}

impl Near {
    pub fn new(points: &[Point], distance: f32) -> Self {
        let low = points.iter().fold(Vec2::INFINITY, |low, point| low.min(point.position.xy()));
        let high = points.iter().fold(Vec2::NEG_INFINITY, |high, point| high.max(point.position.xy()));
        let size = (high - low).max(Vec2::ZERO);
        // No more squares than points, about: a few of them far apart do not need more.
        let side = distance.max(0.01).max((size.x * size.y / points.len().max(1) as f32).sqrt()).max(size.max_element() / 4096.0);
        let count = if points.is_empty() { IVec2::ZERO } else { (size / side).as_ivec2() + 1 };
        let mut near = Self { low, side, count, first: vec![0; (count.x * count.y) as usize + 1], order: vec![0; points.len()], distance };
        let squares: Vec<usize> = points.iter().map(|point| near.square(point.position.xy())).collect();
        squares.iter().for_each(|square| near.first[*square + 1] += 1);
        for index in 1..near.first.len() {
            near.first[index] += near.first[index - 1];
        }
        let mut next = near.first.clone();
        for (index, square) in squares.into_iter().enumerate() {
            near.order[next[square] as usize] = index as u32;
            next[square] += 1;
        }
        near
    }

    fn square(&self, at: Vec2) -> usize {
        let square = ((at - self.low) / self.side).as_ivec2().clamp(IVec2::ZERO, self.count - 1);
        (square.y * self.count.x + square.x) as usize
    }

    /// The points nearer than the distance.
    pub fn of<'a>(&'a self, points: &'a [Point], at: Vec2) -> impl Iterator<Item = usize> + use<'a> {
        let low = (((at - self.distance - self.low) / self.side).floor().as_ivec2()).max(IVec2::ZERO);
        let high = (((at + self.distance - self.low) / self.side).floor().as_ivec2()).min(self.count - 1);
        let squares = (low.y..=high.y).flat_map(move |y| (low.x..=high.x).map(move |x| (y * self.count.x + x) as usize));
        squares
            .flat_map(|square| &self.order[self.first[square] as usize..self.first[square + 1] as usize])
            .map(|index| *index as usize)
            .filter(move |index| points[*index].position.xy().distance_squared(at) < self.distance * self.distance)
    }
}

/// How much of a thing there is at a place, in patches of about `size` metres: from 0 to 1, each
/// value as often as any other, so that what is below a half covers half of the world.
pub(crate) fn patches(at: Vec2, size: f32, detail: u32, seed: u64) -> f32 {
    let (mut sum, mut square_sum, mut weight) = (0.0, 0.0, 1.0);
    let mut place = at / size.max(0.01);
    for octave in 0..detail.clamp(1, 8) {
        sum += waves(place, mix(seed, u64::from(octave))) * weight;
        square_sum += weight * weight;
        weight *= 0.5;
        // Turned, so the squares of the octaves do not line up.
        place = Vec2::from_angle(0.6).rotate(place) * 2.0;
    }
    // Sums of chances are spread like a bell: this is the share of it on the left.
    1.0 / (1.0 + (-1.702 * sum / (square_sum.sqrt() * WAVES)).exp())
}

/// How far from zero [`waves`] goes, on average (the standard deviation).
const WAVES: f32 = 0.255;

/// Smooth waves around zero, one square wide.
fn waves(at: Vec2, seed: u64) -> f32 {
    let square = at.floor();
    let inside = at - square;
    let corner = |x: i32, y: i32| {
        let angle = unit(at_square(square.as_ivec2() + IVec2::new(x, y), seed)) * std::f32::consts::TAU;
        Vec2::from_angle(angle).dot(inside - Vec2::new(x as f32, y as f32))
    };
    let blend = inside * inside * inside * (inside * (inside * 6.0 - 15.0) + 10.0);
    let below = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * blend.x;
    let above = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * blend.x;
    below + (above - below) * blend.y
}

/// Whether `value` is in a range whose ends are `softness` wide: 1 inside, 0 outside.
pub(crate) fn within(value: f32, from: f32, to: f32, softness: f32) -> f32 {
    let end = |distance: f32| if softness > 0.0 { (distance / softness + 0.5).clamp(0.0, 1.0) } else { f32::from(distance >= 0.0) };
    end(value - from).min(end(to - value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area { min: Vec2::new(-60.0, 20.0), max: Vec2::new(40.0, 120.0) };

    #[test]
    fn scattered_points_are_apart_and_leave_no_holes() {
        let points = scattered(AREA, 3.0, 7);
        for (index, (at, _)) in points.iter().enumerate() {
            assert!(points[..index].iter().all(|(other, _)| at.distance(*other) >= 3.0));
        }
        // Thrown at random until there is no room they would be 0.7 for each square of the
        // distance.
        let share = points.len() as f32 * 9.0 / 10_000.0;
        assert!((0.48..0.55).contains(&share), "{share}");
        let far = |x: f32, y: f32| points.iter().map(|(at, _)| at.distance(Vec2::new(x, y))).fold(f32::MAX, f32::min);
        let holes = (0..2000).filter(|i| far(-55.0 + 0.9 * (i % 100) as f32, 25.0 + 4.5 * (i / 100) as f32) > 3.6).count();
        assert!(holes < 20, "{holes} places of 2000 are far from any point");
        assert_ne!(points, scattered(AREA, 3.0, 8));
    }

    #[test]
    fn a_choice_does_not_depend_on_what_is_far() {
        let all = scattered(AREA, 3.0, 7);
        let part = Area::new(Vec2::new(-10.0, 50.0), Vec2::new(12.0, 71.0));
        let inside: Vec<(Vec2, u64)> = all.iter().copied().filter(|(at, _)| part.has(*at)).collect();
        assert_eq!(scattered(part, 3.0, 7), inside);
        // The same for points that come from anywhere.
        let points: Vec<Point> = scattered(AREA, 1.0, 3).iter().map(|(at, seed)| Point::new(at.extend(0.0), *seed)).collect();
        let kept = |points: &[Point]| -> Vec<Point> {
            let stay = spaced(points, 2.5);
            points.iter().zip(stay).filter(|(_, stay)| *stay).map(|(point, _)| *point).collect()
        };
        let whole = kept(&points);
        assert!(whole.iter().enumerate().all(|(i, a)| whole[..i].iter().all(|b| a.position.distance(b.position) >= 2.5)));
        let around = part.grown(REACH * 2.5);
        let near: Vec<Point> = points.iter().copied().filter(|point| around.has(point.position.xy())).collect();
        let only = |points: Vec<Point>| -> Vec<Point> { points.into_iter().filter(|point| part.has(point.position.xy())).collect() };
        assert!(near.len() < points.len() / 2);
        assert_eq!(only(kept(&near)), only(whole));
    }

    #[test]
    fn neighbours_are_those_within_the_distance() {
        let points: Vec<Point> = scattered(AREA, 2.0, 1).iter().map(|(at, seed)| Point::new(at.extend(0.0), *seed)).collect();
        for distance in [0.5, 4.0, 50.0] {
            let near = Near::new(&points, distance);
            for at in [Vec2::new(0.0, 60.0), Vec2::new(-60.0, 20.0), Vec2::new(500.0, 0.0), Vec2::new(-61.0, 130.0)] {
                let mut found: Vec<usize> = near.of(&points, at).collect();
                found.sort_unstable();
                let wanted: Vec<usize> = (0..points.len()).filter(|i| points[*i].position.xy().distance(at) < distance).collect();
                assert_eq!(found, wanted, "{distance} m from {at}");
            }
        }
        assert_eq!(Near::new(&[], 3.0).of(&[], Vec2::ZERO).count(), 0);
    }

    #[test]
    fn patches_cover_what_is_asked() {
        for detail in [1, 3, 5] {
            let values: Vec<f32> = (0..40_000).map(|i| patches(Vec2::new((i % 200) as f32, (i / 200) as f32) * 1.7, 9.0, detail, 5)).collect();
            for share in [0.1, 0.3, 0.5, 0.8] {
                let covered = values.iter().filter(|value| **value < share).count() as f32 / values.len() as f32;
                assert!((covered - share).abs() < 0.05, "{covered} instead of {share}, detail {detail}");
            }
        }
    }

    #[test]
    fn ranges_have_soft_ends() {
        assert_eq!([4.9, 5.0, 10.0, 10.1].map(|value| within(value, 5.0, 10.0, 0.0)), [0.0, 1.0, 1.0, 0.0]);
        assert_eq!([4.0, 5.0, 6.0, 7.0, 10.0].map(|value| within(value, 5.0, 10.0, 2.0)), [0.0, 0.5, 1.0, 1.0, 0.5]);
    }
}
