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
    let key = |p: &[f32; 3]| p.map(|v| if v == 0.0 { 0u32 } else { v.to_bits() });
    let mut first: HashMap<[u32; 3], u32> = HashMap::with_capacity(positions.len());
    positions
        .iter()
        .enumerate()
        .map(|(i, p)| *first.entry(key(p)).or_insert(i as u32))
        .collect()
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

/// Builds the DAG of a mesh.
pub fn build(mesh: &SourceMesh) -> Dag {
    let remap = position_remap(&mesh.positions);
    let mut dag = Dag::default();

    for indices in split_into_clusters(&mesh.indices, &mesh.positions) {
        dag.clusters.push(cluster_from_indices(mesh, indices, 0));
    }
    let mut current: Vec<u32> = (0..dag.clusters.len() as u32).collect();
    let mut level = 0u32;

    while current.len() > 1 {
        let groups = partition(&dag, &current, &remap, &mesh.positions);
        let locked = locked_vertices(&dag, &groups, &remap);

        let reduced: Vec<Option<Reduced>> = groups
            .par_iter()
            .map(|children| reduce_group(mesh, &dag, children, &locked, &remap))
            .collect();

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
    parents: Vec<Vec<u32>>,
    error: f32,
    sphere: Sphere,
    simplify_error: f32,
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
    let locks: Vec<bool> = global.iter().map(|&i| locked[remap[i as usize] as usize]).collect();

    let target = (triangles / 2) * 3;
    let simplify = |options: SimplifyOptions| {
        let mut error = 0.0f32;
        let result = meshopt::simplify_with_attributes_and_locks(
            &indices,
            &adapter(&positions),
            &attributes,
            weights,
            stride * 4,
            &locks,
            target,
            f32::MAX,
            options,
            Some(&mut error),
        );
        (result, error)
    };
    let (mut simplified, mut simplify_error) =
        simplify(SimplifyOptions::ErrorAbsolute | SimplifyOptions::Prune);
    if simplified.is_empty() {
        // Pruning removed everything: without pruning the group stays visible.
        (simplified, simplify_error) = simplify(SimplifyOptions::ErrorAbsolute);
    }
    let stalled = |s: &Vec<u32>| s.is_empty() || s.len() / 3 > (triangles as f32 * STALL_RATIO) as usize;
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

    let parents: Vec<Vec<u32>> = split_into_clusters(&simplified, &positions)
        .into_iter()
        .map(|local| local.into_iter().map(|l| global[l as usize]).collect())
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
    })
}
