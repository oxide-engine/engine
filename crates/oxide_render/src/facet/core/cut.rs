//! Selezione del taglio del DAG (spec §6), riferimento CPU della traversata
//! che fa la GPU.
//!
//! ```text
//! projected(err, sphere) = err * lodScale / max(dist(sphere) - radius, near)
//! visita uno slot     se projected(maxParentError) > 1
//! disegna un cluster  se projected(ownError) <= 1 e projected(parentError) > 1
//! ```
//!
//! Errori e sfere sono monotoni salendo nel DAG, quindi lungo ogni catena
//! foglia → radice il test cambia esito una volta sola: ogni parte della mesh
//! è coperta da esattamente un cluster.

use glam::Vec3;

use super::dag::{Cluster, Dag};
use super::hierarchy::{ChildRef, Hierarchy, Slot};
use super::math::Sphere;

/// Parametri di una vista per la scelta del LOD, nello spazio della mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LodView {
    pub position: Vec3,
    /// `0.5 · P[1][1] · altezza in pixel / pixel per errore`.
    pub lod_scale: f32,
    /// Distanza minima: evita la divisione per zero dentro la sfera.
    pub near: f32,
}

impl LodView {
    /// Vista prospettica con campo verticale `fov_y` (radianti) su `height`
    /// pixel; `pixels` è l'errore tollerato in pixel (1 nella spec).
    pub fn perspective(position: Vec3, fov_y: f32, height: f32, pixels: f32, near: f32) -> Self {
        let p11 = 1.0 / (fov_y * 0.5).tan();
        Self { position, lod_scale: 0.5 * p11 * height / pixels, near }
    }

    /// Errore `err` della sfera proiettato in pixel (diviso la soglia).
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

/// Selezione per forza bruta su tutti i cluster (indici del DAG, ordinati).
pub fn select_flat(dag: &Dag, view: &LodView) -> Vec<u32> {
    (0..dag.clusters.len() as u32).filter(|&c| view.draws(&dag.clusters[c as usize])).collect()
}

/// Selezione attraverso la gerarchia, come la farà la GPU (indici del DAG, ordinati).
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

/// Triangoli di una selezione.
pub fn triangles(dag: &Dag, selection: &[u32]) -> usize {
    selection.iter().map(|&c| dag.clusters[c as usize].triangle_count()).sum()
}
