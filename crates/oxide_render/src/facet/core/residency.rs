//! Page residency and cut selection on the encoded data: the
//! CPU reference of what the GPU does with streaming (spec §5–6).
//!
//! Rules, for a cluster `c` read from a resident page:
//! - `c` can be drawn only if the group it is a child of is
//!   *available* (or `c` is a root) and the projected parent error exceeds
//!   one pixel;
//! - it is, if its own projected error is at most one pixel, or if the
//!   group that produced it is not available (streaming leaf: the finer
//!   children are not there yet).
//!
//! A group is available if all the pages of its children are resident and
//! so are the groups of its parents. Availability is thus monotonic
//! going up the DAG and every leaf → root chain has a single cluster drawn.

use glam::Vec3;

use super::cut::LodView;
use super::format::{GpuCluster, MeshData, NONE, page_cluster};
use super::math::Sphere;

/// Availability of the groups given the residency of the pages. The group of a
/// parent always comes after the group of the child, so it is computed from the
/// last (the coarsest) to the first.
pub fn available_groups(mesh: &MeshData, resident: &[bool]) -> Vec<bool> {
    let n = mesh.group_page_ranges.len();
    let mut available = vec![false; n];
    for g in (0..n).rev() {
        let pages_ok = mesh.group_pages(g as u32).iter().all(|&p| resident[p as usize]);
        let [start, count] = mesh.group_parent_ranges[g];
        let parents_ok = mesh.group_parent_groups[start as usize..(start + count) as usize]
            .iter()
            .all(|&pg| {
                debug_assert!(pg as usize > g, "a parent's group comes later");
                available[pg as usize]
            });
        available[g] = pages_ok && parents_ok;
    }
    available
}

fn sphere(v: [f32; 4]) -> Sphere {
    Sphere::new(Vec3::new(v[0], v[1], v[2]), v[3])
}

/// The test of a cluster, same as the shader's.
pub fn draws(view: &LodView, cluster: &GpuCluster, available: &[bool]) -> bool {
    let group_ok = cluster.group == NONE || available[cluster.group as usize];
    if !group_ok || view.projected(cluster.parent_error, &sphere(cluster.parent_sphere)) <= 1.0 {
        return false;
    }
    let streaming_leaf = cluster.generating_group != NONE && !available[cluster.generating_group as usize];
    streaming_leaf || view.projected(cluster.lod_error, &sphere(cluster.lod_sphere)) <= 1.0
}

/// Outcome of a selection: clusters drawn and missing pages requested.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub clusters: Vec<(u32, u32)>,
    pub requested: Vec<u32>,
}

/// Traversal of the hierarchy with the resident pages. `page` returns the
/// data of a resident page.
pub fn select<'a>(
    mesh: &MeshData,
    page: impl Fn(u32) -> &'a [u32],
    resident: &[bool],
    view: &LodView,
) -> Selection {
    let available = available_groups(mesh, resident);
    let mut selection = Selection::default();
    let mut stack = vec![mesh.root_node];
    while let Some(node) = stack.pop() {
        for slot in &mesh.nodes[node as usize] {
            if slot.is_empty() {
                continue;
            }
            let parent = Sphere::new(
                Vec3::new(slot.parent_sphere[0], slot.parent_sphere[1], slot.parent_sphere[2]),
                slot.parent_sphere[3],
            );
            if view.projected(slot.max_parent_error, &parent) <= 1.0 {
                continue;
            }
            if !slot.is_leaf() {
                stack.push(slot.child);
                continue;
            }
            if !resident[slot.page() as usize] {
                selection.requested.push(slot.page());
                continue;
            }
            let data = page(slot.page());
            for i in slot.first_cluster()..slot.first_cluster() + slot.cluster_count() {
                if draws(view, &page_cluster(data, i), &available) {
                    selection.clusters.push((slot.page(), i));
                }
            }
        }
    }
    selection.clusters.sort_unstable();
    selection.requested.sort_unstable();
    selection.requested.dedup();
    selection
}

/// Closes a set of pages over the dependencies (parents before children) and
/// adds the roots.
pub fn close_over_dependencies(mesh: &MeshData, resident: &mut [bool]) {
    for (p, entry) in mesh.pages.iter().enumerate() {
        if entry.root == 1 {
            resident[p] = true;
        }
    }
    // The dependencies point to earlier pages: a backward pass is enough
    // for the direct dependencies, repeated until something changes.
    loop {
        let mut changed = false;
        for p in (0..mesh.pages.len()).rev() {
            if resident[p] {
                for &d in mesh.dependencies(p as u32) {
                    if !resident[d as usize] {
                        resident[d as usize] = true;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}
