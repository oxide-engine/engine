//! Construction of the DAG of levels of detail (spec §3.2–3.3).
//!
//! 1. The triangles are split into leaf clusters of at most 128 triangles.
//! 2. At each level the clusters are grouped (groups of ~16), each group is
//!    merged, simplified to half with **the vertices shared with other
//!    groups locked** and split again into parent clusters.
//! 3. Each parent receives `error = max(simplification error, errors of the
//!    children)` and a sphere that contains the spheres of the children: errors and spheres are
//!    monotonic going up the DAG (invariants I1 and I2).
//!
//! The simplification returns indices into the original vertex buffer:
//! no vertex is moved, so the locked vertices stay bit-for-bit
//! identical (invariant I3) and all the levels share the same vertices.

use std::collections::HashMap;
use std::ops::Range;

use glam::Vec3;
use meshopt::{SimplifyOptions, VertexDataAdapter};
use rayon::prelude::*;

use super::math::{Aabb, Sphere};

/// At most this many triangles per cluster (spec §3.2).
pub const MAX_CLUSTER_TRIANGLES: usize = 128;
/// At most this many vertices per cluster: local indices fit in a byte.
pub const MAX_CLUSTER_VERTICES: usize = 255;
/// Target size of a group, in clusters (spec: 8–32).
pub const GROUP_TARGET: usize = 16;
/// Up to this many clusters the level becomes a single group.
pub const GROUP_MAX: usize = 32;
/// A group that does not drop below this fraction of the triangles is not
/// simplified: its clusters move on to the next level as they are.
pub const STALL_RATIO: f32 = 0.85;
/// Error of the parent of the root clusters: "infinity" (spec §3.3).
pub const ROOT_PARENT_ERROR: f32 = f32::INFINITY;
/// Absent group index.
pub const NO_GROUP: u32 = u32::MAX;

/// Input mesh: indexed list of triangles.
#[derive(Clone, Debug, Default)]
pub struct SourceMesh {
    pub positions: Vec<[f32; 3]>,
    /// Empty or one per vertex.
    pub normals: Vec<[f32; 3]>,
    /// Empty or one per vertex.
    pub uvs: Vec<[f32; 2]>,
    /// Per-vertex colors (linear RGBA): empty or one per vertex.
    pub colors: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    /// Smallest error of a simplified group, as a fraction of the mean edge
    /// of its triangles (0 = none). Set on tessellated meshes: their density
    /// is there for a Displacement the builder cannot see, and a flat
    /// tessellated surface would otherwise simplify for free, so the
    /// displaced bumps would vanish a few metres away.
    pub detail_floor: f32,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SourceError {
    #[error("the index count ({0}) is not a multiple of 3")]
    NotTriangles(usize),
    #[error("index {index} is outside the {vertices} vertices")]
    IndexOutOfRange { index: u32, vertices: usize },
    #[error("{attribute}: {found} values for {expected} vertices")]
    AttributeCount { attribute: &'static str, found: usize, expected: usize },
    #[error("empty mesh")]
    Empty,
}

impl SourceMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Checks the shape of the data and replaces non-finite values with zero
    /// (a NaN in a vertex would make errors and spheres unusable).
    pub fn validate(&mut self) -> Result<(), SourceError> {
        if self.indices.is_empty() {
            return Err(SourceError::Empty);
        }
        if self.indices.len() % 3 != 0 {
            return Err(SourceError::NotTriangles(self.indices.len()));
        }
        let n = self.positions.len();
        if let Some(&index) = self.indices.iter().find(|&&i| i as usize >= n) {
            return Err(SourceError::IndexOutOfRange { index, vertices: n });
        }
        for (attribute, found) in
            [("normals", self.normals.len()), ("uv", self.uvs.len()), ("colors", self.colors.len())]
        {
            if found != 0 && found != n {
                return Err(SourceError::AttributeCount { attribute, found, expected: n });
            }
        }
        let scrub = |v: &mut f32| {
            if !v.is_finite() {
                *v = 0.0;
            }
        };
        self.positions.iter_mut().flatten().for_each(scrub);
        self.normals.iter_mut().flatten().for_each(scrub);
        self.uvs.iter_mut().flatten().for_each(scrub);
        self.colors.iter_mut().flatten().for_each(scrub);
        Ok(())
    }

    pub fn position(&self, vertex: u32) -> Vec3 {
        Vec3::from_array(self.positions[vertex as usize])
    }
}

/// Smooth per-vertex normals, sum of the triangle normals weighted by
/// area (for meshes that have none).
pub fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut sums = vec![Vec3::ZERO; positions.len()];
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(positions[i as usize]));
        // The cross product is twice the area long: the weight comes for free.
        let n = (b - a).cross(c - a);
        for &i in t {
            sums[i as usize] += n;
        }
    }
    sums.iter().map(|n| n.try_normalize().unwrap_or(Vec3::Z).to_array()).collect()
}

/// A cluster of any level of the DAG.
#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    /// List of triangles, indices into the vertices of the [`SourceMesh`].
    pub indices: Vec<u32>,
    /// Box and sphere of the triangles: needed for culling.
    pub aabb: Aabb,
    pub bounds: Sphere,
    /// Error and sphere of this cluster: it is drawn when the projected error
    /// is at most one pixel.
    pub lod_error: f32,
    pub lod_sphere: Sphere,
    /// Error and sphere of the group that simplifies it: it is drawn only if those
    /// projected exceed one pixel. For the roots the error is infinite.
    pub parent_error: f32,
    pub parent_sphere: Sphere,
    /// Level at which it was born (0 = leaves).
    pub level: u32,
    /// Group it is a child of, or [`NO_GROUP`] for the roots.
    pub group: u32,
    /// Group that produced it, or [`NO_GROUP`] for the leaves.
    pub generating_group: u32,
}

impl Cluster {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn is_root(&self) -> bool {
        self.group == NO_GROUP
    }
}

/// A group: children merged, simplified and split again into the parents.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub level: u32,
    pub children: Vec<u32>,
    pub parents: Vec<u32>,
    /// Error and sphere shared by all the parents (invariant I2).
    pub error: f32,
    pub sphere: Sphere,
    /// Error returned by the simplifier, before the maximum with the children.
    pub simplify_error: f32,
}

/// Numbers of a level of the DAG.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LevelStats {
    pub clusters: usize,
    pub triangles: usize,
    pub groups: usize,
    /// Groups that did not simplify enough: they move on.
    pub stalled: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Dag {
    pub clusters: Vec<Cluster>,
    pub groups: Vec<Group>,
    pub levels: Vec<LevelStats>,
}

impl Dag {
    pub fn roots(&self) -> impl Iterator<Item = (u32, &Cluster)> {
        self.clusters.iter().enumerate().filter(|(_, c)| c.is_root()).map(|(i, c)| (i as u32, c))
    }

    pub fn leaf_triangles(&self) -> usize {
        self.clusters.iter().filter(|c| c.level == 0).map(Cluster::triangle_count).sum()
    }
}

/// Maps every vertex to the first vertex with the same position (bit for bit,
/// with -0 equal to +0). Adjacencies and locks are computed on these indices, not
/// on the original ones, so the seams of UVs and normals do not separate the groups.
pub fn position_remap(positions: &[[f32; 3]]) -> Vec<u32> {
    let mut map = PositionMap::default();
    map.extend(positions);
    map.remap
}

/// [`position_remap`] of a mesh that grows: the levels of a tree with a million
/// needles add a few thousand vertices each, and starting over at every level took
/// most of the time of the build.
#[derive(Default)]
struct PositionMap {
    first: HashMap<[u32; 3], u32, std::hash::BuildHasherDefault<BitsHasher>>,
    remap: Vec<u32>,
}

impl PositionMap {
    /// Maps the vertices after those already known.
    fn extend(&mut self, positions: &[[f32; 3]]) {
        self.first.reserve(positions.len() - self.remap.len());
        for (i, p) in positions.iter().enumerate().skip(self.remap.len()) {
            let key = p.map(|v| if v == 0.0 { 0u32 } else { v.to_bits() });
            self.remap.push(*self.first.entry(key).or_insert(i as u32));
        }
    }
}

/// A quick hash for the bits of a position: the default one resists keys chosen on
/// purpose to collide, at several times the cost.
#[derive(Default)]
struct BitsHasher(u64);

impl std::hash::Hasher for BitsHasher {
    fn write(&mut self, bytes: &[u8]) {
        // The bits of a position arrive as twelve bytes.
        let words = bytes.chunks_exact(4);
        words.remainder().iter().for_each(|byte| self.write_u32(*byte as u32));
        words.for_each(|word| self.write_u32(u32::from_le_bytes([word[0], word[1], word[2], word[3]])));
    }

    fn write_u32(&mut self, word: u32) {
        self.0 = (self.0 ^ word as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29);
    }

    fn write_usize(&mut self, _: usize) {}

    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

fn adapter(positions: &[[f32; 3]]) -> VertexDataAdapter<'_> {
    VertexDataAdapter::new(bytemuck::cast_slice(positions), 12, 0).expect("valid positions")
}

fn cluster_from_indices(mesh: &SourceMesh, indices: Vec<u32>, level: u32) -> Cluster {
    let points = indices.iter().map(|&i| mesh.position(i));
    let aabb = Aabb::from_points(points.clone());
    let bounds = Sphere::from_points(points);
    Cluster {
        indices,
        aabb,
        bounds,
        lod_error: 0.0,
        lod_sphere: bounds,
        parent_error: ROOT_PARENT_ERROR,
        parent_sphere: bounds,
        level,
        group: NO_GROUP,
        generating_group: NO_GROUP,
    }
}

/// Splits a list of triangles into clusters. Returns the lists of indices
/// in the numbering of `positions`.
fn split_into_clusters(indices: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    let meshlets = meshopt::build_meshlets(
        indices,
        &adapter(positions),
        MAX_CLUSTER_VERTICES,
        MAX_CLUSTER_TRIANGLES,
        0.0,
    );
    meshlets
        .iter()
        .map(|m| m.triangles.iter().map(|&t| m.vertices[t as usize]).collect())
        .collect()
}

/// The levels go on past the last cluster until it has this many triangles. One full
/// cluster is little for a statue, not for a wood: a hundred thousand trees that could
/// not go under 128 triangles a material were 80 million triangles in the picture and 350
/// in the shadow maps, most of them for crowns a few pixels tall.
const ROOT_TRIANGLES: usize = 12;

/// Builds the DAG of a mesh.
///
/// A mesh made of loose pieces (leaves, needles, blades of grass) cannot be
/// simplified by collapsing edges: its coarse levels keep a share of the pieces
/// and enlarge them ([`thin_islands`]). The enlarged copies are new vertices,
/// added at the end of `mesh`.
pub fn build(mesh: &mut SourceMesh) -> Dag {
    let mut places = PositionMap::default();
    places.extend(&mesh.positions);
    let mut dag = Dag::default();

    for indices in split_into_clusters(&mesh.indices, &mesh.positions) {
        dag.clusters.push(cluster_from_indices(mesh, indices, 0));
    }
    let mut current: Vec<u32> = (0..dag.clusters.len() as u32).collect();
    let mut level = 0u32;

    while current.len() > 1 || current.first().is_some_and(|&c| dag.clusters[c as usize].triangle_count() > ROOT_TRIANGLES) {
        let remap = &places.remap;
        let groups = partition(&dag, &current, remap, &mesh.positions);
        let locked = locked_vertices(&dag, &groups, remap);

        let mut reduced: Vec<Option<Reduced>> = {
            let mesh = &*mesh;
            groups.par_iter().map(|children| reduce_group(mesh, &dag, children, &locked, remap)).collect()
        };
        // The vertices born in this level (enlarged pieces) enter the mesh, and
        // the clusters that use them take their final indices.
        let mut grown = false;
        for reduced in reduced.iter_mut().flatten() {
            if reduced.added.is_empty() {
                continue;
            }
            let base = mesh.positions.len() as u32;
            let first = reduced.added_from;
            for parent in &mut reduced.parents {
                for index in parent.iter_mut().filter(|index| **index >= first) {
                    *index = *index - first + base;
                }
            }
            for vertex in reduced.added.drain(..) {
                mesh.positions.push(vertex.position);
                if !mesh.normals.is_empty() {
                    mesh.normals.push(vertex.normal);
                }
                if !mesh.uvs.is_empty() {
                    mesh.uvs.push(vertex.uv);
                }
                if !mesh.colors.is_empty() {
                    mesh.colors.push(vertex.color);
                }
            }
            grown = true;
        }
        if grown {
            places.extend(&mesh.positions);
        }

        let mut stats = LevelStats {
            clusters: current.len(),
            triangles: current.iter().map(|&c| dag.clusters[c as usize].triangle_count()).sum(),
            groups: groups.len(),
            stalled: 0,
        };
        let mut next = Vec::new();
        for (children, reduced) in groups.into_iter().zip(reduced) {
            let Some(reduced) = reduced else {
                stats.stalled += 1;
                next.extend_from_slice(&children);
                continue;
            };
            let group_index = dag.groups.len() as u32;
            let mut parents = Vec::with_capacity(reduced.parents.len());
            for indices in reduced.parents {
                let mut parent = cluster_from_indices(mesh, indices, level + 1);
                parent.lod_error = reduced.error;
                parent.lod_sphere = reduced.sphere;
                parent.parent_sphere = reduced.sphere;
                parent.generating_group = group_index;
                parents.push(dag.clusters.len() as u32);
                dag.clusters.push(parent);
            }
            for &child in &children {
                let child = &mut dag.clusters[child as usize];
                child.group = group_index;
                child.parent_error = reduced.error;
                child.parent_sphere = reduced.sphere;
            }
            next.extend_from_slice(&parents);
            dag.groups.push(Group {
                level,
                children,
                parents,
                error: reduced.error,
                sphere: reduced.sphere,
                simplify_error: reduced.simplify_error,
            });
        }
        let progress = stats.stalled < stats.groups;
        dag.levels.push(stats);
        if !progress {
            // No group goes down yet: the remaining clusters are roots.
            break;
        }
        current = next;
        level += 1;
    }

    // Roots: infinite parent error, parent sphere = its own.
    for cluster in dag.clusters.iter_mut().filter(|c| c.group == NO_GROUP) {
        cluster.parent_error = ROOT_PARENT_ERROR;
        cluster.parent_sphere = cluster.lod_sphere;
    }
    dag
}

/// Groups the clusters of a level. The order of the groups and of the clusters
/// inside is deterministic.
fn partition(dag: &Dag, current: &[u32], remap: &[u32], positions: &[[f32; 3]]) -> Vec<Vec<u32>> {
    if current.len() <= GROUP_MAX {
        return vec![current.to_vec()];
    }
    let mut cluster_indices = Vec::new();
    let mut counts = Vec::with_capacity(current.len());
    for &c in current {
        let indices = &dag.clusters[c as usize].indices;
        cluster_indices.extend(indices.iter().map(|&i| remap[i as usize]));
        counts.push(indices.len() as u32);
    }
    let mut destination = vec![0u32; current.len()];
    let count = meshopt::partition_clusters_with_positions(
        &mut destination,
        &cluster_indices,
        &counts,
        &adapter(positions),
        GROUP_TARGET,
    );
    let mut groups = vec![Vec::new(); count];
    for (&c, &g) in current.iter().zip(&destination) {
        groups[g as usize].push(c);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

/// Vertices (in the per-position numbering) used by more than one group of the
/// level: their border stays still.
fn locked_vertices(dag: &Dag, groups: &[Vec<u32>], remap: &[u32]) -> Vec<bool> {
    const FREE: u32 = u32::MAX;
    let mut owner = vec![FREE; remap.len()];
    let mut locked = vec![false; remap.len()];
    for (g, children) in groups.iter().enumerate() {
        for &c in children {
            for &i in &dag.clusters[c as usize].indices {
                let p = remap[i as usize] as usize;
                if owner[p] == FREE {
                    owner[p] = g as u32;
                } else if owner[p] != g as u32 {
                    locked[p] = true;
                }
            }
        }
    }
    locked
}

struct Reduced {
    /// Indices in the numbering of the mesh; those from `added_from` on are
    /// vertices of `added`, not in the mesh yet.
    parents: Vec<Vec<u32>>,
    error: f32,
    sphere: Sphere,
    simplify_error: f32,
    added: Vec<NewVertex>,
    added_from: u32,
}

/// A vertex born while building the DAG.
#[derive(Clone, Copy)]
struct NewVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [f32; 4],
}

/// A mesh is "loose" when it is made of many small pieces that share no vertex:
/// at least this many free pieces in a group, of at most this many triangles each
/// on average.
const LOOSE_MIN_ISLANDS: usize = 8;
const LOOSE_MAX_TRIANGLES: usize = 48;
/// The area of the pieces that stay grows by at most this factor per level.
const LOOSE_MAX_GROWTH: f32 = 2.5;
/// Share of the triangles of a loose group that goes at each level. Less than the
/// half of a connected surface: the thinnest pieces alone must be enough.
const LOOSE_THINNING: f32 = 0.45;
/// Pixels across a needle or a blade, and across a leaf, when their level comes in. The
/// width is the mean one, area over length: at its base a triangle is twice as wide. A
/// leaf two pixels wide is a leaf (with three, the trees of a far slope were made of
/// shards), but a needle two pixels wide is one too: a pine at forty metres was a maple.
const NEEDLE_PIXELS: f32 = 1.0;
const LEAF_PIXELS: f32 = 2.0;
/// Width over length of the widest needle and of the narrowest leaf.
const NEEDLE_TO_LEAF: Range<f32> = 0.35..0.6;
/// The error of a level is that of its typical piece; the worst one may be off by this
/// many times as much.
const LOOSE_OUTLIER: f32 = 2.0;
/// A piece grows in width alone until it is this wide, as a fraction of its length.
const LOOSE_MAX_ASPECT: f32 = 0.3;

/// The loose pieces of a group: for every triangle the piece it belongs to, and
/// the number of pieces. Two triangles are one piece when they share a position.
fn islands(indices: &[u32], positions: &[[f32; 3]]) -> (Vec<u32>, usize) {
    let remap = position_remap(positions);
    let mut parent: Vec<u32> = (0..positions.len() as u32).collect();
    fn find(parent: &mut [u32], mut v: u32) -> u32 {
        while parent[v as usize] != v {
            parent[v as usize] = parent[parent[v as usize] as usize];
            v = parent[v as usize];
        }
        v
    }
    for t in indices.chunks_exact(3) {
        let a = find(&mut parent, remap[t[0] as usize]);
        for &i in &t[1..] {
            let b = find(&mut parent, remap[i as usize]);
            if a != b {
                parent[b as usize] = a;
            }
        }
    }
    let mut id_of: HashMap<u32, u32> = HashMap::new();
    let of_triangle = indices
        .chunks_exact(3)
        .map(|t| {
            let root = find(&mut parent, remap[t[0] as usize]);
            let next = id_of.len() as u32;
            *id_of.entry(root).or_insert(next)
        })
        .collect();
    (of_triangle, id_of.len())
}

/// The typical width of the pieces of a loose group (area over length, the
/// median), or `None` if the group is not loose. Branches are not: they are pieces of
/// their own, but there is a surface to simplify before any of them has to go.
fn loose_width(indices: &[u32], positions: &[[f32; 3]]) -> Option<f32> {
    let triangles = indices.len() / 3;
    let (of_triangle, count) = islands(indices, positions);
    if count < LOOSE_MIN_ISLANDS || triangles > count * LOOSE_MAX_TRIANGLES {
        return None;
    }
    let mut area = vec![0.0f32; count];
    let mut lo = vec![Vec3::splat(f32::MAX); count];
    let mut hi = vec![Vec3::splat(f32::MIN); count];
    for (t, &island) in of_triangle.iter().enumerate() {
        let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(positions[indices[t * 3 + k] as usize]));
        area[island as usize] += 0.5 * (b - a).cross(c - a).length();
        lo[island as usize] = lo[island as usize].min(a).min(b).min(c);
        hi[island as usize] = hi[island as usize].max(a).max(b).max(c);
    }
    let round = round_pieces(indices, positions, &of_triangle, count);
    let leaves: f32 = (0..count).filter(|&i| !round[i]).map(|i| area[i]).sum();
    if leaves < 0.5 * area.iter().sum::<f32>() {
        return None;
    }
    let mut widths: Vec<f32> = (0..count).map(|i| area[i] / (hi[i] - lo[i]).length().max(1e-12)).collect();
    widths.sort_by(f32::total_cmp);
    Some(widths[count / 2])
}

/// Which pieces are branches and not leaves: those with a surface that closes on itself.
/// In the trees of the Landscape template a leaf has one open edge a triangle, a branch
/// less than 0.4 (its two ends); how flat a piece is does not tell, because leaves bend.
fn round_pieces(indices: &[u32], positions: &[[f32; 3]], of_triangle: &[u32], count: usize) -> Vec<bool> {
    let remap = position_remap(positions);
    let mut edges: HashMap<(u32, u32), (u32, u32)> = HashMap::with_capacity(indices.len());
    let mut triangles = vec![0u32; count];
    for (t, &island) in indices.chunks_exact(3).zip(of_triangle) {
        triangles[island as usize] += 1;
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (a, b) = (remap[a as usize], remap[b as usize]);
            edges.entry((a.min(b), a.max(b))).or_insert((island, 0)).1 += 1;
        }
    }
    let mut open = vec![0u32; count];
    for (island, uses) in edges.into_values() {
        open[island as usize] += (uses == 1) as u32;
    }
    open.iter().zip(triangles).map(|(&open, triangles)| open * 2 < triangles).collect()
}

/// Shape of a loose piece: what decides when it can go and how it grows.
#[derive(Clone, Default)]
struct Island {
    triangles: Vec<u32>,
    area: f32,
    /// Weighted by area: the piece grows around where most of it is.
    centre: Vec3,
    /// Unit vector along the piece.
    axis: Vec3,
    /// Unit vector across the piece, in its plane.
    across: Vec3,
    /// A branch: it has no plane.
    round: bool,
    length: f32,
    /// The width it is seen with: of a blade, of a branch, the side of a square leaf.
    width: f32,
    locked: bool,
}

/// The direction along a cloud of points, and how long it is that way. The two points
/// farthest apart would give the diagonal: fine for a blade of grass, but a square leaf
/// would come out a third narrower than it is, and the error of its level with it.
fn long_axis(points: impl Iterator<Item = Vec3> + Clone) -> (Vec3, f32) {
    let count = points.clone().count().max(1) as f32;
    let middle = points.clone().sum::<Vec3>() / count;
    let farthest = |from: Vec3| {
        points.clone().fold(from, |best, p| if p.distance_squared(from) > best.distance_squared(from) { p } else { best })
    };
    let one = farthest(middle);
    let mut axis = (farthest(one) - one).normalize_or_zero();
    // Power iteration on the covariance: from the diagonal a few steps are enough,
    // and where two directions are as long as each other either will do.
    for _ in 0..12 {
        let pulled = points.clone().map(|p| (p - middle) * (p - middle).dot(axis)).sum::<Vec3>();
        axis = pulled.try_normalize().unwrap_or(axis);
    }
    let (low, high) = points.map(|p| p.dot(axis)).fold((f32::MAX, f32::MIN), |(low, high), d| (low.min(d), high.max(d)));
    (axis, (high - low).max(0.0))
}

fn island_shapes(indices: &[u32], positions: &[[f32; 3]], locks: &[bool], of_triangle: &[u32], count: usize) -> Vec<Island> {
    let mut all = vec![Island::default(); count];
    let mut normals = vec![Vec3::ZERO; count];
    let at = |t: u32, k: usize| Vec3::from_array(positions[indices[t as usize * 3 + k] as usize]);
    for (t, &id) in of_triangle.iter().enumerate() {
        let [a, b, c] = [0, 1, 2].map(|k| at(t as u32, k));
        let normal = 0.5 * (b - a).cross(c - a);
        let island = &mut all[id as usize];
        island.triangles.push(t as u32);
        island.area += normal.length();
        island.centre += (a + b + c) / 3.0 * normal.length().max(1e-12);
        island.locked |= (0..3).any(|k| locks[indices[t * 3 + k] as usize]);
        // The two sides of a leaf may wind the opposite way.
        let sum = &mut normals[id as usize];
        *sum += if sum.dot(normal) < 0.0 { -normal } else { normal };
    }
    let round = round_pieces(indices, positions, of_triangle, count);
    for ((island, normal), round) in all.iter_mut().zip(normals).zip(round) {
        island.centre /= island.area.max(1e-12 * island.triangles.len() as f32);
        let points = island.triangles.iter().flat_map(|&t| [at(t, 0), at(t, 1), at(t, 2)]);
        (island.axis, island.length) = long_axis(points);
        island.width = island.area / island.length.max(1e-12);
        island.across = island.axis.cross(normal).normalize_or_zero();
        island.round = round;
        if round {
            // Its area goes all the way round.
            island.width /= std::f32::consts::PI;
        }
    }
    all
}

/// Fewer loose pieces, enlarged so that the area they cover stays the same (what
/// another engine calls Preserve Area): from far away a tree keeps its crown and a meadow
/// its cover, where collapsing edges would leave slivers thinner than a pixel, or
/// nothing.
///
/// The thinnest pieces go first, one in two of them, and those that stay grow in
/// *width*: a blade of grass becomes a wider blade, not a taller one. A piece wider
/// than the ones being thinned is left as it is until the others have caught up, so
/// no level draws a piece larger than its error says. Pieces with a locked vertex
/// (shared with another group) stay as they are.
///
/// Returns the new list of triangles, the new vertices (numbered from
/// `positions.len()`) and the error: that of the typical piece that grew, its width over
/// [`loose_pixels`] or how far its ends moved. Not of the widest one: a twig among the
/// needles made every level of a pine wait until it was four times farther than it had
/// to be, with sixteen triangles in every pixel. The worst is still never off by more
/// than [`LOOSE_OUTLIER`] errors. `None` if there are too few pieces.
fn thin_islands(
    indices: &[u32],
    positions: &[[f32; 3]],
    locks: &[bool],
) -> Option<(Vec<u32>, Vec<(u32, [f32; 3])>, f32)> {
    let triangles = indices.len() / 3;
    let (of_triangle, count) = islands(indices, positions);
    if count < LOOSE_MIN_ISLANDS {
        return None;
    }
    let all = island_shapes(indices, positions, locks, &of_triangle, count);
    let is_free = |i: &usize| !all[*i].locked && all[*i].area > 0.0;
    let is_round = |i: &usize| all[*i].round;
    let round_area: f32 = (0..count).filter(is_round).map(|i| all[i].area).sum();
    if round_area > 0.5 * all.iter().map(|island| island.area).sum::<f32>() {
        return drop_thinnest(indices, &all, (0..count).filter(is_free).collect());
    }
    let mut free: Vec<usize> = (0..count).filter(is_free).filter(|i| !is_round(i)).collect();
    if free.len() < LOOSE_MIN_ISLANDS / 2 {
        return None;
    }
    // Only as many of the thinnest pieces as it takes to lighten the group.
    free.sort_by(|&a, &b| all[a].width.total_cmp(&all[b].width).then(a.cmp(&b)));
    let wanted = triangles as f32 * LOOSE_THINNING * 2.0;
    let mut seen = 0usize;
    let enough = free.iter().position(|&i| {
        seen += all[i].triangles.len();
        seen as f32 >= wanted
    });
    free.truncate(enough.map_or(free.len(), |last| last + 1).max(LOOSE_MIN_ISLANDS / 2));

    // Along a space-filling order, one piece in two goes: what stays is spread
    // like what was there. The first of every pair stays, whatever its size: keeping
    // the larger one left a pine its twigs and took its needles.
    let lo = free.iter().map(|&i| all[i].centre).fold(Vec3::splat(f32::MAX), Vec3::min);
    let hi = free.iter().map(|&i| all[i].centre).fold(Vec3::splat(f32::MIN), Vec3::max);
    let extent = (hi - lo).max(Vec3::splat(1e-6));
    let morton = |p: Vec3| -> u32 {
        let q = ((p - lo) / extent * 1023.0).clamp(Vec3::ZERO, Vec3::splat(1023.0));
        let spread = |v: f32| {
            let mut x = v as u32;
            x = (x | (x << 16)) & 0x0300_00ff;
            x = (x | (x << 8)) & 0x0300_f00f;
            x = (x | (x << 4)) & 0x030c_30c3;
            (x | (x << 2)) & 0x0924_9249
        };
        spread(q.x) | (spread(q.y) << 1) | (spread(q.z) << 2)
    };
    free.sort_by_key(|&i| (morton(all[i].centre), i));
    #[derive(Clone, Copy, PartialEq)]
    enum Fate {
        AsItIs,
        Grows,
        Goes,
    }
    let mut fate = vec![Fate::AsItIs; count];
    let (mut free_area, mut kept_area) = (0.0f32, 0.0f32);
    for pair in free.chunks(2) {
        fate[pair[0]] = Fate::Grows;
        kept_area += all[pair[0]].area;
        free_area += pair.iter().map(|&i| all[i].area).sum::<f32>();
        if let Some(&gone) = pair.get(1) {
            fate[gone] = Fate::Goes;
        }
    }
    let growth = (free_area / kept_area.max(1e-12)).clamp(1.0, LOOSE_MAX_GROWTH);

    let mut out = Vec::with_capacity(indices.len());
    let mut added: Vec<(u32, [f32; 3])> = Vec::new();
    let mut moved: HashMap<u32, u32> = HashMap::new();
    // Error and area of every piece that grew.
    let mut grown: Vec<(f32, f32)> = Vec::new();
    // Where the triangles of the twigs are in `out`, to drop those too thin to be seen.
    let mut twigs: Vec<(Range<usize>, f32)> = Vec::new();
    for (island, fate) in all.iter().zip(fate) {
        match fate {
            Fate::Goes => {}
            Fate::AsItIs => {
                if island.round && !island.locked {
                    twigs.push((out.len()..out.len() + island.triangles.len() * 3, island.width));
                }
                for &t in &island.triangles {
                    out.extend_from_slice(&indices[t as usize * 3..t as usize * 3 + 3]);
                }
            }
            Fate::Grows => {
                // In width as long as it stays longer than wide, then all of it.
                let widen = (island.length * LOOSE_MAX_ASPECT / island.width.max(1e-12)).clamp(1.0, growth);
                let scale = (growth / widen).sqrt();
                let first = added.len();
                for &t in &island.triangles {
                    for k in 0..3 {
                        let source = indices[t as usize * 3 + k];
                        let from = Vec3::from_array(positions[source as usize]) - island.centre;
                        let sideways = island.across * from.dot(island.across);
                        let position = island.centre + (from + sideways * (widen - 1.0)) * scale;
                        let index = *moved.entry(source).or_insert_with(|| {
                            added.push((source, position.to_array()));
                            positions.len() as u32 + added.len() as u32 - 1
                        });
                        out.push(index);
                    }
                }
                let (_, length) = long_axis(added[first..].iter().map(|(_, p)| Vec3::from_array(*p)));
                let width = island.area * growth / length.max(1e-12);
                let ends = 0.5 * island.length * (scale - 1.0);
                grown.push(((width / loose_pixels(width / length.max(1e-12))).max(ends), island.area));
            }
        }
    }
    if added.is_empty() {
        return None;
    }
    grown.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = grown.iter().map(|(_, area)| area).sum::<f32>() * 0.5;
    let mut below = 0.0;
    let typical = grown.iter().find(|(_, area)| {
        below += area;
        below >= half
    });
    let worst = grown.last().map_or(0.0, |(error, _)| *error);
    let error = typical.map_or(worst, |(error, _)| *error).max(worst / LOOSE_OUTLIER);
    // Twigs do not grow, or from afar a crown would be full of brown sausages: they go
    // when they are thinner than a pixel.
    for (place, _) in twigs.into_iter().rev().filter(|(_, width)| *width <= error) {
        out.drain(place);
    }
    Some((out, added, error))
}

/// Fewer branches: the thinnest go, and the others stay as they are. Leaves hide most of
/// them, and what is thinner than a pixel is not missed: the error is the width of the
/// widest one that goes.
fn drop_thinnest(indices: &[u32], all: &[Island], mut free: Vec<usize>) -> Option<(Vec<u32>, Vec<(u32, [f32; 3])>, f32)> {
    free.sort_by(|&a, &b| all[a].width.total_cmp(&all[b].width).then(a.cmp(&b)));
    let wanted = (indices.len() / 3) as f32 * LOOSE_THINNING;
    let (mut seen, mut error) = (0usize, 0.0f32);
    let mut goes = vec![false; all.len()];
    for &i in &free {
        if seen as f32 >= wanted {
            break;
        }
        seen += all[i].triangles.len();
        error = all[i].width;
        goes[i] = true;
    }
    if seen == 0 || seen * 3 >= indices.len() {
        return None;
    }
    let stays = all.iter().zip(goes).filter(|(_, goes)| !goes).flat_map(|(island, _)| &island.triangles);
    let out = stays.flat_map(|&t| indices[t as usize * 3..t as usize * 3 + 3].iter().copied()).collect();
    Some((out, Vec::new(), error))
}

/// Pixels across a piece when its level comes in, by its width over its length.
fn loose_pixels(aspect: f32) -> f32 {
    let leaf = (aspect - NEEDLE_TO_LEAF.start) / (NEEDLE_TO_LEAF.end - NEEDLE_TO_LEAF.start);
    NEEDLE_PIXELS + (LEAF_PIXELS - NEEDLE_PIXELS) * leaf.clamp(0.0, 1.0)
}

/// How wide the triangles are, seen from the front: the height over the longest side,
/// each triangle counting as much as its area.
fn triangle_width(indices: &[u32], positions: &[[f32; 3]]) -> f32 {
    let (mut total, mut area) = (0.0f32, 0.0f32);
    for t in indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(positions[i as usize]));
        let twice = (b - a).cross(c - a).length();
        total += twice * twice / a.distance(b).max(b.distance(c)).max(c.distance(a)).max(1e-12);
        area += twice;
    }
    total / area.max(1e-12)
}

/// Mean length of the edges of `indices` (each edge counted once per triangle).
fn mean_edge(indices: &[u32], positions: &[[f32; 3]]) -> f32 {
    let mut total = 0.0;
    for t in indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            total += Vec3::from(positions[a as usize]).distance(Vec3::from(positions[b as usize]));
        }
    }
    total / indices.len().max(1) as f32
}

/// Weight of the attributes in the simplification, relative to the position.
const NORMAL_WEIGHT: f32 = 0.5;
const UV_WEIGHT: f32 = 0.1;
const COLOR_WEIGHT: f32 = 0.25;

/// Merges a group, simplifies it to half the triangles with the border locked
/// and splits it again. `None` if it did not shrink enough.
fn reduce_group(
    mesh: &SourceMesh,
    dag: &Dag,
    children: &[u32],
    locked: &[bool],
    remap: &[u32],
) -> Option<Reduced> {
    // Local vertices of the group: meshoptimizer allocates by number of vertices,
    // and on a mesh of millions of vertices doing it for every group would cost too much.
    let mut global: Vec<u32> = Vec::new();
    let mut local_of: HashMap<u32, u32> = HashMap::new();
    let mut indices = Vec::new();
    for &c in children {
        for &i in &dag.clusters[c as usize].indices {
            let local = *local_of.entry(i).or_insert_with(|| {
                global.push(i);
                global.len() as u32 - 1
            });
            indices.push(local);
        }
    }
    let triangles = indices.len() / 3;
    let positions: Vec<[f32; 3]> = global.iter().map(|&i| mesh.positions[i as usize]).collect();
    // Normal and UV; per-vertex colors only if the mesh has them.
    let stride = if mesh.colors.is_empty() { 5 } else { 9 };
    let mut attributes = Vec::with_capacity(global.len() * stride);
    for &i in &global {
        let n = mesh.normals.get(i as usize).copied().unwrap_or_default();
        let uv = mesh.uvs.get(i as usize).copied().unwrap_or_default();
        attributes.extend_from_slice(&[n[0], n[1], n[2], uv[0], uv[1]]);
        if let Some(c) = mesh.colors.get(i as usize) {
            attributes.extend_from_slice(c);
        }
    }
    let weights = [
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        NORMAL_WEIGHT,
        UV_WEIGHT,
        UV_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
        COLOR_WEIGHT,
    ];
    let weights = &weights[..stride];
    // The same with the shape alone to decide: normals and UVs only break the ties.
    let faint: Vec<f32> = weights.iter().map(|weight| weight * 0.05).collect();
    let locks: Vec<bool> = global.iter().map(|&i| locked[remap[i as usize] as usize]).collect();

    let target = (triangles / 2) * 3;
    // Loose pieces: pruning the small ones, or collapsing a whole piece because it
    // is the cheapest edge around, is what makes foliage vanish. Their edges
    // collapse only while the piece keeps its shape (an error well under its
    // width); past that, `thin_islands` takes over.
    let width = loose_width(&indices, &positions);
    let loose = width.is_some();
    let simplify = |options: SimplifyOptions, weights: &[f32], part: f32| {
        let mut error = 0.0f32;
        let result = meshopt::simplify_with_attributes_and_locks(
            &indices,
            &adapter(&positions),
            &attributes,
            weights,
            stride * 4,
            &locks,
            target,
            width.map_or(f32::MAX, |width| width * part),
            options,
            Some(&mut error),
        );
        (result, error)
    };
    let stalled = |s: &Vec<u32>| s.is_empty() || s.len() / 3 > (triangles as f32 * STALL_RATIO) as usize;
    let (mut simplified, mut simplify_error) = if loose {
        let (by_look, error) = simplify(SimplifyOptions::ErrorAbsolute, weights, 0.25);
        // With the shape alone when normals and seams stop it: a maple kept a dozen
        // triangles in each of its leaves until a leaf was as large as a pixel.
        if stalled(&by_look) {
            let (by_shape, moved) = simplify(SimplifyOptions::ErrorAbsolute | SimplifyOptions::Permissive, &faint, 0.4);
            if by_shape.len() < by_look.len() && !by_shape.is_empty() { (by_shape, moved) } else { (by_look, error) }
        } else {
            (by_look, error)
        }
    } else {
        let options = SimplifyOptions::ErrorAbsolute | SimplifyOptions::Prune;
        let (by_look, error) = simplify(options, weights, 1.0);
        // The error of a normal is measured in lengths too, and on a thin branch it is as
        // long as the branch: a pine kept its bark whole until it was half a kilometre
        // away. Once the triangles are narrower than a pixel nobody sees where a normal
        // points or where a picture has its seam, and only how far the surface moves
        // counts. The seams alone would stop a branch at eight triangles a joint.
        let narrow = triangle_width(&indices, &positions);
        if error > narrow || stalled(&by_look) {
            let (by_shape, moved) = simplify(options | SimplifyOptions::Permissive, &faint, 1.0);
            let moved = moved.max(narrow);
            let better = if stalled(&by_look) { by_shape.len() < by_look.len() } else { moved < error };
            if better && !by_shape.is_empty() { (by_shape, moved) } else { (by_look, error) }
        } else {
            (by_look, error)
        }
    };
    if simplified.is_empty() {
        // Pruning removed everything: without pruning the group stays visible.
        (simplified, simplify_error) = simplify(SimplifyOptions::ErrorAbsolute, weights, 0.25);
    }
    let mut added: Vec<NewVertex> = Vec::new();
    let mut positions = positions;
    // Fewer pieces, larger: when the pieces are already as simple as they get (a
    // triangle or two each), and when it costs less than what simplification did. A
    // branch that is pruned counts as an error as long as the branch, however thin.
    if stalled(&simplified) || !loose {
        if let Some((thinned, new, error)) = thin_islands(&indices, &positions, &locks) {
            if !stalled(&thinned) && (stalled(&simplified) || error < simplify_error) {
                for (source, position) in new {
                    let source = global[source as usize] as usize;
                    added.push(NewVertex {
                        position,
                        normal: mesh.normals.get(source).copied().unwrap_or([0.0, 0.0, 1.0]),
                        uv: mesh.uvs.get(source).copied().unwrap_or_default(),
                        color: mesh.colors.get(source).copied().unwrap_or([1.0; 4]),
                    });
                    positions.push(position);
                }
                simplified = thinned;
                simplify_error = error;
            }
        }
    }
    if stalled(&simplified) {
        // Fallback (spec §3.3, "the builder must terminate"): simplification
        // by vertex clustering, which does not preserve the topology but
        // reaches the target even with many small closed pieces. The
        // locked vertices stay where they are. The error is relative
        // to the extent: we report it in mesh units.
        let mut relative = 0.0f32;
        let sloppy = meshopt::simplify_sloppy_with_locks(
            &indices,
            &adapter(&positions),
            &locks,
            target,
            1.0,
            Some(&mut relative),
        );
        if stalled(&sloppy) {
            return None;
        }
        simplified = sloppy;
        simplify_error = relative * meshopt::simplify_scale(&adapter(&positions));
    }

    // New vertices come after every vertex of the mesh: `build` moves them to
    // their place once the level is done.
    let added_from = mesh.positions.len() as u32;
    let first_new = global.len() as u32;
    let parents: Vec<Vec<u32>> = split_into_clusters(&simplified, &positions)
        .into_iter()
        .map(|local| {
            local.into_iter().map(|l| if l < first_new { global[l as usize] } else { added_from + (l - first_new) }).collect()
        })
        .collect();

    let child_spheres: Vec<Sphere> =
        children.iter().map(|&c| dag.clusters[c as usize].lod_sphere).collect();
    let max_child_error =
        children.iter().map(|&c| dag.clusters[c as usize].lod_error).fold(0.0f32, f32::max);
    let floor = if mesh.detail_floor > 0.0 { mesh.detail_floor * mean_edge(&simplified, &positions) } else { 0.0 };
    Some(Reduced {
        parents,
        error: simplify_error.max(floor).max(max_child_error),
        sphere: Sphere::enclosing(&child_spheres),
        simplify_error,
        added,
        added_from,
    })
}
