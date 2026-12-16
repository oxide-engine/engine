//! Culling hierarchy above the clusters (spec §3.4): a tree with 4 children per
//! each level of the DAG, plus a tree above the roots of the levels.
//!
//! Each slot keeps the box, the sphere and the extremes of the errors of the subtree,
//! so the traversal discards whole branches that are already too detailed or
//! out of view. The clusters are reordered so that each leaf of the
//! hierarchy indicates a contiguous range of them.

use glam::Vec3;

use super::dag::{Cluster, Dag, NO_GROUP};
use super::math::{Aabb, Sphere};

/// Children per node.
pub const FANOUT: usize = 4;
/// At most this many clusters in a leaf of the hierarchy: a leaf fits in a
/// single page, and 24 full clusters fit in 128 KiB.
pub const MAX_LEAF_CLUSTERS: usize = 24;

/// What a slot points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildRef {
    Empty,
    Node(u32),
    /// Range of clusters in the order of [`Hierarchy::clusters`].
    Clusters { start: u32, count: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub aabb: Aabb,
    /// Contains the LOD spheres of the clusters of the subtree.
    pub lod_sphere: Sphere,
    /// Contains the spheres of the parents of the clusters of the subtree.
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
    /// Nodes; the root is [`Hierarchy::root_node`].
    pub nodes: Vec<Node>,
    /// Clusters of the DAG in the order of the leaves of the hierarchy.
    pub clusters: Vec<u32>,
    /// Slot that describes the root (box and errors of the whole mesh); it always
    /// points to a node.
    pub root: Slot,
}

impl Hierarchy {
    pub fn root_node(&self) -> u32 {
        match self.root.child {
            ChildRef::Node(n) => n,
            _ => unreachable!("the root is always a node"),
        }
    }

    /// Maximum depth: how many passes the level-by-level traversal needs.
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

/// Item to organize into a tree: an already placed set of clusters or a node.
#[derive(Clone, Copy)]
struct Item {
    slot: Slot,
    key: u32,
}

/// Builds the hierarchy of the DAG.
pub fn build(dag: &Dag) -> Hierarchy {
    // Sets of clusters for the leaves: the parents produced by the same
    // group (they share error and sphere), for the leaves of the DAG the group
    // they are children of. The order follows the cluster index, so it is deterministic.
    let max_level = dag.clusters.iter().map(|c| c.level).max().unwrap_or(0);
    let mut sets_per_level: Vec<Vec<Vec<u32>>> = vec![Vec::new(); max_level as usize + 1];
    {
        let mut by_key: std::collections::BTreeMap<(u32, u32, u32), Vec<u32>> = Default::default();
        for (i, c) in dag.clusters.iter().enumerate() {
            // The roots stay in sets of their own: they end up in the root pages.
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

    // From the coarsest level to the finest: the coarse clusters sit
    // at the start, as the root pages will need them.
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

/// 4-child tree over the items: splits in half along the longest axis of the
/// centers, twice, and recurses. Returns the slot that describes the subtree.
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
