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

use glam::Vec3;

use super::math::{Aabb, Sphere};

// The builder needs meshoptimizer, which is C++: a browser only sees what was built elsewhere.
#[cfg(not(target_arch = "wasm32"))]
mod builder;
#[cfg(not(target_arch = "wasm32"))]
pub use builder::build;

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
    /// Its loose pieces are things with a body (shingles, planks, stones) and not sheets
    /// seen from both sides (leaves, needles, blades of grass). Where one of them goes it
    /// leaves a hole as large as itself on what it covered: a level with fewer of them comes
    /// in when a whole piece is as small as a pixel, not when it is two pixels wide as for a
    /// leaf among leaves. The roofs of a village lost half their shingles sixty metres away.
    pub solid: bool,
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
