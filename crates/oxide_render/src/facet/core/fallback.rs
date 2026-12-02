//! Mesh di ripiego (spec §3.5): una mesh normale e leggera presa da un taglio
//! del DAG, per chi non sa usare i cluster (ray tracing, campi di distanza,
//! cattura delle card della GI, collisioni approssimate).
//!
//! Il taglio è uniforme: un cluster entra se il suo errore è al più `e` e
//! quello del genitore lo supera. Errori monotoni ⇒ ogni parte della mesh è
//! coperta da un solo cluster, come per la selezione a runtime, e la mesh
//! resta senza crepe. La soglia `e` è la più piccola che sta nel budget di
//! triangoli.

use std::collections::HashMap;

use super::dag::{Dag, SourceMesh};

/// Mesh di ripiego, indicizzata.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FallbackMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// Errore del taglio, in unità della mesh.
    pub error: f32,
}

impl FallbackMesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Budget di default: un sedicesimo dei triangoli, fra 128 e 65 536.
pub fn default_budget(source_triangles: usize) -> usize {
    (source_triangles / 16).clamp(128, 65_536)
}

fn in_cut(lod_error: f32, parent_error: f32, threshold: f32) -> bool {
    lod_error <= threshold && parent_error > threshold
}

/// Taglio uniforme con al più `budget` triangoli (o le radici, se già quelle
/// li superano).
pub fn build(source: &SourceMesh, dag: &Dag, budget: usize) -> FallbackMesh {
    let triangles_at = |threshold: f32| -> usize {
        dag.clusters
            .iter()
            .filter(|c| in_cut(c.lod_error, c.parent_error, threshold))
            .map(|c| c.triangle_count())
            .sum()
    };
    // Soglie candidate: gli errori dei cluster. Più è alta, meno triangoli.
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
        let d = dag::build(&mesh);
        for budget in [200, 2_000, 20_000] {
            let fallback = build(&mesh, &d, budget);
            assert!(fallback.triangle_count() <= budget, "{} > {budget}", fallback.triangle_count());
            assert!(fallback.triangle_count() > budget / 4, "troppo pochi: {}", fallback.triangle_count());
            // Ricostruisco il taglio come selezione di cluster per il controllo delle crepe.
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
