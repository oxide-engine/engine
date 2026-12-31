//! Motion matching: the next pose is the frame of recorded movement that best continues what
//! the character is doing towards where it wants to go.
//!
//! A [`PoseSet`] is made when the graph is compiled: a row of numbers for each frame of its
//! clips, 30 a second, seen from the character (X ahead, Y to its right, on the ground):
//!
//! - where the feet are, and how fast they go;
//! - how fast the hips go;
//! - where the character will be, and look, some moments later.
//!
//! The groups are brought to the same size, then multiplied by their weights: the distance
//! between two rows is how different they are. [`PoseSet::search`] compares a wanted row with
//! all of them, skipping the blocks whose bounds are already too far
//! (D. Holden et al., *Learned Motion Matching*, SIGGRAPH 2020, section 3).

use crate::clip::RawClip;
use crate::curves::RootTrack;
use crate::skeleton::Skeleton;
use bevy::math::{Quat, Vec2, Vec3};
use bevy::prelude::Transform;
use std::ops::Range;

/// Rows per second.
pub const SET_FPS: f32 = 30.0;
/// Feet: position and velocity of two; hips: velocity.
const POSE: usize = 15;
/// For each moment ahead: position and direction on the ground.
const AHEAD: usize = 4;
/// Numbers compared together.
const LANES: usize = 8;
/// Rows inside a small box, and small boxes inside a large one.
const SMALL: usize = 16;
const LARGE: usize = 4;
/// The way of the root is smoothed by this much before it becomes a wish: the sway of the
/// steps is not where one wants to go. Seconds.
const SMOOTHING: f32 = 0.12;

/// The numbers are compared in groups, each with its weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    FeetPosition,
    FeetVelocity,
    HipsVelocity,
    PathPosition,
    PathDirection,
}

impl Group {
    pub const ALL: [Self; 5] = [Self::FeetPosition, Self::FeetVelocity, Self::HipsVelocity, Self::PathPosition, Self::PathDirection];

    fn of(dimension: usize) -> Self {
        match dimension {
            0..6 => Self::FeetPosition,
            6..12 => Self::FeetVelocity,
            12..POSE => Self::HipsVelocity,
            other if (other - POSE) % AHEAD < 2 => Self::PathPosition,
            _ => Self::PathDirection,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    /// What is worth telling apart, in metres, metres per second and parts of a turn. In a
    /// set that varies less than this in something, the little that it varies says nothing.
    fn least(self) -> f32 {
        match self {
            Self::FeetPosition => 0.05,
            Self::FeetVelocity | Self::HipsVelocity => 0.2,
            Self::PathPosition => 0.1,
            Self::PathDirection => 0.15,
        }
    }
}

/// A stretch of a clip in the set.
#[derive(Clone, Debug, PartialEq)]
pub struct Stretch {
    /// Place in the clips of the program.
    pub clip: usize,
    /// Its rows, and the second of the clip that the first one is.
    pub rows: Range<usize>,
    pub start: f32,
    /// A whole looping clip: after its last row comes the first.
    pub around: bool,
}

impl Stretch {
    /// The row of a second of the clip, which may be up to one past the last. `None`: outside.
    fn row_at(&self, seconds: f32) -> Option<usize> {
        let count = self.rows.len();
        let row = ((seconds - self.start) * SET_FPS).round();
        if row < 0.0 || (row as usize > count && !self.around) {
            return None;
        }
        Some(self.rows.start + if self.around { row as usize % count } else { (row as usize).min(count - 1) })
    }

    /// There is something to play after this second.
    fn goes_on(&self, seconds: f32) -> bool {
        let last = self.start + (self.rows.len() - 1) as f32 / SET_FPS;
        seconds >= self.start - 0.5 / SET_FPS && (self.around || seconds < last)
    }
}

/// What a stretch is made from.
pub struct Recorded<'a> {
    pub clip: usize,
    pub looping: bool,
    /// Without the movement of the root.
    pub raw: &'a RawClip,
    pub root: &'a RootTrack,
    /// Seconds; `to` 0: up to the end.
    pub from: f32,
    pub to: f32,
    /// Tags of parts of it: seconds, and bits.
    pub tags: Vec<(f32, f32, u32)>,
}

/// A tag that forbids to jump there: playing through is allowed.
pub const NEVER: u32 = 1 << 31;

#[derive(Clone, Debug, Default)]
pub struct PoseSet {
    pub name: String,
    /// Moments ahead: seconds.
    pub ahead: Vec<f32>,
    pub stretches: Vec<Stretch>,
    /// One per row.
    pub tags: Vec<u32>,
    /// The rows too close to the end of their clip to know where it goes: nobody jumps there,
    /// if there is something else.
    ends: Vec<bool>,
    /// Numbers of a row, the padding included.
    width: usize,
    dimensions: usize,
    values: Vec<f32>,
    /// What was taken from each number, and what it was multiplied by.
    mean: Vec<f32>,
    scale: Vec<f32>,
    small: Vec<f32>,
    large: Vec<f32>,
    /// The least and the most of each number in the whole set.
    low: Vec<f32>,
    high: Vec<f32>,
}

/// Where the character is going, seen from itself: it is, and it wants to be.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Steering {
    /// Metres per second on the ground: X ahead, Y to the right.
    pub velocity: Vec2,
    pub wanted_velocity: Vec2,
    /// Radians per second.
    pub turning: f32,
    /// Radians from where it looks now.
    pub wanted_turn: f32,
    /// Seconds to cover half of the way to what is wanted: speed, and direction.
    pub velocity_halflife: f32,
    pub turn_halflife: f32,
}

impl Steering {
    /// Where it will be, and where it will look, in `t` seconds: a spring without bounces.
    pub fn at(&self, t: f32) -> (Vec2, f32) {
        let damping = |halflife: f32| 2.0 * std::f32::consts::LN_2 / halflife.max(1e-3);
        let y = damping(self.velocity_halflife);
        let off = self.velocity - self.wanted_velocity;
        let rate = off * y;
        let fade = (-y * t).exp();
        let place = fade * (-rate / (y * y) + (-off - rate * t) / y) + rate / (y * y) + off / y + self.wanted_velocity * t;
        let y = damping(self.turn_halflife);
        let rate = self.turning - self.wanted_turn * y;
        (place, (-y * t).exp() * (-self.wanted_turn + rate * t) + self.wanted_turn)
    }

    /// How fast it will go in `t` seconds.
    pub fn velocity_at(&self, t: f32) -> Vec2 {
        let y = 2.0 * std::f32::consts::LN_2 / self.velocity_halflife.max(1e-3);
        let off = self.velocity - self.wanted_velocity;
        (-y * t).exp() * (off + off * y * t) + self.wanted_velocity
    }
}

/// How fast a character that its clips move should go by now: it goes to what is wanted as a
/// spring, held back by how fast it really goes. The clips look for this and not for the real
/// speed, or a slow one would look for itself for ever.
pub fn follow_wish(wished: Vec2, real: Vec2, wanted: Vec2, halflife: f32, dt: f32) -> Vec2 {
    let toward = |from: Vec2, to: Vec2, halflife: f32| from.lerp(to, 1.0 - (-std::f32::consts::LN_2 * dt / halflife.max(1e-3)).exp());
    toward(toward(wished, wanted, halflife), real, HELD_BACK)
}

/// Seconds for half of the way from the speed that is wanted to the real one: someone against
/// a wall stops walking.
const HELD_BACK: f32 = 0.8;

/// The best row, and how far it is from what was wanted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub row: usize,
    pub cost: f32,
}

/// Which bones a set looks at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Watched {
    pub feet: [usize; 2],
    pub hips: usize,
}

/// The place of a bone in the space of the model.
pub fn global_of(skeleton: &Skeleton, mut bone: usize, local: &dyn Fn(usize) -> Transform) -> Vec3 {
    let mut place = local(bone).translation;
    while let Some(parent) = skeleton.bones[bone].parent {
        place = local(parent).transform_point(place);
        bone = parent;
    }
    place
}

/// Where the root is at any time, also past the ends: a loop goes on, the others go straight.
struct Way {
    places: Vec<Vec2>,
    yaws: Vec<f32>,
    fps: f32,
    looping: bool,
}

impl Way {
    fn new(root: &RootTrack, looping: bool) -> Self {
        let mut way = Self { places: root.translation.iter().map(|p| p.truncate()).collect(), yaws: root.yaw.clone(), fps: root.fps, looping };
        let radius = (3.0 * SMOOTHING * way.fps) as i64;
        let weight = |k: i64| (-(k as f32 / way.fps / SMOOTHING).powi(2) / 2.0).exp();
        let weights: Vec<f32> = (-radius..=radius).map(weight).collect();
        let sum: f32 = weights.iter().sum();
        let smooth = |frame: usize| {
            weights.iter().zip(-radius..).fold((Vec2::ZERO, 0.0), |(place, yaw), (weight, k)| {
                let (p, y) = way.at((frame as i64 + k) as f32 / way.fps);
                (place + p * (weight / sum), yaw + y * (weight / sum))
            })
        };
        let (places, yaws) = (0..way.places.len()).map(smooth).unzip();
        (way.places, way.yaws) = (places, yaws);
        way
    }

    fn inside(&self, frame: f32) -> (Vec2, f32) {
        let last = self.places.len() - 1;
        let frame = frame.clamp(0.0, last as f32);
        let (i, f) = (frame as usize, frame.fract());
        let j = (i + 1).min(last);
        (self.places[i].lerp(self.places[j], f), self.yaws[i] + (self.yaws[j] - self.yaws[i]) * f)
    }

    fn at(&self, seconds: f32) -> (Vec2, f32) {
        let last = (self.places.len() - 1) as f32;
        let frame = seconds * self.fps;
        if (0.0..=last).contains(&frame) || last < 1.0 {
            return self.inside(frame);
        }
        let (start, end) = (self.inside(0.0), self.inside(last));
        if !self.looping {
            // Past the end it keeps the speed that it had.
            let (edge, inner) = if frame > last { (end, self.inside((last - 3.0).max(0.0))) } else { (start, self.inside(3.0f32.min(last))) };
            let beyond = if frame > last { frame - last } else { -frame };
            return (edge.0 + (edge.0 - inner.0) / 3.0f32.min(last) * beyond, edge.1);
        }
        // Each time around it starts from where it ended.
        let cycles = (frame / last).floor();
        let (mut place, mut yaw) = self.inside(frame - cycles * last);
        let turn = end.1 - start.1;
        for _ in 0..cycles.abs() as usize {
            if cycles > 0.0 {
                place = end.0 + Vec2::from_angle(turn).rotate(place - start.0);
                yaw += turn;
            } else {
                place = start.0 + Vec2::from_angle(-turn).rotate(place - end.0);
                yaw -= turn;
            }
        }
        (place, yaw)
    }
}

impl PoseSet {
    /// `weights`: one per [`Group`], in their order.
    pub fn build(name: &str, skeleton: &Skeleton, watched: Watched, recorded: &[Recorded], ahead: &[f32], weights: [f32; 5]) -> Self {
        let dimensions = POSE + ahead.len() * AHEAD;
        let width = dimensions.div_ceil(LANES) * LANES;
        let mut set = Self { name: name.to_owned(), ahead: ahead.to_vec(), width, dimensions, ..Self::default() };
        let horizon = ahead.iter().copied().fold(0.0, f32::max);
        for clip in recorded {
            set.add(skeleton, watched, clip, horizon);
        }
        set.normalize(weights);
        set.bound();
        set
    }

    fn add(&mut self, skeleton: &Skeleton, watched: Watched, clip: &Recorded, horizon: f32) {
        let raw = clip.raw;
        let to = if clip.to > 0.0 { clip.to.min(raw.duration) } else { raw.duration };
        let from = clip.from.clamp(0.0, to);
        let count = ((to - from) * SET_FPS) as usize + usize::from(!clip.looping);
        if count == 0 {
            return;
        }
        let way = Way::new(clip.root, clip.looping);
        let raw_fps = (raw.frames - 1) as f32 / raw.duration;
        // The feet and the hips at a frame, where the root really is.
        let bones = [watched.feet[0], watched.feet[1], watched.hips];
        let at = |frame: usize| {
            let local = |bone: usize| raw.local(bone, skeleton.bones[bone].rest, frame);
            let (place, yaw) = clip.root.at(raw.time_of(frame));
            let turn = Quat::from_rotation_z(yaw);
            (bones.map(|bone| global_of(skeleton, bone, &local)), turn, place.with_z(0.0))
        };
        let first = self.tags.len();
        for row in 0..count {
            let seconds = from + row as f32 / SET_FPS;
            let frame = ((seconds * raw_fps).round() as usize).min(raw.frames - 1);
            let (before, after) = (frame.saturating_sub(1), (frame + 1).min(raw.frames - 1));
            let (own, turn, _) = at(frame);
            let (a, turn_a, root_a) = at(before);
            let (b, turn_b, root_b) = at(after);
            let step = (after - before).max(1) as f32 / raw_fps;
            let speed = |k: usize| turn.inverse() * ((root_b + turn_b * b[k]) - (root_a + turn_a * a[k])) / step;
            self.values.extend(own[0].to_array().into_iter().chain(own[1].to_array()));
            self.values.extend([speed(0), speed(1), speed(2)].iter().flat_map(Vec3::to_array));
            let (place, yaw) = way.at(seconds);
            for moment in &self.ahead {
                let (then, then_yaw) = way.at(seconds + moment);
                self.values.extend(Vec2::from_angle(-yaw).rotate(then - place).to_array());
                self.values.extend(Vec2::from_angle(then_yaw - yaw).to_array());
            }
            self.values.extend(std::iter::repeat_n(0.0, self.width - self.dimensions));
            self.tags.push(clip.tags.iter().filter(|(a, b, _)| (*a..*b).contains(&seconds)).fold(0, |all, (.., tag)| all | tag));
            self.ends.push(!clip.looping && seconds + horizon > raw.duration);
        }
        let around = clip.looping && from <= 0.0 && to >= raw.duration;
        self.stretches.push(Stretch { clip: clip.clip, rows: first..self.tags.len(), start: from, around });
    }

    fn normalize(&mut self, weights: [f32; 5]) {
        let rows = self.rows().max(1) as f32;
        self.mean = (0..self.width).map(|d| self.values.iter().skip(d).step_by(self.width).sum::<f32>() / rows).collect();
        let deviation: Vec<f32> =
            (0..self.width).map(|d| (self.values.iter().skip(d).step_by(self.width).map(|v| (v - self.mean[d]).powi(2)).sum::<f32>() / rows).sqrt()).collect();
        // One size for a group: ahead and sideways stay metres of the same length.
        let mut sizes = [(0.0f32, 0.0f32); 5];
        for d in 0..self.dimensions {
            let size = &mut sizes[Group::of(d).index()];
            *size = (size.0 + deviation[d], size.1 + 1.0);
        }
        self.scale = (0..self.width)
            .map(|d| {
                if d >= self.dimensions {
                    return 0.0;
                }
                let group = Group::of(d);
                let (sum, count) = sizes[group.index()];
                weights[group.index()] / (sum / count.max(1.0)).max(group.least())
            })
            .collect();
        for row in self.values.chunks_exact_mut(self.width) {
            for ((value, mean), scale) in row.iter_mut().zip(&self.mean).zip(&self.scale) {
                *value = (*value - mean) * scale;
            }
        }
    }

    /// The least and the most of each number in every block.
    fn bound(&mut self) {
        let width = self.width;
        let around = |values: &[f32], rows: usize| -> Vec<f32> {
            let mut out = Vec::new();
            for block in values.chunks(rows * width) {
                let mut low = block[..width].to_vec();
                let mut high = low.clone();
                for row in block.chunks_exact(width) {
                    for d in 0..width {
                        low[d] = low[d].min(row[d]);
                        high[d] = high[d].max(row[d]);
                    }
                }
                out.extend(low);
                out.extend(high);
            }
            out
        };
        self.small = around(&self.values, SMALL);
        self.large = around(&self.values, SMALL * LARGE);
        let mut all = around(&self.values, self.rows().max(1));
        self.high = all.split_off(all.len() / 2);
        self.low = all;
    }

    pub fn rows(&self) -> usize {
        self.tags.len()
    }

    pub fn seconds(&self) -> f32 {
        self.rows() as f32 / SET_FPS
    }

    pub fn bytes(&self) -> usize {
        (self.values.len() + self.small.len() + self.large.len() + self.tags.len()) * 4 + self.ends.len()
    }

    pub fn row(&self, row: usize) -> &[f32] {
        &self.values[row * self.width..(row + 1) * self.width]
    }

    /// The clip and the second of a row.
    pub fn place(&self, row: usize) -> (usize, f32) {
        let stretch = &self.stretches[self.stretches.partition_point(|s| s.rows.end <= row).min(self.stretches.len() - 1)];
        (stretch.clip, stretch.start + (row - stretch.rows.start) as f32 / SET_FPS)
    }

    /// The row closest to a second of a clip; `None`: it is not in the set.
    pub fn row_at(&self, clip: usize, seconds: f32) -> Option<usize> {
        let of_clip = || self.stretches.iter().filter(|s| s.clip == clip);
        // One that goes on from there first: it may be the end of another.
        of_clip().filter(|s| s.goes_on(seconds)).chain(of_clip()).find_map(|s| s.row_at(seconds))
    }

    /// What plays a clip has nothing left to play of what is in the set.
    pub fn is_over(&self, clip: usize, seconds: f32) -> bool {
        !self.stretches.iter().any(|s| s.clip == clip && s.goes_on(seconds) && s.row_at(seconds).is_some())
    }

    /// The rows played in the last `seconds` before this one, and not this one.
    pub fn behind(&self, row: usize, seconds: f32) -> [Range<usize>; 2] {
        let Some(stretch) = self.stretches.iter().find(|s| s.rows.contains(&row)) else { return [0..0, 0..0] };
        let count = (seconds * SET_FPS).round() as usize;
        let here = row - stretch.rows.start;
        let before = if stretch.around { count.saturating_sub(here).min(stretch.rows.len() - 1 - here) } else { 0 };
        [row - count.min(here)..row, stretch.rows.end - before..stretch.rows.end]
    }

    /// How far a row is from a second of a clip: seconds, the short way around a loop.
    /// `None`: another clip.
    pub fn apart(&self, row: usize, clip: usize, seconds: f32) -> Option<f32> {
        let stretch = self.stretches.iter().find(|s| s.rows.contains(&row)).filter(|s| s.clip == clip)?;
        let apart = (self.place(row).1 - seconds).abs();
        Some(if stretch.around { apart.min((stretch.rows.len() as f32 / SET_FPS - apart).abs()) } else { apart })
    }

    /// Some row can be jumped to.
    pub fn can_start(&self) -> bool {
        self.tags.iter().any(|tags| tags & NEVER == 0)
    }

    /// A number that is wanted, in the size of the rows. What nobody in the set does is no
    /// reason to choose one or the other: it counts as the closest that somebody does. It
    /// would hide how the poses differ in the rest.
    fn wanted(&self, d: usize, value: f32) -> f32 {
        let value = (value - self.mean[d]) * self.scale[d];
        if self.low.is_empty() { value } else { value.max(self.low[d]).min(self.high[d]) }
    }

    /// Writes what is wanted for the way ahead in a row that has a pose.
    pub fn want_way(&self, steering: &Steering, query: &mut [f32]) {
        for (k, moment) in self.ahead.iter().enumerate() {
            let (place, yaw) = steering.at(*moment);
            let direction = Vec2::from_angle(yaw);
            for (d, value) in [place.x, place.y, direction.x, direction.y].into_iter().enumerate() {
                let d = POSE + k * AHEAD + d;
                query[d] = self.wanted(d, value);
            }
        }
    }

    /// Writes the speed that the hips are wanted to have in a row that has a pose. The one of
    /// the pose would hold on to it: a set of a walk and of a run, with nothing between them,
    /// would never go from one to the other.
    pub fn want_speed(&self, velocity: Vec2, query: &mut [f32]) {
        for (k, value) in velocity.to_array().into_iter().enumerate() {
            let d = POSE - 3 + k;
            query[d] = self.wanted(d, value);
        }
    }

    /// Writes a pose in a row: the feet, their velocities and that of the hips, seen from the
    /// character.
    pub fn want_pose(&self, feet: [Vec3; 2], feet_velocity: [Vec3; 2], hips_velocity: Vec3, query: &mut [f32]) {
        let numbers = feet.into_iter().chain(feet_velocity).chain([hips_velocity]).flat_map(|v| v.to_array());
        for (d, value) in numbers.enumerate() {
            query[d] = (value - self.mean[d]) * self.scale[d];
        }
    }

    /// Numbers in a row, the padding included.
    pub fn width(&self) -> usize {
        self.width
    }

    /// How fast the character went over the ground: metres per second, over the first moment
    /// ahead.
    pub fn speed_of(&self, row: usize) -> f32 {
        let value = |d: usize| if self.scale[d] > 0.0 { self.row(row)[d] / self.scale[d] + self.mean[d] } else { 0.0 };
        self.ahead.first().map_or(0.0, |t| Vec2::new(value(POSE), value(POSE + 1)).length() / t)
    }

    /// The way of a row, as it was recorded: places and directions, for who looks at it.
    pub fn way_of(&self, row: usize) -> Vec<(Vec2, f32)> {
        let row = self.row(row);
        let value = |d: usize| if self.scale[d] > 0.0 { row[d] / self.scale[d] + self.mean[d] } else { 0.0 };
        (0..self.ahead.len())
            .map(|k| POSE + k * AHEAD)
            .map(|d| (Vec2::new(value(d), value(d + 1)), value(d + 3).atan2(value(d + 2))))
            .collect()
    }

    pub fn cost(&self, query: &[f32], row: usize) -> f32 {
        distance(query, self.row(row), f32::MAX)
    }

    /// How much each group makes of a cost.
    pub fn costs(&self, query: &[f32], row: usize) -> [f32; 5] {
        let mut out = [0.0; 5];
        for (d, (a, b)) in query.iter().zip(self.row(row)).take(self.dimensions).enumerate() {
            out[Group::of(d).index()] += (a - b) * (a - b);
        }
        out
    }

    /// The row closest to `query` among those with all the tags of `with` and none of
    /// `without`, outside the rows of `avoid`, if it is closer than `best`. `to_ends`: also
    /// among those too close to the end of their clip.
    pub fn search(&self, query: &[f32], with: u32, without: u32, avoid: &[Range<usize>], to_ends: bool, best: Found) -> Found {
        let (width, without) = (self.width, without | NEVER);
        let mut best = best;
        let box_size = width * 2;
        for (l, large) in self.large.chunks_exact(box_size).enumerate() {
            if outside(query, large, best.cost) >= best.cost {
                continue;
            }
            for s in l * LARGE..((l + 1) * LARGE).min(self.small.len() / box_size) {
                if outside(query, &self.small[s * box_size..(s + 1) * box_size], best.cost) >= best.cost {
                    continue;
                }
                for row in s * SMALL..((s + 1) * SMALL).min(self.rows()) {
                    let tags = self.tags[row];
                    if tags & with != with || tags & without != 0 || (self.ends[row] && !to_ends) {
                        continue;
                    }
                    let cost = distance(query, self.row(row), best.cost);
                    if cost < best.cost && !avoid.iter().any(|rows| rows.contains(&row)) {
                        best = Found { row, cost };
                    }
                }
            }
        }
        best
    }
}

/// The square of the distance. Past `limit` it stops: the number is only larger than that.
fn distance(a: &[f32], b: &[f32], limit: f32) -> f32 {
    let mut sum = 0.0;
    for (a, b) in a.chunks_exact(LANES).zip(b.chunks_exact(LANES)) {
        let mut lanes = [0.0; LANES];
        for k in 0..LANES {
            let d = a[k] - b[k];
            lanes[k] = d * d;
        }
        sum += lanes.iter().sum::<f32>();
        if sum >= limit {
            return sum;
        }
    }
    sum
}

/// The square of the distance from a box.
fn outside(query: &[f32], bounds: &[f32], limit: f32) -> f32 {
    let (low, high) = bounds.split_at(query.len());
    let mut sum = 0.0;
    for ((q, low), high) in query.chunks_exact(LANES).zip(low.chunks_exact(LANES)).zip(high.chunks_exact(LANES)) {
        let mut lanes = [0.0; LANES];
        for k in 0..LANES {
            let d = q[k] - q[k].clamp(low[k], high[k]);
            lanes[k] = d * d;
        }
        sum += lanes.iter().sum::<f32>();
        if sum >= limit {
            return sum;
        }
    }
    sum
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::curves::strip_yaw;
    use std::f32::consts::{FRAC_PI_2, PI, TAU};

    /// Root, hips, two feet.
    pub fn skeleton() -> Skeleton {
        let at = Transform::from_xyz;
        Skeleton::from_bones(vec![
            ("root".into(), None, Transform::IDENTITY),
            ("pelvis".into(), Some(0), at(0.0, 0.0, 1.0)),
            ("foot_l".into(), Some(1), at(0.0, -0.1, -0.9)),
            ("foot_r".into(), Some(1), at(0.0, 0.1, -0.9)),
        ])
    }

    pub const WATCHED: Watched = Watched { feet: [2, 3], hips: 1 };

    /// Someone who goes at `speed` metres and `turn` radians per second. A stride a second.
    pub fn walker(duration: f32, speed: f32, turn: f32) -> (RawClip, RootTrack) {
        let skeleton = skeleton();
        let mut raw = RawClip::new(duration, 4);
        let (mut place, mut places, mut turns) = (Vec3::ZERO, Vec::new(), Vec::new());
        for frame in 0..raw.frames {
            let t = raw.time_of(frame);
            places.push(place);
            turns.push(Quat::from_rotation_z(turn * t));
            place += Quat::from_rotation_z(turn * t) * Vec3::X * speed / 60.0;
            for (foot, side, phase) in [(2, -0.1, 0.0), (3, 0.1, PI)] {
                let swing = (t * TAU + phase).sin() * speed / TAU;
                raw.tracks[foot].translation.push(Vec3::new(swing, side, -0.9));
            }
        }
        raw.tracks[0].translation = places;
        raw.tracks[0].rotation = turns;
        let root = RootTrack::build(&raw, 0, Transform::IDENTITY, Transform::IDENTITY).unwrap();
        let track = &mut raw.tracks[0];
        track.translation.iter_mut().for_each(|p| *p = Vec3::ZERO);
        track.rotation.iter_mut().for_each(|q| *q = strip_yaw(*q, Quat::IDENTITY));
        let _ = skeleton;
        (raw, root)
    }

    fn set(clips: &[(RawClip, RootTrack)], looping: bool, tags: Vec<(f32, f32, u32)>) -> PoseSet {
        let recorded: Vec<Recorded> = clips
            .iter()
            .enumerate()
            .map(|(clip, (raw, root))| Recorded { clip, looping, raw, root, from: 0.0, to: 0.0, tags: if clip == 0 { tags.clone() } else { Vec::new() } })
            .collect();
        PoseSet::build("test", &skeleton(), WATCHED, &recorded, &[0.33, 0.67, 1.0], [0.75, 1.0, 1.0, 1.0, 1.5])
    }

    /// Idle, walk, run, and a walk that turns to the right.
    fn moves() -> Vec<(RawClip, RootTrack)> {
        vec![walker(4.0, 0.0, 0.0), walker(4.0, 1.5, 0.0), walker(4.0, 4.0, 0.0), walker(4.0, 1.5, FRAC_PI_2)]
    }

    fn going(velocity: Vec2, wanted_turn: f32) -> Steering {
        let halflife = 0.02;
        Steering { velocity, wanted_velocity: velocity, turning: 0.0, wanted_turn, velocity_halflife: halflife, turn_halflife: halflife }
    }

    const FAR: Found = Found { row: usize::MAX, cost: f32::MAX };

    #[test]
    fn the_spring_arrives_without_bounces() {
        let steering = Steering { velocity: Vec2::ZERO, wanted_velocity: Vec2::new(2.0, 0.0), turning: 0.0, wanted_turn: 1.0, velocity_halflife: 0.2, turn_halflife: 0.2 };
        assert!(steering.at(0.0).0.length() < 1e-6);
        // Added up by hand, in small steps.
        let (mut place, mut before) = (0.0, 0.0);
        for step in 1..=1000 {
            let (now, turn) = steering.at(step as f32 / 1000.0);
            assert!(now.x > before - 1e-6 && (0.0..=1.0).contains(&turn), "{now} {turn}");
            place += now.x - before;
            before = now.x;
        }
        assert!((place - steering.at(1.0).0.x).abs() < 1e-3 && place < 2.0 && place > 1.0, "{place}");
        assert!(steering.at(3.0).1 > 0.99);
        // Already there: it goes straight.
        let steady = going(Vec2::new(3.0, 0.0), 0.0);
        assert!((steady.at(1.0).0 - Vec2::new(3.0, 0.0)).length() < 1e-4);
    }

    #[test]
    fn a_pose_finds_itself() {
        let set = set(&moves(), false, Vec::new());
        assert_eq!(set.rows(), 4 * 121);
        for row in (0..set.rows()).step_by(17) {
            if set.ends[row] {
                continue;
            }
            let query = set.row(row).to_vec();
            let found = set.search(&query, 0, 0, &[], false, FAR);
            assert!(found.cost < 1e-6, "{row}: {found:?}");
        }
        let (clip, time) = set.place(121 + 30);
        assert_eq!((clip, (time * 30.0).round()), (1, 30.0));
        assert_eq!(set.row_at(1, 1.0), Some(121 + 30));
        assert_eq!(set.row_at(1, 9.0), None);
    }

    #[test]
    fn the_search_skips_nothing() {
        let set = set(&moves(), false, Vec::new());
        // Wishes that nobody recorded: the boxes must not hide the best one.
        for k in 0..60 {
            let mut query = set.row((k * 7) % set.rows()).to_vec();
            set.want_way(&going(Vec2::new((k % 9) as f32 * 0.6, (k % 5) as f32 * 0.3 - 0.6), (k % 7) as f32 * 0.4 - 1.2), &mut query);
            let by_hand = (0..set.rows()).filter(|row| !set.ends[*row]).map(|row| set.cost(&query, row)).fold(f32::MAX, f32::min);
            assert!((set.search(&query, 0, 0, &[], false, FAR).cost - by_hand).abs() < 1e-4 * by_hand.max(1.0));
            let costs: f32 = set.costs(&query, 40).iter().sum();
            assert!((costs - set.cost(&query, 40)).abs() < 1e-3 * costs.max(1.0));
        }
    }

    #[test]
    fn it_goes_where_it_is_wanted() {
        let set = set(&moves(), false, Vec::new());
        let from = |clip: usize| set.row(set.row_at(clip, 1.0).unwrap()).to_vec();
        let find = |mut query: Vec<f32>, steering: Steering| {
            set.want_way(&steering, &mut query);
            set.want_speed(steering.velocity_at(0.25), &mut query);
            set.place(set.search(&query, 0, 0, &[], false, FAR).row).0
        };
        assert_eq!(find(from(1), going(Vec2::new(1.5, 0.0), 0.0)), 1, "it goes on walking");
        assert_eq!(find(from(1), going(Vec2::new(4.0, 0.0), 0.0)), 2, "faster: it runs");
        assert_eq!(find(from(1), going(Vec2::ZERO, 0.0)), 0, "it stops");
        let turning = Steering { velocity: Vec2::new(1.5, 0.0), wanted_velocity: Vec2::new(0.0, 1.5), turning: 0.8, wanted_turn: FRAC_PI_2, velocity_halflife: 0.4, turn_halflife: 0.4 };
        assert_eq!(find(from(1), turning), 3, "it turns to the right");
    }

    #[test]
    fn tags_choose_the_parts() {
        let set = set(&moves(), false, vec![(0.0, 1.0, 1), (1.0, 2.0, NEVER)]);
        let mut query = set.row(set.row_at(0, 1.5).unwrap()).to_vec();
        set.want_way(&going(Vec2::ZERO, 0.0), &mut query);
        let place = |found: Found| set.place(found.row);
        let (clip, time) = place(set.search(&query, 1, 0, &[], false, FAR));
        assert!(clip == 0 && time < 1.0, "{clip} {time}");
        let (clip, time) = place(set.search(&query, 0, 1, &[], false, FAR));
        assert!(clip == 0 && time >= 1.99, "not where it must never go: {time}");
        assert_eq!(set.search(&query, 2, 0, &[], false, FAR).row, usize::MAX, "nothing has that tag");
    }

    #[test]
    fn a_loop_goes_on_after_its_end() {
        let clips = vec![walker(1.0, 1.5, FRAC_PI_2)];
        let looped = set(&clips, true, Vec::new());
        assert_eq!(looped.rows(), 30);
        assert!(looped.ends.iter().all(|end| !end));
        // Its last moments come before its first ones.
        assert_eq!((looped.row_at(0, 0.97), looped.row_at(0, 0.99)), (Some(29), Some(0)));
        assert!(!looped.is_over(0, 0.999));
        assert!((looped.apart(1, 0, 0.95).unwrap() - 0.083).abs() < 0.01);
        assert_eq!(looped.behind(3, 0.2), [0..3, 27..30]);
        assert_eq!(looped.behind(3, 9.0), [0..3, 4..30], "all but itself");
        // A second later it is a quarter of a turn to the right, from the end of the clip too.
        for row in [0, 15, 29] {
            let (_, yaw) = looped.way_of(row)[2];
            assert!((yaw - FRAC_PI_2).abs() < 0.05, "{row}: {yaw}");
        }
        assert!((looped.speed_of(3) - 1.5).abs() < 0.1, "{}", looped.speed_of(3));
    }

    /// A character that plays a set, frame by frame.
    struct Player {
        program: crate::graph::Program,
        state: crate::graph::ProgramState,
        params: crate::graph::ParamValues,
        out: crate::graph::FrameOutput,
        pool: crate::pose::PosePool,
        pose: crate::pose::Pose,
    }

    impl Player {
        fn new(looping: bool, tags: Vec<(f32, f32, u32)>) -> Self {
            Self::with(moves(), looping, tags)
        }

        fn jumps(&self) -> u32 {
            let mut jumps = 0;
            self.state.graph.for_each_match(&self.program.graph, &mut |_, _, state| jumps = state.last.jumps);
            jumps
        }

        fn with(clips: Vec<(RawClip, RootTrack)>, looping: bool, tags: Vec<(f32, f32, u32)>) -> Self {
            use crate::clip::{ClipData, MorphLayout, reaches};
            use oxide_protocol::animation::*;
            let skeleton = std::sync::Arc::new(skeleton());
            let data = clips.iter().map(|(raw, _)| ClipData::compress(raw, &skeleton, &reaches(&skeleton), &MorphLayout::default())).collect();
            let names = &["idle", "walk", "run", "turn"][..clips.len()];
            let crouch = SetTagDef { name: "low".into(), from: 0.0, to: 1.0 };
            let node = NodeKind::MotionMatching(MotionMatchingDef {
                set: "moves".into(),
                rules: if tags.is_empty() { Vec::new() } else { vec![TagRule { tag: "low".into(), param: "crouch".into() }] },
                ..Default::default()
            });
            let def = AnimGraphDef {
                model: "m.glb".into(),
                parameters: vec![ParamDef { name: "crouch".into(), default: ParamValue::Bool(false) }],
                clips: names.iter().map(|name| ClipDef { name: (*name).into(), source: format!("m.glb#{name}"), looping, root_motion: true, ..Default::default() }).collect(),
                motion_sets: vec![MotionSetDef {
                    name: "moves".into(),
                    clips: names.iter().map(|name| SetClipDef { clip: (*name).into(), tags: if *name == "idle" { vec![crouch.clone()] } else { Vec::new() }, ..Default::default() }).collect(),
                    ..Default::default()
                }],
                graph: PoseGraph { nodes: vec![PoseNode { name: "Legs".into(), node, ..Default::default() }], output: "Legs".into(), ..Default::default() },
                ..Default::default()
            };
            assert_eq!(def.validate(), Vec::<String>::new());
            let found = crate::program::Found { sets: vec![std::sync::Arc::new(set(&clips, looping, tags))], watched: Some(WATCHED), ..Default::default() };
            let program = crate::program::build(&def, data, found, &skeleton, Some(0), 0).unwrap();
            Self {
                state: crate::graph::ProgramState::new(&program),
                params: crate::graph::default_params(&program),
                program,
                out: Default::default(),
                pool: Default::default(),
                pose: Default::default(),
            }
        }

        /// The clip that plays after so many seconds of a wish, and the longest step of a foot
        /// in a frame.
        fn go(&mut self, seconds: f32, steering: Steering) -> (usize, f32) {
            let mut longest: f32 = 0.0;
            for _ in 0..(seconds * 60.0) as usize {
                self.state.steering = steering;
                crate::graph::update(&self.program, &mut self.state, &mut self.params, 1.0 / 60.0, &mut self.out);
                let before = self.pose.bones.get(2).copied();
                crate::graph::evaluate(&self.program, &mut self.state, &crate::correct::Surroundings::NOTHING, 1.0 / 60.0, &mut self.pool, &mut self.pose);
                if let Some(before) = before {
                    longest = longest.max(before.translation.distance(self.pose.bones[2].translation));
                }
            }
            (self.out.contributions[0].clip, longest)
        }
    }

    #[test]
    fn a_character_starts_runs_and_stops() {
        for looping in [false, true] {
            let mut player = Player::new(looping, Vec::new());
            assert_eq!(player.go(0.5, going(Vec2::ZERO, 0.0)).0, 0);
            let (clip, step) = player.go(1.0, going(Vec2::new(4.0, 0.0), 0.0));
            assert_eq!(clip, 2, "it runs");
            // The foot of the run goes at 4 m/s: 0.07 m a frame. A jump would be half a metre.
            assert!(step < 0.14, "the change is a movement: {step}");
            assert_eq!(player.out.contributions.len(), 1);
            assert!(player.out.contributions[0].matched && player.out.contributions[0].root == 1.0);
            // Longer than its clips.
            assert_eq!(player.go(9.0, going(Vec2::new(4.0, 0.0), 0.0)).0, 2);
            assert_eq!(player.go(1.5, going(Vec2::ZERO, 0.0)).0, 0, "it stops");
        }
    }

    #[test]
    fn a_loop_is_played_around() {
        let clips = vec![walker(1.0, 0.0, 0.0), walker(1.0, 1.5, 0.0), walker(0.99, 4.0, 0.0)];
        for (speed, clip) in [(1.5, 1), (4.0, 2)] {
            let mut player = Player::with(clips.clone(), true, Vec::new());
            assert_eq!(player.go(1.5, going(Vec2::new(speed, 0.0), 0.0)).0, clip);
            let jumps = player.jumps();
            player.go(10.0, going(Vec2::new(speed, 0.0), 0.0));
            assert_eq!(player.jumps(), jumps, "at {speed} m/s it has what it wants");
        }
    }

    #[test]
    fn a_set_that_only_goes_straight_answers_to_who_turns() {
        for degrees in [30.0f32, 90.0, 180.0] {
            let mut player = Player::with(moves()[..3].to_vec(), true, Vec::new());
            player.go(1.0, going(Vec2::ZERO, 0.0));
            // The game turns it as it does with who has clips that turn: a little at a time.
            let started = (0..120).position(|frame| {
                let t = frame as f32 / 60.0;
                let turn = degrees.to_radians() * (-2.4 * t).exp();
                let wanted = Vec2::from_angle(turn) * 4.0;
                let steering = Steering { velocity: wanted * (1.0 - (-3.5 * t).exp()), wanted_velocity: wanted, turning: -2.4 * turn, wanted_turn: turn, velocity_halflife: 0.2, turn_halflife: 0.15 };
                player.go(1.01 / 60.0, steering).0 != 0
            });
            assert!(started.is_some_and(|frame| frame < 60), "at {degrees} degrees it goes after {started:?} frames");
        }
    }

    #[test]
    fn clips_shorter_than_the_way_ahead_are_played() {
        let mut player = Player::with(vec![walker(0.6, 1.5, 0.0)], false, Vec::new());
        player.go(0.3, going(Vec2::new(1.5, 0.0), 0.0));
        let time = player.out.contributions[0].cursor.time;
        player.go(0.1, going(Vec2::new(1.5, 0.0), 0.0));
        assert!(player.out.contributions[0].cursor.time != time, "it plays");
        player.go(2.0, going(Vec2::new(1.5, 0.0), 0.0));
        assert_eq!(player.out.contributions.len(), 1, "and starts again at its end");
    }

    #[test]
    fn a_part_ends_where_it_says() {
        let (raw, root) = walker(4.0, 1.5, 0.0);
        let recorded = |from, to| Recorded { clip: 0, looping: false, raw: &raw, root: &root, from, to, tags: Vec::new() };
        let set = PoseSet::build("test", &skeleton(), WATCHED, &[recorded(0.0, 1.0), recorded(1.0, 2.0), recorded(3.0, 3.5)], &[0.33], [1.0; 5]);
        assert!(!set.is_over(0, 0.5) && !set.is_over(0, 1.0), "another part goes on from there");
        assert!(set.is_over(0, 2.0) && set.is_over(0, 2.5) && set.is_over(0, 3.5) && !set.is_over(0, 3.2));
        assert_eq!(set.row_at(0, 2.01), Some(set.stretches[1].rows.end - 1), "it knows where it was");
    }

    #[test]
    fn who_stands_does_not_change_pose_for_nothing() {
        let mut player = Player::with(vec![walker(4.0, 0.0, 0.0), walker(4.0, 0.06, 0.0), walker(4.0, 1.5, 0.0)], true, Vec::new());
        player.go(0.5, going(Vec2::new(0.06, 0.0), 0.0));
        let jumps = player.jumps();
        player.go(5.0, going(Vec2::ZERO, 0.0));
        assert_eq!(player.jumps(), jumps, "six centimetres a second are nothing to see");
        assert_eq!(player.go(1.0, going(Vec2::new(1.5, 0.0), 0.0)).0, 2, "a walk is");
    }

    #[test]
    fn a_new_wish_does_not_wait() {
        let mut player = Player::new(false, Vec::new());
        player.go(0.5, going(Vec2::ZERO, 0.0));
        let (clip, _) = player.go(1.5 / 60.0, going(Vec2::new(4.0, 0.0), 0.0));
        assert_ne!(clip, 0, "at the next frame it goes");
        assert!(player.out.root_cut.is_some_and(|seconds| seconds > 0.0));
    }

    #[test]
    fn a_parameter_asks_for_a_tag() {
        use oxide_protocol::animation::ParamValue;
        let mut player = Player::new(false, vec![(0.0, 1.0, 1)]);
        let time = |player: &Player| (player.out.contributions[0].clip, player.out.contributions[0].cursor.time);
        player.go(0.3, going(Vec2::ZERO, 0.0));
        assert!(time(&player).0 != 0 || time(&player).1 >= 1.0, "{:?}", time(&player));
        player.params[0] = ParamValue::Bool(true);
        player.go(0.3, going(Vec2::ZERO, 0.0));
        assert!(time(&player).0 == 0 && time(&player).1 <= 1.1, "{:?}", time(&player));
    }

    /// How long a search takes in ten minutes of movement: `cargo test --release -- --ignored`.
    #[test]
    #[ignore = "a measure"]
    fn the_time_of_a_search() {
        let clips: Vec<_> = (0..60).map(|k| walker(10.0, (k % 12) as f32 * 0.4, (k % 7) as f32 * 0.3 - 0.9)).collect();
        let started = std::time::Instant::now();
        let set = set(&clips, false, Vec::new());
        println!("{} poses, {} KB, made in {:?}", set.rows(), set.bytes() / 1024, started.elapsed());
        let mut query = set.row(5).to_vec();
        let started = std::time::Instant::now();
        let mut sum = 0.0;
        for k in 0..2000 {
            query.copy_from_slice(set.row((k * 9) % set.rows()));
            set.want_way(&going(Vec2::new((k % 9) as f32 * 0.6, (k % 5) as f32 * 0.3 - 0.6), (k % 7) as f32 * 0.4 - 1.2), &mut query);
            sum += set.search(&query, 0, 0, &[], false, FAR).cost;
        }
        println!("a search: {:.1} µs ({sum})", started.elapsed().as_secs_f64() * 1e6 / 2000.0);
    }
}
