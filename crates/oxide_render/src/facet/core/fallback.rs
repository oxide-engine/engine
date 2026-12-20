//! Fallback mesh (spec §3.5): a normal, light mesh taken from a cut
//! of the DAG, for those who cannot use clusters (ray tracing, distance fields,
//! capture of the GI cards, approximate collisions).
//!
//! The cut is uniform: a cluster enters if its error is at most `e` and
//! its parent's exceeds it. Monotonic errors ⇒ every part of the mesh is
//! covered by a single cluster, as for runtime selection, and the mesh
//! stays free of cracks. The threshold `e` is the smallest one that fits in the
//! triangle budget.

use std::collections::HashMap;

use super::dag::{Dag, SourceMesh};

/// Fallback mesh, indexed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FallbackMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// Error of the cut, in mesh units.
    pub error: f32,
}

impl FallbackMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Default budget: one sixteenth of the triangles, between 128 and 65,536.
pub fn default_budget(source_triangles: usize) -> usize {
    (source_triangles / 16).clamp(128, 65_536)
}

fn in_cut(lod_error: f32, parent_error: f32, threshold: f32) -> bool {
    lod_error <= threshold && parent_error > threshold
}

/// Uniform cut with at most `budget` triangles (or the roots, if those alone
/// already exceed it).
pub fn build(source: &SourceMesh, dag: &Dag, budget: usize) -> FallbackMesh {
    let triangles_at = |threshold: f32| -> usize {
        dag.clusters
            .iter()
            .filter(|c| in_cut(c.lod_error, c.parent_error, threshold))
            .map(|c| c.triangle_count())
            .sum()
    };
    // Candidate thresholds: the errors of the clusters. The higher, the fewer triangles.
    let mut thresholds: Vec<f32> = dag.clusters.iter().map(|c| c.lod_error).collect();
    thresholds.sort_by(f32::total_cmp);
    thresholds.dedup();
    let (mut lo, mut hi) = (0usize, thresholds.len() - 1);
    if triangles_at(thresholds[hi]) > budget {
        lo = hi;
    } else {
        while lo < hi {
            let mid = (lo + hi) / 2;
            if triangles_at(thresholds[mid]) <= budget {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
    }
    let threshold = thresholds[lo];

    let mut out = FallbackMesh { error: threshold, ..Default::default() };
    let mut remap: HashMap<u32, u32> = HashMap::new();
    for cluster in dag.clusters.iter().filter(|c| in_cut(c.lod_error, c.parent_error, threshold)) {
        for &v in &cluster.indices {
            let index = *remap.entry(v).or_insert_with(|| {
                out.positions.push(source.positions[v as usize]);
                out.normals.push(source.normals.get(v as usize).copied().unwrap_or([0.0, 0.0, 1.0]));
                out.uvs.push(source.uvs.get(v as usize).copied().unwrap_or_default());
                out.positions.len() as u32 - 1
            });
            out.indices.push(index);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facet::core::{dag, testmesh, validate};

    #[test]
    fn ripiego_nel_budget_e_senza_crepe() {
        let mut mesh = testmesh::cube_sphere(64, glam::Vec3::ZERO, 1.0, 0.05);
        mesh.validate().unwrap();
        let d = dag::build(&mut mesh);
        for budget in [200, 2_000, 20_000] {
            let fallback = build(&mesh, &d, budget);
            assert!(fallback.triangle_count() <= budget, "{} > {budget}", fallback.triangle_count());
            assert!(fallback.triangle_count() > budget / 4, "too few: {}", fallback.triangle_count());
            // I rebuild the cut as a cluster selection for the crack check.
            let selection: Vec<u32> = (0..d.clusters.len() as u32)
                .filter(|&c| {
                    let c = &d.clusters[c as usize];
                    in_cut(c.lod_error, c.parent_error, fallback.error)
                })
                .collect();
            assert_eq!(validate::open_edges(&d, &mesh.positions, &selection), 0);
        }
    }
}
