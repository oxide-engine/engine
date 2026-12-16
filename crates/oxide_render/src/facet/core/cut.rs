//! DAG cut selection (spec §6), CPU reference of the traversal
//! that the GPU does.
//!
//! ```text
//! projected(err, sphere) = err * lodScale / max(dist(sphere) - radius, near)
//! visit a slot     if projected(maxParentError) > 1
//! draw a cluster   if projected(ownError) <= 1 and projected(parentError) > 1
//! ```
//!
//! Errors and spheres are monotonic going up the DAG, so along every
//! leaf → root chain the test flips outcome only once: every part of the mesh
//! is covered by exactly one cluster.

use glam::Vec3;

use super::dag::{Cluster, Dag};
use super::hierarchy::{ChildRef, Hierarchy, Slot};
use super::math::Sphere;

/// Parameters of a view for LOD selection, in mesh space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodView {
    pub position: Vec3,
    /// `0.5 · P[1][1] · height in pixels / pixels per error`.
    pub lod_scale: f32,
    /// Minimum distance: avoids division by zero inside the sphere.
    pub near: f32,
}

impl LodView {
    /// Perspective view with vertical field `fov_y` (radians) over `height`
    /// pixels; `pixels` is the tolerated error in pixels (1 in the spec).
    pub fn perspective(position: Vec3, fov_y: f32, height: f32, pixels: f32, near: f32) -> Self {
        let p11 = 1.0 / (fov_y * 0.5).tan();
        Self { position, lod_scale: 0.5 * p11 * height / pixels, near }
    }

    /// Error `err` of the sphere projected into pixels (divided by the threshold).
    pub fn projected(&self, err: f32, sphere: &Sphere) -> f32 {
        if err == 0.0 {
            return 0.0;
        }
        let distance = (sphere.center - self.position).length() - sphere.radius;
        err * self.lod_scale / distance.max(self.near)
    }

    pub fn draws(&self, c: &Cluster) -> bool {
        self.projected(c.lod_error, &c.lod_sphere) <= 1.0
            && self.projected(c.parent_error, &c.parent_sphere) > 1.0
    }

    pub fn visits(&self, slot: &Slot) -> bool {
        self.projected(slot.max_parent_error, &slot.parent_sphere) > 1.0
    }
}

/// Brute-force selection over all the clusters (DAG indices, sorted).
pub fn select_flat(dag: &Dag, view: &LodView) -> Vec<u32> {
    (0..dag.clusters.len() as u32).filter(|&c| view.draws(&dag.clusters[c as usize])).collect()
}

/// Selection through the hierarchy, as the GPU will do it (DAG indices, sorted).
pub fn select_hierarchy(dag: &Dag, hierarchy: &Hierarchy, view: &LodView) -> Vec<u32> {
    let mut selected = Vec::new();
    let mut stack = vec![hierarchy.root_node()];
    while let Some(node) = stack.pop() {
        for slot in &hierarchy.nodes[node as usize].slots {
            if slot.child == ChildRef::Empty || !view.visits(slot) {
                continue;
            }
            match slot.child {
                ChildRef::Node(n) => stack.push(n),
                ChildRef::Clusters { start, count } => {
                    for &c in &hierarchy.clusters[start as usize..(start + count) as usize] {
                        if view.draws(&dag.clusters[c as usize]) {
                            selected.push(c);
                        }
                    }
                }
                ChildRef::Empty => {}
            }
        }
    }
    selected.sort_unstable();
    selected
}

/// Triangles of a selection.
pub fn triangles(dag: &Dag, selection: &[u32]) -> usize {
    selection.iter().map(|&c| dag.clusters[c as usize].triangle_count()).sum()
}
