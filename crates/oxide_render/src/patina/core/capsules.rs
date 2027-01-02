//! The shadow that a character leaves in the light from all around, worked out from a few
//! capsules on its bones: how they are fitted to a mesh with a skin, and how much light one of
//! them hides. `shaders/body_shadows.wesl` has the same formulas, and the tests here check them
//! against an integral over the hemisphere.
//!
//! The fit ([`fit`]), the closed form ([`Capsule::hides`]) and the single capsule that stands for
//! a whole body from afar ([`Whole`]) are adapted from code under the MIT license: see `NOTICE.md`
//! of this crate.

use std::collections::{BTreeSet, HashMap, HashSet};

use glam::{IVec3, Mat3, Mat4, Vec3};

/// Capsules of a body at most.
pub const MOST_CAPSULES: usize = 15;
/// How far from a body its shadow has faded out, in radii of the body: about four metres for a
/// person, where it hides a hundredth of the light.
pub const REACH: f32 = 4.0;

/// A round limb. Equal ends make a ball.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Capsule {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
}

/// A capsule in the space of the joint that carries it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limb {
    pub joint: u32,
    pub capsule: Capsule,
}

/// A mesh with a skin, one of those that a body is made of.
#[derive(Clone, Debug, Default)]
pub struct Piece {
    pub positions: Vec<Vec3>,
    /// Per vertex, the joints of the skin that move it and how much.
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub triangles: Vec<u32>,
    /// Per joint of the skin, from the mesh to the joint at rest.
    pub inverse_binds: Vec<Mat4>,
    /// Per joint of the skin, which joint of the body it is.
    pub skeleton: Vec<u32>,
}

impl Capsule {
    /// The point of the axis nearest to `p`.
    fn nearest(&self, p: Vec3) -> Vec3 {
        let axis = self.b - self.a;
        let square = axis.length_squared();
        self.a + axis * if square > 1e-8 { ((p - self.a).dot(axis) / square).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// From the axis, not from the skin.
    pub fn distance(&self, p: Vec3) -> f32 {
        self.nearest(p).distance(p)
    }

    /// The share of an evenly bright hemisphere around `n` that this capsule hides from `p`,
    /// weighted by the cosine as a surface that scatters weighs it, and the direction in which
    /// it stands. Exact for a long thin limb; its round end counts as the ball nearest to `p`.
    pub fn hides(&self, p: Vec3, n: Vec3) -> (f32, Vec3) {
        let (axis, d, r) = (self.b - self.a, self.a - p, self.radius);
        let length = axis.length();
        let u = if length > 1e-4 { axis / length } else { Vec3::ZERO };
        let along = d.dot(u);
        let nearest = d + u * (-along).clamp(0.0, length);
        let l = nearest.length().max(1e-4);
        let to_nearest = nearest / l;
        let ball = n.dot(to_nearest).max(0.0) * (r * r / (l * l)).min(1.0);
        if length <= 1e-4 {
            return (ball, to_nearest);
        }
        let across = d - along * u;
        let h = across.length().max(r);
        let (above, rise) = (n.dot(across), n.dot(u));
        let (mut low, mut high) = (along - 0.5 * r, along + length + 0.5 * r);
        // Only what is above the horizon of the surface.
        if rise > 1e-4 {
            low = low.max(-above / rise);
        } else if rise < -1e-4 {
            high = high.min(-above / rise);
        } else if above <= 0.0 {
            return (ball, to_nearest);
        }
        if high <= low {
            return (ball, to_nearest);
        }
        let h2 = h * h;
        let (ql, qh) = (h2 + low * low, h2 + high * high);
        let slab = (above * ((high / qh - low / ql) + ((high / h).atan() - (low / h).atan()) / h) / h2 + rise * (1.0 / ql - 1.0 / qh)) * r * h
            / std::f32::consts::PI;
        // Between its nearest point, that hides the most, and the middle of what is seen of it.
        let middle = across + u * (0.5 * (low + high));
        let toward = (to_nearest + middle / middle.length().max(1e-4)).normalize_or(to_nearest);
        (slab.max(ball).clamp(0.0, 1.0), toward)
    }
}

/// Where the light around a surface mostly comes from: its radiance is taken as `1 + lean · direction`,
/// times its mean, so the length is 0 for an even light and never above 1. `sum` is the light of
/// the rays of a probe, `moment` the same with their directions; they go over the hemisphere of
/// `normal`, or all around where it is zero.
pub fn lean(sum: f32, moment: Vec3, normal: Vec3) -> Vec3 {
    if sum <= 1e-9 {
        return Vec3::ZERO;
    }
    let mean = moment / sum;
    let lean = if normal.length_squared() < 0.5 {
        3.0 * mean
    } else {
        // An even light over the hemisphere alone gives a mean direction too, half the normal:
        // what is more or less than that is the lean along it.
        let up = mean.dot(normal);
        let held = up.clamp(1.0 / 3.0, 5.0 / 9.0);
        let along = (held - 0.5) / (1.0 / 3.0 - 0.5 * held);
        normal * along + (mean - normal * up) * 3.0 * (1.0 + 0.5 * along)
    };
    lean / lean.length().max(1.0)
}

/// The share of the light on a surface that goes with a `hidden` share of its hemisphere, in the
/// direction `toward`, when the light leans.
pub fn share_of_light(hidden: f32, toward: Vec3, normal: Vec3, lean: Vec3) -> f32 {
    (hidden * (1.0 + lean.dot(toward)).max(0.0) / (1.0 + lean.dot(normal) * 2.0 / 3.0)).clamp(0.0, 1.0)
}

/// One capsule around a body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Whole {
    /// It holds all the capsules of the body.
    pub around: Capsule,
    /// The radius with which its axis hides, from afar, as much light as all of them.
    pub thick: f32,
    /// How far from the axis it begins to stand for them.
    pub start: f32,
}

impl Whole {
    pub fn of(capsules: &[Capsule]) -> Self {
        let ends = || capsules.iter().flat_map(|capsule| [(capsule.a, capsule.radius), (capsule.b, capsule.radius)]);
        let mean = ends().map(|(p, _)| p).sum::<Vec3>() / (2 * capsules.len()).max(1) as f32;
        let axis = longest(ends().map(|(p, _)| p - mean));
        let (mut bottom, mut top, mut wide) = (f32::MAX, f32::MIN, 0.0f32);
        for (p, radius) in ends() {
            let along = (p - mean).dot(axis);
            bottom = bottom.min(along - radius);
            top = top.max(along + radius);
            wide = wide.max((p - mean).distance(along * axis) + radius);
        }
        let (half, middle) = ((0.5 * (top - bottom) - wide).max(0.0), mean + axis * (0.5 * (top + bottom)));
        let mut around = Capsule { a: middle - axis * half, b: middle + axis * half, radius: 0.0 };
        around.radius = ends().map(|(p, radius)| around.distance(p) + radius).fold(0.0, f32::max);
        // As much as they hide from four sides, a little past where it takes their place.
        let start = 1.5 * (half + around.radius);
        let side = axis.any_orthonormal_vector();
        let (mut all, mut one) = (0.0, 0.0);
        for to in [side, -side, axis.cross(side), side.cross(axis)] {
            let p = middle + to * (1.25 * start);
            all += 1.0 - capsules.iter().map(|capsule| 1.0 - capsule.hides(p, -to).0).product::<f32>();
            one += around.hides(p, -to).0;
        }
        Self { around, thick: around.radius * (all / f32::max(one, 1e-6)).clamp(0.05, 1.0), start }
    }

    pub fn center(&self) -> Vec3 {
        0.5 * (self.around.a + self.around.b)
    }

    /// Of the ball that holds the body.
    pub fn radius(&self) -> f32 {
        0.5 * self.around.a.distance(self.around.b) + self.around.radius
    }

    /// Metres from the body where its shadow ends.
    pub fn reach(&self) -> f32 {
        REACH * self.radius()
    }
}

/// The longest direction of some points around the origin.
fn longest(points: impl Iterator<Item = Vec3>) -> Vec3 {
    let spread = points.fold(Mat3::ZERO, |spread, p| spread + Mat3::from_cols(p * p.x, p * p.y, p * p.z));
    let diagonal = Vec3::new(spread.x_axis.x, spread.y_axis.y, spread.z_axis.z);
    // (Z where the points have no direction: a person stands.)
    let mut axis = if diagonal.x > diagonal.y && diagonal.x > diagonal.z {
        Vec3::X
    } else if diagonal.y > diagonal.z {
        Vec3::Y
    } else {
        Vec3::Z
    };
    for _ in 0..24 {
        match (spread * axis).try_normalize() {
            Some(next) => axis = next,
            None => break,
        }
    }
    axis
}

/// A capsule laid on some points.
#[derive(Clone, Copy, Debug, Default)]
struct Wrap {
    capsule: Capsule,
    /// The squared distances of the points from its surface, added up.
    miss: f32,
}

/// The axis along the longest direction of the points, the radius their middle distance from it.
fn wrap(one: &[Vec3], two: &[Vec3]) -> Wrap {
    let points = || one.iter().chain(two).copied();
    let count = one.len() + two.len();
    if count == 0 {
        return Wrap::default();
    }
    let center = points().sum::<Vec3>() / count as f32;
    let axis = longest(points().map(|p| p - center));
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    let mut distances: Vec<f32> = points()
        .map(|p| {
            let along = (p - center).dot(axis);
            (low, high) = (low.min(along), high.max(along));
            (p - center).distance(along * axis)
        })
        .collect();
    let radius = *distances.select_nth_unstable_by(count / 2, f32::total_cmp).1;
    // The round ends are inside the mesh. A short thick shape is a ball.
    let (mut start, mut end) = (low + radius, high - radius);
    if start >= end {
        (start, end) = (0.5 * (low + high), 0.5 * (low + high));
    }
    let capsule = Capsule { a: center + axis * start, b: center + axis * end, radius };
    let miss = points().map(|p| (capsule.distance(p) - radius).powi(2)).sum();
    Wrap { capsule, miss }
}

/// Joints that share a capsule, linked as in the skeleton: two that are linked may become one.
#[derive(Default)]
struct Group {
    points: Vec<Vec3>,
    wrap: Wrap,
    center: Vec3,
    /// The joint that moves most of the points, and how many it moves.
    joint: usize,
    moved: usize,
    links: BTreeSet<usize>,
}

impl Group {
    fn settle(&mut self) {
        self.center = self.points.iter().sum::<Vec3>() / self.points.len().max(1) as f32;
        self.wrap = wrap(&self.points, &[]);
    }
}

struct Groups(Vec<Group>);

impl Groups {
    fn link(&mut self, a: usize, b: usize) {
        self.0[a].links.insert(b);
        self.0[b].links.insert(a);
    }

    fn unlink(&mut self, at: usize) -> BTreeSet<usize> {
        let links = std::mem::take(&mut self.0[at].links);
        for other in &links {
            self.0[*other].links.remove(&at);
        }
        links
    }

    /// Links what a joint that moves nothing held together, the nearest first.
    fn bridge(&mut self, mut open: BTreeSet<usize>) {
        let mut done: Vec<usize> = open.pop_first().into_iter().collect();
        while !open.is_empty() {
            let (mut best, mut pair) = (f32::INFINITY, None);
            for a in &done {
                for b in &open {
                    let gap = self.0[*a].center.distance(self.0[*b].center);
                    if gap < best || pair.is_none() {
                        (best, pair) = (gap, Some((*a, *b)));
                    }
                }
            }
            let Some((from, to)) = pair else { return };
            self.link(from, to);
            done.push(to);
            open.remove(&to);
        }
    }

    fn join(&mut self, to: usize, from: usize) {
        let gone = std::mem::take(&mut self.0[from].points);
        let (joint, moved) = (self.0[from].joint, self.0[from].moved);
        let group = &mut self.0[to];
        group.points.extend(gone);
        if moved > group.moved {
            (group.joint, group.moved) = (joint, moved);
        }
        for other in self.unlink(from) {
            if other != to {
                self.link(to, other);
            }
        }
        self.0[to].settle();
    }

    /// What is lost when two groups become one.
    fn loss(&self, a: usize, b: usize) -> f32 {
        let (a, b) = (&self.0[a], &self.0[b]);
        // A straight knee looks like one limb until it bends: what the smaller side would miss
        // when it turns by half a radian about the end that meets the larger one.
        let (small, large) = if a.points.len() < b.points.len() { (a, b) } else { (b, a) };
        let Capsule { a: near, b: far, .. } = small.wrap.capsule;
        let (hinge, other) = if near.distance(large.center) < far.distance(large.center) { (near, far) } else { (far, near) };
        let along = (other - hinge).normalize_or_zero();
        let bend: f32 = small.points.iter().map(|p| 0.23 * (*p - hinge).dot(along).max(0.0).powi(2)).sum();
        // A centimetre matters more on a foot than on a trunk.
        let thin = a.wrap.capsule.radius.min(b.wrap.capsule.radius).max(1e-6);
        (wrap(&a.points, &b.points).miss - a.wrap.miss - b.wrap.miss + bend) / thin
    }
}

/// The mesh of a body at rest, each vertex with the joint that moves it the most.
struct Rest {
    vertices: Vec<(usize, Vec3)>,
    triangles: Vec<u32>,
    /// Per joint of the body, from this space to the joint.
    joint_from_rest: Vec<Mat4>,
}

/// Puts the pieces of a body together, at rest. Each has a space of its own: two of them agree on
/// where a joint that they share is.
fn at_rest(pieces: &[Piece], joints: usize) -> Rest {
    let usable = |matrix: &Mat4| matrix.is_finite() && matrix.determinant().abs() > 1e-20;
    let mut places: Vec<Option<Mat4>> = vec![None; joints];
    let mut left: Vec<&Piece> = pieces.iter().collect();
    let mut rest = Rest { vertices: Vec::new(), triangles: Vec::new(), joint_from_rest: Vec::new() };
    while !left.is_empty() {
        let shared = |piece: &Piece| {
            piece.skeleton.iter().zip(&piece.inverse_binds).find_map(|(joint, bind)| {
                let place = (*places.get(*joint as usize)?)?;
                usable(bind).then(|| place.inverse() * *bind)
            })
        };
        let (at, rest_from_piece) = left.iter().enumerate().find_map(|(at, piece)| Some((at, shared(piece)?))).unwrap_or((0, Mat4::IDENTITY));
        let piece = left.remove(at);
        let piece_from_rest = rest_from_piece.inverse();
        for (joint, bind) in piece.skeleton.iter().zip(&piece.inverse_binds) {
            if let Some(place) = places.get_mut(*joint as usize).filter(|place| place.is_none() && usable(bind)) {
                *place = Some(*bind * piece_from_rest);
            }
        }
        let first = rest.vertices.len() as u32;
        let count = piece.positions.len().min(piece.joints.len()).min(piece.weights.len());
        rest.vertices.extend((0..count).map(|index| {
            let (slot, _) = piece.weights[index].iter().enumerate().fold((0, f32::MIN), |best, (slot, weight)| if *weight > best.1 { (slot, *weight) } else { best });
            let joint = piece.skeleton.get(piece.joints[index][slot] as usize).map_or(usize::MAX, |joint| *joint as usize);
            (joint, rest_from_piece.transform_point3(piece.positions[index]))
        }));
        let whole = piece.triangles.as_chunks::<3>().0.iter().filter(|triangle| triangle.iter().all(|index| (*index as usize) < count));
        rest.triangles.extend(whole.flatten().map(|index| first + index));
    }
    rest.joint_from_rest = places.into_iter().map(Option::unwrap_or_default).collect();
    rest
}

/// Wraps the meshes of a body in `most` capsules at most, each carried by a joint and in the space
/// of it. `parents` has the joints of the body, each with the one above it.
///
/// Each joint has the capsule that fits the surface it moves, clothes included; then the
/// neighbours that lose the least shape become one until they are few enough, so the fingers end
/// up in a hand. It takes some milliseconds: not in a frame. Empty for a mesh that no joint moves.
pub fn fit(pieces: &[Piece], parents: &[Option<u32>], most: usize) -> Vec<Limb> {
    let joints = parents.len();
    let rest = at_rest(pieces, joints);
    let corners = || rest.triangles.iter().map(|index| rest.vertices[*index as usize].1);
    let (low, high) = corners().fold((Vec3::MAX, Vec3::MIN), |(low, high), p| (low.min(p), high.max(p)));
    let size = low.distance(high);
    if most == 0 || rest.triangles.is_empty() || !size.is_finite() || size <= 0.0 {
        return Vec::new();
    }
    // Points spread evenly on the surface: a button with many triangles weighs no more than plain
    // cloth, and a coarse mesh has the same limbs as a fine one. Each follows its nearest corner.
    let cell = size / 100.0;
    let mut points: Vec<Vec<Vec3>> = vec![Vec::new(); joints];
    let mut seen: HashSet<(usize, IVec3)> = HashSet::new();
    for triangle in rest.triangles.as_chunks::<3>().0 {
        let [a, b, c] = triangle.map(|index| rest.vertices[index as usize]);
        let longest = a.1.distance(b.1).max(b.1.distance(c.1)).max(c.1.distance(a.1));
        let steps = ((longest / cell).ceil() as i32).clamp(1, 100);
        for u in 0..steps {
            for v in 0..steps - u {
                let (x, y) = ((u as f32 + 1.0 / 3.0) / steps as f32, (v as f32 + 1.0 / 3.0) / steps as f32);
                let z = 1.0 - x - y;
                let p = a.1 * x + b.1 * y + c.1 * z;
                let joint = if x >= y && x >= z { a.0 } else if y >= z { b.0 } else { c.0 };
                if joint < joints && seen.insert((joint, ((p - low) / cell).as_ivec3())) {
                    points[joint].push(p);
                }
            }
        }
    }
    let above = |joint: usize| parents[joint].map(|parent| parent as usize).filter(|parent| *parent < joints && *parent != joint);
    give_twists_to_their_limb(&mut points, above, 0.01 * size);

    let mut groups = Groups((0..joints).map(|_| Group::default()).collect());
    let total: usize = points.iter().map(Vec::len).sum();
    for (joint, points) in points.into_iter().enumerate() {
        let group = &mut groups.0[joint];
        (group.joint, group.moved, group.points) = (joint, points.len(), points);
        group.settle();
        if let Some(parent) = above(joint) {
            groups.link(joint, parent);
        }
    }
    let empty = |groups: &Groups, at: usize| groups.0[at].points.is_empty();
    for at in 0..joints {
        if !empty(&groups, at) {
            continue;
        }
        // An empty neighbour has its own turn: it takes the links of this one.
        let links = groups.unlink(at);
        match links.iter().copied().find(|other| empty(&groups, *other)) {
            Some(next) => links.iter().filter(|other| **other != next).for_each(|other| groups.link(*other, next)),
            None => groups.bridge(links),
        }
    }
    // Skeletons that share no joint end up in one list all the same.
    let mut reached = vec![false; joints];
    let mut roots = Vec::new();
    for at in 0..joints {
        if reached[at] || empty(&groups, at) {
            continue;
        }
        roots.push(at);
        let mut open = vec![at];
        while let Some(at) = open.pop() {
            if !std::mem::replace(&mut reached[at], true) {
                open.extend(&groups.0[at].links);
            }
        }
    }
    for root in roots.iter().skip(1) {
        groups.link(roots[0], *root);
    }

    let mut left = groups.0.iter().filter(|group| !group.points.is_empty()).count();
    // Specks first, as the joints of a face: each goes into the group beside it.
    while left > most {
        let speck = (0..joints).filter(|at| !empty(&groups, *at) && groups.0[*at].points.len() * 200 < total).min_by_key(|at| groups.0[*at].points.len());
        let Some(speck) = speck else { break };
        let center = groups.0[speck].center;
        let beside = groups.0[speck].links.iter().copied().min_by(|a, b| groups.0[*a].center.distance(center).total_cmp(&groups.0[*b].center.distance(center)));
        let Some(beside) = beside else { break };
        groups.join(beside, speck);
        left -= 1;
    }
    // Then the two that one capsule follows best.
    let mut losses: HashMap<(usize, usize), f32> = HashMap::new();
    while left > most {
        let mut best: Option<((usize, usize), f32)> = None;
        for a in 0..joints {
            for b in groups.0[a].links.range(a + 1..) {
                let loss = *losses.entry((a, *b)).or_insert_with(|| groups.loss(a, *b));
                if best.is_none_or(|(_, least)| loss < least) {
                    best = Some(((a, *b), loss));
                }
            }
        }
        let Some(((to, from), _)) = best else { break };
        groups.join(to, from);
        losses.retain(|(a, b), _| ![to, from].contains(a) && ![to, from].contains(b));
        left -= 1;
    }
    groups
        .0
        .iter()
        .filter(|group| !group.points.is_empty())
        .map(|group| {
            let (joint_from_rest, capsule) = (rest.joint_from_rest[group.joint], group.wrap.capsule);
            let capsule = Capsule {
                a: joint_from_rest.transform_point3(capsule.a),
                b: joint_from_rest.transform_point3(capsule.b),
                // (A mesh as flat as a sheet has no radius at all.)
                radius: capsule.radius.max(size * 1e-3) * joint_from_rest.determinant().abs().cbrt(),
            };
            Limb { joint: group.joint as u32, capsule }
        })
        .collect()
}

/// What a joint without children moves goes to the joint above it where one capsule still fits
/// both: joints for the twist or the correction of a limb are that limb.
fn give_twists_to_their_limb(points: &mut [Vec<Vec3>], above: impl Fn(usize) -> Option<usize>, slack: f32) {
    let mut has_children = vec![false; points.len()];
    for joint in 0..points.len() {
        if let Some(parent) = above(joint) {
            has_children[parent] = true;
        }
    }
    for joint in (0..points.len()).rev() {
        let Some(parent) = above(joint).filter(|_| !has_children[joint] && !points[joint].is_empty()) else { continue };
        let (own, other) = (&points[joint], &points[parent]);
        let loss = if other.is_empty() { 0.0 } else { wrap(own, other).miss - wrap(own, &[]).miss - wrap(other, &[]).miss };
        if loss <= slack * slack * own.len() as f32 {
            let own = std::mem::take(&mut points[joint]);
            points[parent].extend(own);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{PI, TAU};

    /// The same share of the light as [`Capsule::hides`], counted ray by ray. `radiance` is the
    /// light of a direction.
    fn counted(capsule: &Capsule, n: Vec3, radiance: impl Fn(Vec3) -> f32) -> f32 {
        const SIDE: usize = 192;
        let (x, y) = n.any_orthonormal_pair();
        let (mut hidden, mut all) = (0.0, 0.0);
        for i in 0..SIDE * SIDE {
            let (u, v) = (((i % SIDE) as f32 + 0.5) / SIDE as f32, ((i / SIDE) as f32 + 0.5) / SIDE as f32);
            // As many rays as the cosine weighs.
            let (sin, cos) = (TAU * v).sin_cos();
            let ray = (x * cos + y * sin) * u.sqrt() + n * (1.0 - u).sqrt();
            let light = radiance(ray);
            all += light;
            // The ray and the axis come nearest to each other, each inside its own length.
            let (axis, from) = (capsule.b - capsule.a, -capsule.a);
            let (square, across) = (axis.length_squared(), axis.dot(ray));
            let mut s = ((axis.dot(from) - across * ray.dot(from)) / (square - across * across).max(1e-9)).clamp(0.0, 1.0);
            let mut t = 0.0;
            for _ in 0..3 {
                t = (capsule.a + axis * s).dot(ray).max(0.0);
                s = ((ray * t + from).dot(axis) / square.max(1e-9)).clamp(0.0, 1.0);
            }
            if (ray * t).distance(capsule.a + axis * s) < capsule.radius {
                hidden += light;
            }
        }
        hidden / all
    }

    fn limbs() -> [Capsule; 8] {
        let capsule = |a: [f32; 3], b: [f32; 3], radius| Capsule { a: a.into(), b: b.into(), radius };
        [
            capsule([0.3, 0.0, 0.1], [0.3, 0.0, 0.9], 0.08),
            capsule([1.0, 0.0, 0.1], [1.0, 0.0, 1.6], 0.1),
            capsule([-0.9, 0.0, 0.4], [0.9, 0.0, 0.4], 0.15),
            capsule([0.0, 0.0, 1.0], [0.0, 0.0, 1.5], 0.18),
            capsule([0.5, 0.0, 0.5], [0.5, 0.0, 0.5], 0.2),
            // Half of it is below the surface.
            capsule([0.5, 0.0, -0.5], [0.5, 0.0, 0.5], 0.1),
            capsule([0.2, 0.1, 0.3], [1.0, 0.6, 1.2], 0.1),
            capsule([3.0, 0.0, 0.2], [3.0, 0.0, 1.6], 0.25),
        ]
    }

    #[test]
    fn a_capsule_hides_what_the_rays_say() {
        for capsule in limbs() {
            let (hidden, toward) = capsule.hides(Vec3::ZERO, Vec3::Z);
            let counted = counted(&capsule, Vec3::Z, |_| 1.0);
            assert!((hidden - counted).abs() < 0.01, "{capsule:?}: {hidden}, {counted}");
            assert!(toward.is_normalized());
        }
        // Behind the surface, and under the horizon.
        let under = Capsule { a: Vec3::new(0.0, 0.0, -1.0), b: Vec3::new(1.0, 0.0, -1.0), radius: 0.2 };
        assert_eq!(under.hides(Vec3::ZERO, Vec3::Z).0, 0.0);
    }

    #[test]
    fn a_light_that_leans_throws_the_shadow_away_from_itself() {
        for lean in [Vec3::new(0.8, 0.0, 0.0), Vec3::new(-0.8, 0.0, 0.0), Vec3::new(0.4, 0.3, 0.3)] {
            for capsule in limbs() {
                let (hidden, toward) = capsule.hides(Vec3::ZERO, Vec3::Z);
                let share = share_of_light(hidden, toward, Vec3::Z, lean);
                let counted = counted(&capsule, Vec3::Z, |ray| (1.0 + lean.dot(ray)).max(0.0));
                assert!((share - counted).abs() < 0.05, "{lean} {capsule:?}: {share}, {counted}");
            }
        }
        let leg = limbs()[0];
        let (hidden, toward) = leg.hides(Vec3::ZERO, Vec3::Z);
        let share = |x: f32| share_of_light(hidden, toward, Vec3::Z, Vec3::X * x);
        assert!(share(0.8) > 1.5 * hidden && share(-0.8) < 0.5 * hidden);
        assert_eq!(share(0.0), hidden);
    }

    #[test]
    fn the_lean_comes_back_from_the_rays() {
        let n = Vec3::new(0.3, -0.2, 0.9).normalize();
        for wanted in [Vec3::ZERO, Vec3::new(0.5, 0.0, 0.0), Vec3::new(-0.3, 0.6, 0.2), n * 0.9, n * -0.7] {
            for around in [false, true] {
                let (mut sum, mut moment) = (0.0, Vec3::ZERO);
                for i in 0..40_000 {
                    let (z, turn) = (1.0 - (i as f32 + 0.5) / 20_000.0, i as f32 * 2.399_963_2);
                    let mut ray = Vec3::new((1.0 - z * z).sqrt() * turn.cos(), (1.0 - z * z).sqrt() * turn.sin(), z);
                    if !around && ray.dot(n) < 0.0 {
                        ray -= 2.0 * ray.dot(n) * n;
                    }
                    let light = 1.0 + wanted.dot(ray);
                    sum += light;
                    moment += light * ray;
                }
                let found = lean(sum, moment, if around { Vec3::ZERO } else { n });
                assert!(found.distance(wanted) < 0.02, "{wanted} {around}: {found}");
            }
        }
        assert_eq!(lean(0.0, Vec3::ZERO, Vec3::Z), Vec3::ZERO);
        // All the light from one side.
        assert!(lean(1.0, Vec3::X, Vec3::Z).length() <= 1.0 + 1e-6);
    }

    /// A tube from `a` to `b` around the axis, moved by `joint` of the skin.
    fn tube(piece: &mut Piece, a: Vec3, b: Vec3, radius: f32, joint: u16) {
        const AROUND: u32 = 12;
        let first = piece.positions.len() as u32;
        let (x, y) = (b - a).normalize().any_orthonormal_pair();
        for k in 0..AROUND {
            let (sin, cos) = (k as f32 / AROUND as f32 * 2.0 * PI).sin_cos();
            let out = (x * cos + y * sin) * radius;
            piece.positions.extend([a + out, b + out]);
            piece.joints.extend([[joint, 0, 0, 0]; 2]);
            piece.weights.extend([[1.0, 0.0, 0.0, 0.0]; 2]);
            let (now, next) = (first + 2 * k, first + 2 * ((k + 1) % AROUND));
            piece.triangles.extend([now, next, now + 1, now + 1, next, next + 1]);
        }
    }

    /// The joints of a small person: where each one is, the one above it and how thick its limb is.
    fn person() -> (Vec<(Vec3, Vec3, f32)>, Vec<Option<u32>>) {
        let bone = |a: [f32; 3], b: [f32; 3], radius: f32| (Vec3::from(a), Vec3::from(b), radius);
        let limbs = vec![
            bone([0.0, 0.0, 0.95], [0.0, 0.0, 1.45], 0.16),
            bone([0.0, 0.0, 1.5], [0.0, 0.0, 1.8], 0.1),
            bone([0.0, 0.1, 0.9], [0.0, 0.1, 0.5], 0.08),
            bone([0.0, 0.1, 0.48], [0.0, 0.1, 0.1], 0.06),
            bone([0.0, 0.1, 0.05], [0.22, 0.1, 0.05], 0.04),
            bone([0.0, -0.1, 0.9], [0.0, -0.1, 0.5], 0.08),
            bone([0.0, -0.1, 0.48], [0.0, -0.1, 0.1], 0.06),
            bone([0.0, -0.1, 0.05], [0.22, -0.1, 0.05], 0.04),
            bone([0.0, 0.2, 1.4], [0.0, 0.5, 1.4], 0.05),
            bone([0.0, 0.52, 1.4], [0.0, 0.8, 1.4], 0.04),
            bone([0.0, 0.85, 1.4], [0.0, 0.85, 1.2], 0.04),
        ];
        (limbs, [None, Some(0), Some(0), Some(2), Some(3), Some(0), Some(5), Some(6), Some(0), Some(8), Some(9)].to_vec())
    }

    fn body(limbs: &[(Vec3, Vec3, f32)]) -> Piece {
        let mut piece = Piece { skeleton: (0..limbs.len() as u32).collect(), ..Default::default() };
        for (joint, (a, b, radius)) in limbs.iter().enumerate() {
            tube(&mut piece, *a, *b, *radius, joint as u16);
            piece.inverse_binds.push(Mat4::from_translation(-*a));
        }
        piece
    }

    #[test]
    fn every_limb_has_its_capsule() {
        let (limbs, parents) = person();
        let fitted = fit(&[body(&limbs)], &parents, MOST_CAPSULES);
        assert_eq!(fitted.len(), limbs.len());
        for limb in &fitted {
            let (a, b, radius) = limbs[limb.joint as usize];
            assert!((limb.capsule.radius - radius).abs() < 0.15 * radius, "{limb:?}");
            // In the space of the joint, which starts where the limb does.
            let inside = Capsule { a: Vec3::ZERO, b: b - a, radius };
            for end in [limb.capsule.a, limb.capsule.b] {
                assert!(inside.distance(end) < 0.2 * radius, "{limb:?}");
            }
        }
        assert!(fit(&[], &parents, MOST_CAPSULES).is_empty());
        assert!(fit(&[body(&limbs)], &[], MOST_CAPSULES).is_empty());
    }

    #[test]
    fn fewer_capsules_stay_around_the_vertices() {
        let (limbs, parents) = person();
        let piece = body(&limbs);
        for (most, within) in [(1, 0.3), (3, 0.15), (6, 0.07), (11, 0.04)] {
            let fitted = fit(std::slice::from_ref(&piece), &parents, most);
            assert_eq!(fitted.len(), most);
            let capsules: Vec<Capsule> = fitted
                .iter()
                .map(|limb| {
                    let at = limbs[limb.joint as usize].0;
                    Capsule { a: limb.capsule.a + at, b: limb.capsule.b + at, ..limb.capsule }
                })
                .collect();
            let off = |p: &Vec3| capsules.iter().map(|capsule| (capsule.distance(*p) - capsule.radius).abs()).fold(f32::MAX, f32::min);
            let mean = piece.positions.iter().map(off).sum::<f32>() / piece.positions.len() as f32;
            assert!(mean < within, "{most}: {mean}");
        }
    }

    #[test]
    fn a_twist_joint_is_part_of_its_limb() {
        let mut piece = Piece { skeleton: vec![0, 1], inverse_binds: vec![Mat4::IDENTITY; 2], ..Default::default() };
        tube(&mut piece, Vec3::ZERO, Vec3::Z * 0.5, 0.1, 0);
        tube(&mut piece, Vec3::Z * 0.5, Vec3::Z, 0.1, 1);
        let fitted = fit(&[piece], &[None, Some(0)], MOST_CAPSULES);
        assert_eq!(fitted.len(), 1);
        assert!(fitted[0].capsule.a.distance(fitted[0].capsule.b) > 0.7);
    }

    /// The head of a character is often a mesh of its own, with its own space and its own list
    /// of joints.
    #[test]
    fn the_pieces_of_a_body_meet_at_the_joints_they_share() {
        let (limbs, parents) = person();
        let whole = body(&limbs);
        let mut trunk = body(&limbs[..1]);
        trunk.skeleton = vec![0];
        let mut rest = Piece::default();
        // In centimetres, somewhere else.
        let rest_from_body = Mat4::from_translation(Vec3::new(5.0, -3.0, 2.0)) * Mat4::from_scale(Vec3::splat(100.0));
        for (joint, (a, b, radius)) in limbs.iter().enumerate() {
            rest.skeleton.push(joint as u32);
            rest.inverse_binds.push(Mat4::from_translation(-*a) * rest_from_body.inverse());
            if joint > 0 {
                tube(&mut rest, rest_from_body.transform_point3(*a), rest_from_body.transform_point3(*b), radius * 100.0, joint as u16);
            }
        }
        let (one, two) = (fit(&[whole], &parents, MOST_CAPSULES), fit(&[trunk, rest], &parents, MOST_CAPSULES));
        assert_eq!(one.len(), two.len());
        for (one, two) in one.iter().zip(&two) {
            assert_eq!(one.joint, two.joint);
            let same = |a: Vec3, b: Vec3| one.capsule.a.distance(a) < 0.02 && one.capsule.b.distance(b) < 0.02;
            assert!(same(two.capsule.a, two.capsule.b) || same(two.capsule.b, two.capsule.a), "{one:?} {two:?}");
            assert!((one.capsule.radius - two.capsule.radius).abs() < 0.01, "{one:?} {two:?}");
        }
    }

    #[test]
    fn one_capsule_stands_for_a_body_from_afar() {
        let (limbs, _) = person();
        let capsules: Vec<Capsule> = limbs.iter().map(|(a, b, radius)| Capsule { a: *a, b: *b, radius: *radius }).collect();
        let whole = Whole::of(&capsules);
        for capsule in &capsules {
            for end in [capsule.a, capsule.b] {
                assert!(whole.around.distance(end) + capsule.radius <= whole.around.radius + 1e-4);
                assert!(whole.center().distance(end) + capsule.radius <= whole.radius() + 1e-4);
            }
        }
        let far = Capsule { radius: whole.thick, ..whole.around };
        for p in [Vec3::new(1.6 * whole.start, 0.0, 0.0), Vec3::new(0.0, 2.0 * whole.start, 0.0), Vec3::new(-1.3 * whole.start, 0.5, 0.0)] {
            let all = 1.0 - capsules.iter().map(|capsule| 1.0 - capsule.hides(p, Vec3::Z).0).product::<f32>();
            assert!((far.hides(p, Vec3::Z).0 - all).abs() < 0.01, "{p}: {} {all}", far.hides(p, Vec3::Z).0);
        }
        // Where the shadow ends there was little of it left.
        let edge = whole.center() + Vec3::X * (whole.around.radius + whole.reach());
        assert!(far.hides(Vec3::new(edge.x, edge.y, 0.0), Vec3::Z).0 < 0.02);
        // Nobody: no numbers that are not numbers.
        assert!(Whole::of(&[Capsule::default()]).thick.is_finite());
    }
}
