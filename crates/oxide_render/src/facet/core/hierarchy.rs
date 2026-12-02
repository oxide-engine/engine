//! Gerarchia di culling sopra i cluster (spec §3.4): un albero a 4 figli per
//! ogni livello del DAG, più un albero sopra le radici dei livelli.
//!
//! Ogni slot conserva box, sfera e gli estremi degli errori del sottoalbero,
//! così la traversata scarta interi rami che sono già troppo dettagliati o
//! fuori vista. I cluster vengono riordinati perché ogni foglia della
//! gerarchia ne indichi un intervallo contiguo.

use glam::Vec3;

use super::dag::{Cluster, Dag, NO_GROUP};
use super::math::{Aabb, Sphere};

/// Figli per nodo.
pub const FANOUT: usize = 4;
/// Al più tanti cluster in una foglia della gerarchia: una foglia sta in una
/// pagina sola, e 24 cluster pieni stanno in 128 KiB.
pub const MAX_LEAF_CLUSTERS: usize = 24;

/// A cosa punta uno slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildRef {
    Empty,
    Node(u32),
    /// Intervallo di cluster nell'ordine di [`Hierarchy::clusters`].
    Clusters { start: u32, count: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub aabb: Aabb,
    /// Contiene le sfere LOD dei cluster del sottoalbero.
    pub lod_sphere: Sphere,
    /// Contiene le sfere dei genitori dei cluster del sottoalbero.
    pub parent_sphere: Sphere,
    pub min_error: f32,
    pub max_parent_error: f32,
    pub child: ChildRef,
}

impl Slot {
    pub const EMPTY: Self = Self {
        aabb: Aabb::EMPTY,
        lod_sphere: Sphere { center: Vec3::ZERO, radius: 0.0 },
        parent_sphere: Sphere { center: Vec3::ZERO, radius: 0.0 },
        min_error: f32::INFINITY,
        max_parent_error: 0.0,
        child: ChildRef::Empty,
    };

    fn merge(slots: &[Slot], child: ChildRef) -> Slot {
        let live: Vec<&Slot> = slots.iter().filter(|s| s.child != ChildRef::Empty).collect();
        let lod: Vec<Sphere> = live.iter().map(|s| s.lod_sphere).collect();
        let parent: Vec<Sphere> = live.iter().map(|s| s.parent_sphere).collect();
        Slot {
            aabb: live.iter().fold(Aabb::EMPTY, |a, s| a.union(&s.aabb)),
            lod_sphere: Sphere::enclosing(&lod),
            parent_sphere: Sphere::enclosing(&parent),
            min_error: live.iter().map(|s| s.min_error).fold(f32::INFINITY, f32::min),
            max_parent_error: live.iter().map(|s| s.max_parent_error).fold(0.0, f32::max),
            child,
        }
    }

    fn from_clusters(clusters: &[Cluster], start: u32) -> Slot {
        let lod: Vec<Sphere> = clusters.iter().map(|c| c.lod_sphere).collect();
        let parent: Vec<Sphere> = clusters.iter().map(|c| c.parent_sphere).collect();
        Slot {
            aabb: clusters.iter().fold(Aabb::EMPTY, |a, c| a.union(&c.aabb)),
            lod_sphere: Sphere::enclosing(&lod),
            parent_sphere: Sphere::enclosing(&parent),
            min_error: clusters.iter().map(|c| c.lod_error).fold(f32::INFINITY, f32::min),
            max_parent_error: clusters.iter().map(|c| c.parent_error).fold(0.0, f32::max),
            child: ChildRef::Clusters { start, count: clusters.len() as u32 },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub slots: [Slot; FANOUT],
}

#[derive(Clone, Debug)]
pub struct Hierarchy {
    /// Nodi; la radice è [`Hierarchy::root_node`].
    pub nodes: Vec<Node>,
    /// Cluster del DAG nell'ordine delle foglie della gerarchia.
    pub clusters: Vec<u32>,
    /// Slot che descrive la radice (box ed errori di tutta la mesh); punta
    /// sempre a un nodo.
    pub root: Slot,
}

impl Hierarchy {
    pub fn root_node(&self) -> u32 {
        match self.root.child {
            ChildRef::Node(n) => n,
            _ => unreachable!("la radice è sempre un nodo"),
        }
    }

    /// Profondità massima: quante passate servono alla traversata livello per livello.
    pub fn depth(&self) -> u32 {
        fn walk(h: &Hierarchy, node: u32) -> u32 {
            1 + h.nodes[node as usize]
                .slots
                .iter()
                .filter_map(|s| match s.child {
                    ChildRef::Node(n) => Some(walk(h, n)),
                    _ => None,
                })
                .max()
                .unwrap_or(0)
        }
        walk(self, self.root_node())
    }
}

/// Elemento da organizzare in albero: un insieme di cluster già piazzato o un nodo.
#[derive(Clone, Copy)]
struct Item {
    slot: Slot,
    key: u32,
}

/// Costruisce la gerarchia del DAG.
pub fn build(dag: &Dag) -> Hierarchy {
    // Insiemi di cluster per le foglie: i genitori prodotti dallo stesso
    // gruppo (condividono errore e sfera), per le foglie del DAG il gruppo di
    // cui sono figli. L'ordine segue l'indice del cluster, quindi è deterministico.
    let max_level = dag.clusters.iter().map(|c| c.level).max().unwrap_or(0);
    let mut sets_per_level: Vec<Vec<Vec<u32>>> = vec![Vec::new(); max_level as usize + 1];
    {
        let mut by_key: std::collections::BTreeMap<(u32, u32, u32), Vec<u32>> = Default::default();
        for (i, c) in dag.clusters.iter().enumerate() {
            // Le radici stanno in insiemi propri: finiscono nelle pagine radice.
            let key = if c.group == NO_GROUP {
                (c.level, 0, c.generating_group)
            } else if c.generating_group != NO_GROUP {
                (c.level, 1, c.generating_group)
            } else {
                (c.level, 2, c.group)
            };
            by_key.entry(key).or_default().push(i as u32);
        }
        for ((level, _, _), members) in by_key {
            for chunk in members.chunks(MAX_LEAF_CLUSTERS) {
                sets_per_level[level as usize].push(chunk.to_vec());
            }
        }
    }

    let mut hierarchy = Hierarchy { nodes: Vec::new(), clusters: Vec::new(), root: Slot::EMPTY };

    // Dal livello più grossolano al più fine: i cluster grossolani stanno
    // all'inizio, come serviranno alle pagine radice.
    let mut level_roots = Vec::new();
    for sets in sets_per_level.iter().rev() {
        if sets.is_empty() {
            continue;
        }
        let mut items: Vec<Item> = sets
            .iter()
            .enumerate()
            .map(|(k, set)| {
                let start = hierarchy.clusters.len() as u32;
                hierarchy.clusters.extend_from_slice(set);
                let members: Vec<Cluster> = set.iter().map(|&c| dag.clusters[c as usize].clone()).collect();
                Item { slot: Slot::from_clusters(&members, start), key: k as u32 }
            })
            .collect();
        level_roots.push(build_tree(&mut hierarchy, &mut items));
    }

    let mut top: Vec<Item> =
        level_roots.into_iter().enumerate().map(|(k, slot)| Item { slot, key: k as u32 }).collect();
    hierarchy.root = build_tree(&mut hierarchy, &mut top);
    hierarchy
}

/// Albero a 4 figli sugli elementi: divide a metà lungo l'asse più lungo dei
/// centri, due volte, e ricorre. Restituisce lo slot che descrive il sottoalbero.
fn build_tree(h: &mut Hierarchy, items: &mut [Item]) -> Slot {
    if items.len() == 1 && matches!(items[0].slot.child, ChildRef::Node(_)) {
        return items[0].slot;
    }
    let node_index = h.nodes.len() as u32;
    h.nodes.push(Node { slots: [Slot::EMPTY; FANOUT] });
    let slots: Vec<Slot> = if items.len() <= FANOUT {
        items.iter().map(|i| i.slot).collect()
    } else {
        let parts = split4(items);
        parts.into_iter().map(|part| build_tree(h, part)).collect()
    };
    let mut array = [Slot::EMPTY; FANOUT];
    array[..slots.len()].copy_from_slice(&slots);
    h.nodes[node_index as usize].slots = array;
    Slot::merge(&array, ChildRef::Node(node_index))
}

fn split4(items: &mut [Item]) -> Vec<&mut [Item]> {
    let (a, b) = split2(items);
    let (a1, a2) = split2(a);
    let (b1, b2) = split2(b);
    [a1, a2, b1, b2].into_iter().filter(|p| !p.is_empty()).collect()
}

fn split2(items: &mut [Item]) -> (&mut [Item], &mut [Item]) {
    if items.len() < 2 {
        return items.split_at_mut(items.len());
    }
    let centers = Aabb::from_points(items.iter().map(|i| i.slot.aabb.center()));
    let extent = centers.extent();
    let axis = if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    };
    items.sort_by(|a, b| {
        a.slot.aabb.center()[axis].total_cmp(&b.slot.aabb.center()[axis]).then(a.key.cmp(&b.key))
    });
    let mid = items.len() / 2;
    items.split_at_mut(mid)
}
