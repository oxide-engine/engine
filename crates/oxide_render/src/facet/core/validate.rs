//! Controlli di conformità sul DAG (spec §9): invarianti I1/I2, taglio
//! singolo, assenza di crepe.

use std::collections::HashMap;

use super::cut::LodView;
use super::dag::{Dag, NO_GROUP, position_remap};

/// I1 (errori e sfere monotoni) e I2 (genitori di un gruppo uniformi).
pub fn check_invariants(dag: &Dag) -> Result<(), String> {
    for (g, group) in dag.groups.iter().enumerate() {
        if group.parents.is_empty() {
            return Err(format!("gruppo {g} senza genitori"));
        }
        for &c in &group.children {
            let child = &dag.clusters[c as usize];
            if child.group != g as u32 {
                return Err(format!("cluster {c}: gruppo {} invece di {g}", child.group));
            }
            if child.parent_error != group.error || child.parent_sphere != group.sphere {
                return Err(format!("cluster {c}: errore o sfera del genitore diversi da quelli del gruppo {g}"));
            }
            if group.error < child.lod_error {
                return Err(format!("I1: gruppo {g} errore {} < errore del figlio {c} {}", group.error, child.lod_error));
            }
            if !group.sphere.contains(&child.lod_sphere) {
                return Err(format!("I1: la sfera del gruppo {g} non contiene quella del figlio {c}"));
            }
        }
        for &p in &group.parents {
            let parent = &dag.clusters[p as usize];
            if parent.lod_error != group.error || parent.lod_sphere != group.sphere {
                return Err(format!("I2: genitore {p} con errore o sfera diversi dal gruppo {g}"));
            }
            if parent.generating_group != g as u32 {
                return Err(format!("genitore {p}: gruppo generatore {} invece di {g}", parent.generating_group));
            }
        }
    }
    for (i, c) in dag.clusters.iter().enumerate() {
        if c.group == NO_GROUP && c.parent_error != f32::INFINITY {
            return Err(format!("radice {i} con errore del genitore finito"));
        }
        if c.triangle_count() == 0 || c.triangle_count() > super::dag::MAX_CLUSTER_TRIANGLES {
            return Err(format!("cluster {i} con {} triangoli", c.triangle_count()));
        }
    }
    Ok(())
}

/// Taglio singolo: lungo ogni catena foglia → radice esattamente un cluster
/// è disegnato. I genitori di un gruppo condividono errore e sfera, quindi
/// basta seguirne uno.
pub fn check_single_cut(dag: &Dag, view: &LodView) -> Result<(), String> {
    for (leaf, cluster) in dag.clusters.iter().enumerate().filter(|(_, c)| c.level == 0) {
        let mut drawn = 0;
        let mut current = cluster;
        loop {
            if view.draws(current) {
                drawn += 1;
            }
            if current.group == NO_GROUP {
                break;
            }
            let group = &dag.groups[current.group as usize];
            current = &dag.clusters[group.parents[0] as usize];
        }
        if drawn != 1 {
            return Err(format!("foglia {leaf}: {drawn} cluster disegnati lungo la catena"));
        }
    }
    Ok(())
}

/// Spigoli del taglio che non sono condivisi da esattamente due triangoli,
/// confrontando le posizioni. Su una mesh chiusa devono essere zero: uno
/// spigolo con un solo triangolo è una crepa.
pub fn open_edges(dag: &Dag, positions: &[[f32; 3]], selection: &[u32]) -> usize {
    let remap = position_remap(positions);
    let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
    for &c in selection {
        for tri in dag.clusters[c as usize].indices.chunks_exact(3) {
            let t = [remap[tri[0] as usize], remap[tri[1] as usize], remap[tri[2] as usize]];
            if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
                continue;
            }
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
    }
    edges.values().filter(|&&n| n != 2).count()
}
