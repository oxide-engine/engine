//! Residenza delle pagine e selezione del taglio sui dati codificati: il
//! riferimento CPU di quello che fa la GPU con lo streaming (spec §5–6).
//!
//! Regole, per un cluster `c` letto da una pagina residente:
//! - `c` può essere disegnato solo se il gruppo di cui è figlio è
//!   *disponibile* (o `c` è radice) e l'errore del genitore proiettato supera
//!   un pixel;
//! - lo è se il proprio errore proiettato è al più un pixel, oppure se il
//!   gruppo che lo ha prodotto non è disponibile (foglia di streaming: i figli
//!   più fini non ci sono ancora).
//!
//! Un gruppo è disponibile se tutte le pagine dei suoi figli sono residenti e
//! lo sono i gruppi dei suoi genitori. La disponibilità così è monotona
//! salendo nel DAG e ogni catena foglia → radice ha un solo cluster disegnato.

use glam::Vec3;

use super::cut::LodView;
use super::format::{GpuCluster, MeshData, NONE, page_cluster};
use super::math::Sphere;

/// Disponibilità dei gruppi data la residenza delle pagine. Il gruppo di un
/// genitore viene sempre dopo il gruppo del figlio, quindi si calcola dagli
/// ultimi (i più grossolani) ai primi.
pub fn available_groups(mesh: &MeshData, resident: &[bool]) -> Vec<bool> {
    let n = mesh.group_page_ranges.len();
    let mut available = vec![false; n];
    for g in (0..n).rev() {
        let pages_ok = mesh.group_pages(g as u32).iter().all(|&p| resident[p as usize]);
        let [start, count] = mesh.group_parent_ranges[g];
        let parents_ok = mesh.group_parent_groups[start as usize..(start + count) as usize]
            .iter()
            .all(|&pg| {
                debug_assert!(pg as usize > g, "il gruppo di un genitore viene dopo");
                available[pg as usize]
            });
        available[g] = pages_ok && parents_ok;
    }
    available
}

fn sphere(v: [f32; 4]) -> Sphere {
    Sphere::new(Vec3::new(v[0], v[1], v[2]), v[3])
}

/// Il test di un cluster, uguale a quello dello shader.
pub fn draws(view: &LodView, cluster: &GpuCluster, available: &[bool]) -> bool {
    let group_ok = cluster.group == NONE || available[cluster.group as usize];
    if !group_ok || view.projected(cluster.parent_error, &sphere(cluster.parent_sphere)) <= 1.0 {
        return false;
    }
    let streaming_leaf = cluster.generating_group != NONE && !available[cluster.generating_group as usize];
    streaming_leaf || view.projected(cluster.lod_error, &sphere(cluster.lod_sphere)) <= 1.0
}

/// Esito di una selezione: cluster disegnati e pagine mancanti richieste.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub clusters: Vec<(u32, u32)>,
    pub requested: Vec<u32>,
}

/// Traversata della gerarchia con le pagine residenti. `page` restituisce i
/// dati di una pagina residente.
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

/// Chiude un insieme di pagine sulle dipendenze (genitori prima dei figli) e
/// aggiunge le radici.
pub fn close_over_dependencies(mesh: &MeshData, resident: &mut [bool]) {
    for (p, entry) in mesh.pages.iter().enumerate() {
        if entry.root == 1 {
            resident[p] = true;
        }
    }
    // Le dipendenze puntano a pagine precedenti: una passata all'indietro basta
    // per le dipendenze dirette, si ripete finché cambia qualcosa.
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
