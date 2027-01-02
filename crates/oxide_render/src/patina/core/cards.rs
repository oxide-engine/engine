//! Card generation for a mesh (ch. 02, "Build-time card generation").
//!
//! A card is an oriented box in mesh space, axis-aligned, that looks in one of
//! the 6 directions: its orthographic projection captures a part of the
//! surface. The algorithm follows the specification:
//! 1. grid of 10 cm voxels (at most 64 per side);
//! 2. surfels: for each column of the grid 32 rays along the direction, which
//!    cross all the intersections; those inside the geometry are discarded
//!    (hemispherical test);
//! 3. clusters: for each direction the outer card, then the inner ones
//!    greedily as long as valid ones remain;
//! 4. at most 12 cards per mesh.

use super::bvh::{TriangleBvh, Vec3, add, dot, length_sq, scale, sub};
use rayon::prelude::*;

/// Voxel of the grid (10 units of the specification).
pub const TARGET_VOXEL: f32 = super::units::CARD_BUILD_VOXEL;
pub const DEFAULT_MAX_VOXELS: u32 = 64;
pub const RAYS_PER_COLUMN: u32 = 32;
pub const MAX_SURFELS: usize = 10_000;
/// How much a surface has to face a direction to be seen from there.
pub const NORMAL_THRESHOLD: f32 = 0.25;
/// The same for a coarse card: whatever its normal, a surface faces one of the directions more
/// than this. The side of a hill is seen well from above, and the cards that look at it from
/// the sides were most of those of a terrain.
pub const COARSE_NORMAL_THRESHOLD: f32 = 0.55;
/// How much of its box a card has to fill, used divided by 3.
pub const MIN_DENSITY: f32 = 0.2;
pub const DEFAULT_MAX_CARDS: usize = 12;
/// At most 32 cards per mesh (32-bit mask per direction in the specification).
pub const MAX_CARDS: usize = 32;

/// A card in mesh space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub center: Vec3,
    /// Half-extents along the axes of the card: x, y (in the plane), z (normal).
    pub extent: Vec3,
    /// 0 −X, 1 +X, 2 −Y, 3 +Y, 4 −Z, 5 +Z: the direction the card looks in.
    pub direction: u8,
}

impl Card {
    /// The axes of the card in mesh space: x and y in the plane, z = outgoing normal.
    pub fn axes(&self) -> [Vec3; 3] {
        direction_axes(self.direction)
    }

    pub(crate) fn rescale(&mut self, factor: f32) {
        self.center = self.center.map(|x| x * factor);
        self.extent = self.extent.map(|x| x * factor);
    }
}

fn unit(axis: usize) -> Vec3 {
    let mut v = [0.0; 3];
    v[axis] = 1.0;
    v
}

/// Axes (x, y, outgoing normal) of a direction. y is the positive axis Z, Z or Y
/// (for the directions X, Y, Z); x = y × z, the right of the capture camera that
/// looks along −z with y up: it carries `Unmirrored`, so its right is Bevy's
/// `forward × up` and not the engine's `up × forward`.
pub fn direction_axes(direction: u8) -> [Vec3; 3] {
    let axis = (direction / 2) as usize;
    let sign = if direction % 2 == 1 { 1.0 } else { -1.0 };
    let y = unit(if axis == 2 { 1 } else { 2 });
    let z = scale(unit(axis), sign);
    [super::bvh::cross(y, z), y, z]
}

#[derive(Clone, Copy, Debug)]
pub struct CardSettings {
    pub max_cards: usize,
    /// "Generate as if two-sided": only the outer cards (vegetation).
    pub two_sided: bool,
    /// How much a surface has to face a card to ask for it: [`NORMAL_THRESHOLD`], or
    /// [`COARSE_NORMAL_THRESHOLD`].
    pub facing: f32,
}

impl Default for CardSettings {
    fn default() -> Self {
        Self { max_cards: DEFAULT_MAX_CARDS, two_sided: false, facing: NORMAL_THRESHOLD }
    }
}

#[derive(Clone, Copy, Debug)]
struct Surfel {
    coord: [u32; 3],
    min_ray_z: u32,
    coverage: f32,
    weighted: f32,
}

struct Grid {
    min: Vec3,
    voxel: f32,
    size: [u32; 3],
}

/// Basis of a direction: x, y in the plane of the card, z towards the inside of the mesh.
struct Basis {
    x: usize,
    y: usize,
    axis: usize,
    /// +1 if the direction is positive (the column starts from the maximum face).
    positive: bool,
}

impl Basis {
    fn new(direction: u8) -> Self {
        let axis = (direction / 2) as usize;
        let (x, y) = match axis {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        Basis { x, y, axis, positive: direction % 2 == 1 }
    }

    fn depth(&self, grid: &Grid) -> u32 {
        grid.size[self.axis]
    }

    /// Point of the grid in basis coordinates (in voxels, z from the outside).
    fn point(&self, grid: &Grid, x: f32, y: f32, z: f32) -> Vec3 {
        let mut p = grid.min;
        p[self.x] += x * grid.voxel;
        p[self.y] += y * grid.voxel;
        let depth = grid.size[self.axis] as f32 * grid.voxel;
        p[self.axis] += if self.positive { depth - z * grid.voxel } else { z * grid.voxel };
        p
    }

    /// Direction of the rays: towards the inside of the mesh.
    fn inward(&self) -> Vec3 {
        scale(unit(self.axis), if self.positive { -1.0 } else { 1.0 })
    }
}

fn radical_inverse_base2(mut bits: u32) -> f32 {
    bits = bits.reverse_bits();
    bits as f32 * 2.328_306_4e-10
}

fn normalized(v: Vec3) -> Vec3 {
    let len = length_sq(v).sqrt();
    if len > 0.0 { scale(v, 1.0 / len) } else { [0.0, 0.0, 1.0] }
}

/// 32 stratified directions, uniform on the hemisphere of `n`, always the same.
fn hemisphere(n: Vec3, i: u32) -> Vec3 {
    let u = ((i % 4) as f32 + 0.5) / 4.0;
    let v = ((i / 4) as f32 + 0.5) / 8.0;
    let cos_theta = u;
    let sin_theta = (1.0 - u * u).max(0.0).sqrt();
    let phi = v * std::f32::consts::TAU;
    let t = if n[0].abs() > 0.5 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let b1 = normalized(super::bvh::cross(n, t));
    let b2 = super::bvh::cross(n, b1);
    add(add(scale(b1, sin_theta * phi.cos()), scale(b2, sin_theta * phi.sin())), scale(n, cos_theta))
}

/// Surfels of a direction.
fn surfels(bvh: &TriangleBvh, grid: &Grid, direction: u8, &CardSettings { two_sided, facing: least, .. }: &CardSettings) -> Vec<Surfel> {
    let basis = Basis::new(direction);
    let dir = basis.inward();
    let depth = basis.depth(grid);
    let (sx, sy) = (grid.size[basis.x], grid.size[basis.y]);
    let voxel = grid.voxel;
    (0..sx * sy)
        .into_par_iter()
        .flat_map_iter(|column| {
            let (x, y) = (column % sx, column / sx);
            // (z cell, min_ray_z, position, normal)
            let mut samples: Vec<(u32, u32, Vec3, Vec3)> = Vec::new();
            for i in 0..RAYS_PER_COLUMN {
                let jx = (i as f32 + 0.5) / RAYS_PER_COLUMN as f32;
                let jy = radical_inverse_base2(i);
                let origin = basis.point(grid, x as f32 + jx, y as f32 + jy, -2.0);
                let mut last_hit_z: i64 = -2;
                let mut t_near = 0.0;
                let mut skip = u32::MAX;
                let mut guard = 0;
                while last_hit_z + 1 < depth as i64 && guard < 64 {
                    guard += 1;
                    let Some(hit) = bvh.ray_closest(origin, dir, t_near, f32::MAX, skip) else { break };
                    let z = (((hit.t - 2.0 * voxel) / voxel).floor() as i64).clamp(0, depth as i64 - 1);
                    let normal = normalized(bvh.face_normal(hit.triangle));
                    let mut n_dot_d = -dot(dir, normal);
                    if two_sided {
                        n_dot_d = n_dot_d.abs();
                    }
                    if n_dot_d >= least && z > last_hit_z + 1 {
                        let min_ray_z = if last_hit_z >= 0 { last_hit_z as u32 + 1 } else { 0 };
                        let facing = if dot(normal, dir) > 0.0 { scale(normal, -1.0) } else { normal };
                        samples.push((z as u32, min_ray_z, add(origin, scale(dir, hit.t)), facing));
                    }
                    last_hit_z = z;
                    t_near = (2.0 * voxel + (z + 1) as f32 * voxel).max(hit.t);
                    t_near = f32::from_bits(t_near.to_bits() + 1);
                    skip = hit.triangle;
                }
            }
            samples.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            let mut out = Vec::new();
            let mut start = 0;
            while start < samples.len() {
                let mut end = start + 1;
                while end < samples.len() && samples[end].0 == samples[start].0 && samples[end].1 == samples[start].1 {
                    end += 1;
                }
                let run = &samples[start..end];
                if run.len() >= 2 {
                    let mut hits = 0;
                    let mut back = 0;
                    for k in 0..32u32 {
                        // More than 6 free rays: it cannot be "inside" (>80% of hits).
                        // Visibility stays estimated on the rays tried.
                        if k >= 8 && (k - hits) > 6 {
                            let tested = k;
                            hits = hits * 32 / tested.max(1);
                            back = back * 32 / tested.max(1);
                            break;
                        }
                        let (_, _, position, normal) = run[k as usize % run.len()];
                        let ray = hemisphere(normal, k);
                        let origin = add(position, scale(normal, 0.001));
                        if let Some(hit) = bvh.ray_closest(origin, ray, 0.0, f32::MAX, u32::MAX) {
                            hits += 1;
                            if !two_sided && dot(ray, bvh.face_normal(hit.triangle)) > 0.0 {
                                back += 1;
                            }
                        }
                    }
                    let inside = hits as f32 / 32.0 > 0.8 && back as f32 / 32.0 > 0.2;
                    if !inside {
                        let coverage = run.len() as f32 / RAYS_PER_COLUMN as f32;
                        let visibility = 1.0 - hits as f32 / 32.0;
                        out.push(Surfel {
                            coord: [x, y, run[0].0],
                            min_ray_z: run[0].1,
                            coverage,
                            weighted: coverage * (visibility + 1.0),
                        });
                    }
                }
                start = end;
            }
            out
        })
        .collect()
}

struct Cluster {
    direction: u8,
    min: [u32; 3],
    max: [u32; 3],
    weighted: f32,
    members: Vec<usize>,
}

fn build_cluster(surfels: &[Surfel], assigned: &[bool], direction: u8, plane: u32) -> Option<Cluster> {
    let mut min = [u32::MAX; 3];
    let mut max = [0; 3];
    let mut coverage = 0.0;
    let mut weighted = 0.0;
    let mut members = Vec::new();
    for (i, s) in surfels.iter().enumerate() {
        if assigned[i] || s.coord[2] < plane || s.min_ray_z > plane {
            continue;
        }
        for k in 0..3 {
            min[k] = min[k].min(s.coord[k]);
            max[k] = max[k].max(s.coord[k]);
        }
        coverage += s.coverage;
        weighted += s.weighted;
        members.push(i);
    }
    if members.is_empty() {
        return None;
    }
    let area = ((max[0] - min[0] + 1) * (max[1] - min[1] + 1)) as f32;
    let density = coverage / area;
    Some(Cluster { direction, min, max, weighted, members }).filter(|_| density > MIN_DENSITY / 3.0)
}

/// The clusters of a plane, one per connected group of columns (8-neighbourhood
/// in the plane of the card). With a single box per plane, in a dense mesh the
/// surfels scattered over the whole plane gave a density that was too low: no
/// card and whole surfaces without coverage (the inner walls of Sponza).
fn build_clusters(surfels: &[Surfel], assigned: &[bool], direction: u8, plane: u32) -> Vec<Cluster> {
    let mut columns: std::collections::HashMap<(u32, u32), Vec<usize>> = std::collections::HashMap::new();
    for (i, s) in surfels.iter().enumerate() {
        if assigned[i] || s.coord[2] < plane || s.min_ray_z > plane {
            continue;
        }
        columns.entry((s.coord[0], s.coord[1])).or_default().push(i);
    }
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    let mut keys: Vec<(u32, u32)> = columns.keys().copied().collect();
    keys.sort_unstable();
    let mut clusters = Vec::new();
    for start in keys {
        if !seen.insert(start) {
            continue;
        }
        let mut stack = vec![start];
        let mut members: Vec<usize> = Vec::new();
        while let Some((x, y)) = stack.pop() {
            members.extend(&columns[&(x, y)]);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 {
                        continue;
                    }
                    let key = (nx as u32, ny as u32);
                    if columns.contains_key(&key) && seen.insert(key) {
                        stack.push(key);
                    }
                }
            }
        }
        let mut min = [u32::MAX; 3];
        let mut max = [0; 3];
        let mut coverage = 0.0;
        let mut weighted = 0.0;
        for &i in &members {
            let s = &surfels[i];
            for k in 0..3 {
                min[k] = min[k].min(s.coord[k]);
                max[k] = max[k].max(s.coord[k]);
            }
            coverage += s.coverage;
            weighted += s.weighted;
        }
        let area = ((max[0] - min[0] + 1) * (max[1] - min[1] + 1)) as f32;
        if coverage / area > MIN_DENSITY / 3.0 {
            clusters.push(Cluster { direction, min, max, weighted, members });
        }
    }
    clusters
}

fn min_coverage(plane: u32, size: [u32; 3]) -> f32 {
    if plane > 0 {
        return 15.0;
    }
    let [x, y, z] = size.map(|v| v as f32);
    let average_face_area = 2.0 * (x * y + x * z + y * z) / 6.0;
    15.0f32.min(0.5 * average_face_area)
}

/// Generates the cards of a mesh. `None` if the mesh has no triangles.
pub fn generate(positions: &[Vec3], indices: &[u32], settings: &CardSettings) -> Option<Vec<Card>> {
    if settings.max_cards == 0 {
        return Some(Vec::new());
    }
    let bvh = TriangleBvh::new(positions, indices);
    if bvh.triangle_count() == 0 {
        return None;
    }
    let bounds = bvh.bounds();
    // Never degenerate: `extent = max(extent + 1, 1)` units of the specification.
    let pad = super::units::spec(1.0);
    let size_world: Vec3 = bounds.extent().map(|e| (e + pad).max(pad));
    let center = scale(add(bounds.min, bounds.max), 0.5);
    let max_dim = size_world[0].max(size_world[1]).max(size_world[2]);

    // Very dense meshes (vegetation) almost always exceed the surfel budget at
    // 64 voxels and the specification redoes everything at 32: we start from there.
    let mut max_voxels = if bvh.triangle_count() > 100_000 { DEFAULT_MAX_VOXELS / 2 } else { DEFAULT_MAX_VOXELS };
    let (grid, per_direction) = loop {
        let size_max = ((max_dim / TARGET_VOXEL + 0.5) as u32).clamp(1, max_voxels);
        let voxel = TARGET_VOXEL.max(max_dim / size_max as f32);
        let size = size_world.map(|e| ((e / voxel).round() as u32).clamp(1, max_voxels));
        let half = [0, 1, 2].map(|i| size[i] as f32 * voxel * 0.5);
        let grid = Grid { min: sub(center, half), voxel, size };
        let per_direction: Vec<Vec<Surfel>> = (0..6u8).map(|d| surfels(&bvh, &grid, d, settings)).collect();
        let total: usize = per_direction.iter().map(Vec::len).sum();
        if total <= MAX_SURFELS || max_voxels <= 2 {
            break (grid, per_direction);
        }
        max_voxels /= 2;
    };

    let mut clusters: Vec<Vec<Cluster>> = Vec::new();
    for (direction, surfels) in per_direction.iter().enumerate() {
        let direction = direction as u8;
        let depth = grid.size[Basis::new(direction).axis];
        let mut assigned = vec![false; surfels.len()];
        let mut found = Vec::new();
        let commit = |cluster: Cluster, assigned: &mut Vec<bool>, found: &mut Vec<Cluster>| {
            for &m in &cluster.members {
                assigned[m] = true;
            }
            found.push(cluster);
        };
        if let Some(outer) = build_cluster(surfels, &assigned, direction, 0)
            && outer.weighted >= min_coverage(0, grid.size)
        {
            commit(outer, &mut assigned, &mut found);
        }
        if !settings.two_sided {
            loop {
                let best = (0..depth)
                    .flat_map(|plane| build_clusters(surfels, &assigned, direction, plane))
                    .filter(|c| c.weighted >= min_coverage(1, grid.size))
                    .max_by(|a, b| a.weighted.total_cmp(&b.weighted));
                match best {
                    Some(cluster) => commit(cluster, &mut assigned, &mut found),
                    None => break,
                }
            }
        }
        found.sort_by(|a, b| b.weighted.total_cmp(&a.weighted));
        clusters.push(found);
    }

    // Card limit: the smallest cluster at the tail among the directions is removed.
    let limit = settings.max_cards.min(MAX_CARDS);
    while clusters.iter().map(Vec::len).sum::<usize>() > limit {
        let smallest = clusters
            .iter()
            .enumerate()
            .filter_map(|(d, list)| list.last().map(|c| (d, c.weighted)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(d, _)| d)
            .expect("there are clusters");
        clusters[smallest].pop();
    }

    let z_margin = super::units::spec(10.0);
    let mut cards = Vec::new();
    for cluster in clusters.into_iter().flatten() {
        let basis = Basis::new(cluster.direction);
        // In the basis: half a voxel in front of the near plane and behind the deepest surfel.
        let lo = [cluster.min[0] as f32, cluster.min[1] as f32, cluster.min[2] as f32 - 0.5];
        let hi = [cluster.max[0] as f32 + 1.0, cluster.max[1] as f32 + 1.0, cluster.max[2] as f32 + 1.5];
        let a = basis.point(&grid, lo[0], lo[1], lo[2]);
        let b = basis.point(&grid, hi[0], hi[1], hi[2]);
        let mut min = [0.0; 3];
        let mut max = [0.0; 3];
        for i in 0..3 {
            min[i] = a[i].min(b[i]);
            max[i] = a[i].max(b[i]);
        }
        // X/Y inside the mesh bounds; Z inside the bounds plus 10 units.
        for (axis, margin) in [(basis.x, 0.0), (basis.y, 0.0), (basis.axis, z_margin)] {
            min[axis] = min[axis].max(bounds.min[axis] - margin);
            max[axis] = max[axis].min(bounds.max[axis] + margin);
            if max[axis] < min[axis] + 1e-4 {
                let mid = 0.5 * (min[axis] + max[axis]);
                min[axis] = mid - 5e-5;
                max[axis] = mid + 5e-5;
            }
        }
        let center = scale(add(min, max), 0.5);
        let half = scale(sub(max, min), 0.5);
        // The axes of the card are those of `direction_axes`: y is the Z axis (or Y
        // for the cards that look along Z), x the other axis of the plane.
        let y_axis = if basis.axis == 2 { 1 } else { 2 };
        let x_axis = 3 - basis.axis - y_axis;
        cards.push(Card {
            center,
            extent: [half[x_axis], half[y_axis], half[basis.axis]],
            direction: cluster.direction,
        });
    }
    Some(cards)
}

const MAGIC: &[u8; 4] = b"PCRD";
/// Format version of the cards: it changes the cache key.
pub const FORMAT_VERSION: u32 = 3;

/// Serialization of the cards for the disk cache.
pub fn to_bytes(cards: &[Card]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + cards.len() * 28);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&(cards.len() as u32).to_le_bytes());
    for card in cards {
        for v in card.center.iter().chain(card.extent.iter()) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(card.direction as u32).to_le_bytes());
    }
    out
}

pub fn from_bytes(bytes: &[u8]) -> Option<Vec<Card>> {
    if bytes.len() < 12 || &bytes[..4] != MAGIC {
        return None;
    }
    let word = |i: usize| -> Option<[u8; 4]> { bytes.get(i..i + 4)?.try_into().ok() };
    if u32::from_le_bytes(word(4)?) != FORMAT_VERSION {
        return None;
    }
    let count = u32::from_le_bytes(word(8)?) as usize;
    let mut cards = Vec::with_capacity(count);
    for c in 0..count {
        let base = 12 + c * 28;
        let f = |k: usize| word(base + k * 4).map(f32::from_le_bytes);
        cards.push(Card {
            center: [f(0)?, f(1)?, f(2)?],
            extent: [f(3)?, f(4)?, f(5)?],
            direction: u32::from_le_bytes(word(base + 24)?) as u8,
        });
    }
    Some(cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Closed box with the faces towards the outside, centred in `c` with half-sides `h`.
    fn cuboid(c: Vec3, h: Vec3, positions: &mut Vec<Vec3>, indices: &mut Vec<u32>) {
        let base = positions.len() as u32;
        for z in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for x in [-1.0, 1.0] {
                    positions.push([c[0] + x * h[0], c[1] + y * h[1], c[2] + z * h[2]]);
                }
            }
        }
        // Vertices: bit 0 = x, bit 1 = y, bit 2 = z.
        let faces = [
            [0, 2, 3, 1], // -z
            [4, 5, 7, 6], // +z
            [0, 1, 5, 4], // -y
            [2, 6, 7, 3], // +y
            [0, 4, 6, 2], // -x
            [1, 3, 7, 5], // +x
        ];
        for f in faces {
            indices.extend_from_slice(&[base + f[0], base + f[1], base + f[2], base + f[0], base + f[2], base + f[3]]);
        }
    }

    #[test]
    fn closed_box_gets_six_outer_cards() {
        let (mut p, mut i) = (Vec::new(), Vec::new());
        cuboid([0.0; 3], [1.0, 0.5, 0.75], &mut p, &mut i);
        let cards = generate(&p, &i, &CardSettings::default()).unwrap();
        let mut directions: Vec<u8> = cards.iter().map(|c| c.direction).collect();
        directions.sort();
        assert_eq!(directions, vec![0, 1, 2, 3, 4, 5], "{cards:?}");
        // The +X card covers the whole +X face.
        let px = cards.iter().find(|c| c.direction == 1).unwrap();
        assert!((px.extent[0] - 0.5).abs() < 0.11 && (px.extent[1] - 0.75).abs() < 0.11, "{px:?}");
    }

    /// Coverage of the cards on real geometry, without GPU. The meshes are read from
    /// `PATINA_MESHES` (per mesh: name length, vertices, indices, then name,
    /// f32×3 positions and u32 indices). Usage:
    /// `cargo test -p oxide_render --no-default-features --release --lib card_coverage -- --ignored --nocapture`
    #[test]
    #[ignore = "needs a mesh file"]
    fn card_coverage_of_real_meshes() {
        use super::super::chunks;
        let bytes = std::fs::read(std::env::var("PATINA_MESHES").expect("PATINA_MESHES")).unwrap();
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let mut at = 0;
        let mut meshes = Vec::new();
        while at < bytes.len() {
            let (name, vertices, count) = (word(at) as usize, word(at + 4) as usize, word(at + 8) as usize);
            at += 12;
            let label = String::from_utf8_lossy(&bytes[at..at + name]).into_owned();
            at += name;
            let positions: Vec<Vec3> =
                (0..vertices).map(|i| [0, 1, 2].map(|k| f32::from_bits(word(at + i * 12 + k * 4)))).collect();
            at += vertices * 12;
            let indices: Vec<u32> = (0..count).map(|i| word(at + i * 4)).collect();
            at += count * 4;
            meshes.push((label, positions, indices));
        }
        // Per mesh: total area, covered, with no facing card, outside the boxes, and cards.
        let mut rows: Vec<(String, [f32; 4], usize, usize)> = meshes
            .par_iter()
            .map(|(label, positions, indices)| {
                let parts = chunks::split(positions, indices);
                let max_cards = if parts.len() > 1 { MAX_CARDS } else { DEFAULT_MAX_CARDS };
                let mut area = [0.0f32; 4];
                let mut total_cards = 0;
                for part in &parts {
                    let cards =
                        generate(&part.positions, &part.indices, &CardSettings { max_cards, ..Default::default() }).unwrap_or_default();
                    total_cards += cards.len();
                    for t in part.indices.chunks_exact(3) {
                        let [a, b, c] = [0, 1, 2].map(|k| part.positions[t[k] as usize]);
                        let cross = super::super::bvh::cross(sub(b, a), sub(c, a));
                        let double = length_sq(cross).sqrt();
                        if double < 1e-9 {
                            continue;
                        }
                        let n = scale(cross, 1.0 / double);
                        let p = scale(add(add(a, b), c), 1.0 / 3.0);
                        let (mut facing, mut inside) = (false, false);
                        for card in &cards {
                            let axes = card.axes();
                            if dot(n, axes[2]) < 0.5 {
                                continue;
                            }
                            facing = true;
                            let q = sub(p, card.center);
                            inside |= (0..3).all(|k| dot(q, axes[k]).abs() <= card.extent[k] + 0.05);
                        }
                        area[0] += 0.5 * double;
                        if inside {
                            area[1] += 0.5 * double;
                        } else if facing {
                            area[3] += 0.5 * double;
                        } else {
                            area[2] += 0.5 * double;
                        }
                    }
                }
                (label.clone(), area, parts.len(), total_cards)
            })
            .collect();
        let sum = rows.iter().fold([0.0f32; 4], |s, r| [0, 1, 2, 3].map(|k| s[k] + r.1[k]));
        println!(
            "area {:.0} m², covered {:.1}%, no card facing {:.1}%, outside the boxes {:.1}%, cards {}",
            sum[0],
            100.0 * sum[1] / sum[0],
            100.0 * sum[2] / sum[0],
            100.0 * sum[3] / sum[0],
            rows.iter().map(|r| r.3).sum::<usize>()
        );
        rows.sort_by(|a, b| (b.1[0] - b.1[1]).total_cmp(&(a.1[0] - a.1[1])));
        for (label, area, parts, cards) in rows.iter().take(14) {
            println!(
                "{:>6.0} m² uncovered of {:>6.0} ({:>3.0}% covered, facing {:>3.0}%, box {:>3.0}%), {parts} parts, {cards} cards  {label}",
                area[0] - area[1],
                area[0],
                100.0 * area[1] / area[0],
                100.0 * area[2] / area[0],
                100.0 * area[3] / area[0]
            );
        }
    }

    #[test]
    fn bytes_round_trip() {
        let (mut p, mut i) = (Vec::new(), Vec::new());
        cuboid([0.0; 3], [1.0, 0.5, 0.75], &mut p, &mut i);
        let cards = generate(&p, &i, &CardSettings::default()).unwrap();
        assert_eq!(from_bytes(&to_bytes(&cards)), Some(cards));
    }

    #[test]
    fn room_gets_inner_cards() {
        // A room: floor and four thick walls, open at the top. The inner
        // faces of the walls are only seen with inner cards.
        let (mut p, mut i) = (Vec::new(), Vec::new());
        cuboid([0.0, -0.1, 0.0], [2.0, 0.1, 2.0], &mut p, &mut i);
        cuboid([-1.9, 1.0, 0.0], [0.1, 1.0, 2.0], &mut p, &mut i);
        cuboid([1.9, 1.0, 0.0], [0.1, 1.0, 2.0], &mut p, &mut i);
        cuboid([0.0, 1.0, -1.9], [1.8, 1.0, 0.1], &mut p, &mut i);
        cuboid([0.0, 1.0, 1.9], [1.8, 1.0, 0.1], &mut p, &mut i);
        let cards = generate(&p, &i, &CardSettings::default()).unwrap();
        assert!(cards.len() > 6 && cards.len() <= DEFAULT_MAX_CARDS, "{} cards", cards.len());
        let two_sided = generate(&p, &i, &CardSettings { two_sided: true, ..Default::default() }).unwrap();
        assert!(two_sided.len() <= 6);
    }
}
