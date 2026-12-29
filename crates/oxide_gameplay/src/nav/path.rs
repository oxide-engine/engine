//! Pathfinding on the navmesh: A* on the surfaces (8 directions),
//! then shortening to a straight line where the navmesh allows it (paths
//! do not follow the grid).
//!
//! The functions only read the [`NavMesh`], which is immutable and shared
//! (`Arc`): they are called from several threads at once.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use bevy::prelude::*;

use super::build::DIRS;
use super::{NO_LINK, NavMesh};

/// Working memory of A*, one per thread and reused between searches: one
/// cost and one parent per node, valid only if `stamp` is that of the
/// current search (so nothing is cleared between one search and the next).
#[derive(Default)]
struct Scratch {
    cost: Vec<f32>,
    parent: Vec<u32>,
    stamp: Vec<u32>,
    current: u32,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

impl NavMesh {
    /// The node closest to `p`: first in its column (the surface below,
    /// or just above within a step), then in rings of cells that get
    /// wider up to `max_distance`.
    pub fn nearest_node(&self, p: Vec3, max_distance: f32) -> Option<u32> {
        self.nearest_node_where(p, max_distance, |_| true)
    }

    /// As [`NavMesh::nearest_node`], among the nodes that `fits` accepts.
    pub fn nearest_node_where(&self, p: Vec3, max_distance: f32, fits: impl Fn(Vec3) -> bool) -> Option<u32> {
        let grid = self.grid?;
        let cx = ((p.x - grid.origin.x) / grid.cell).floor() as i64;
        let cy = ((p.y - grid.origin.y) / grid.cell).floor() as i64;
        let rings = (max_distance / grid.cell).ceil() as i64;
        let reach = self.settings.step_height + self.settings.agent_height * 0.5;
        let mut best: Option<(f32, u32)> = None;
        for ring in 0..=rings {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let (x, y) = (cx + dx, cy + dy);
                    if x < 0 || y < 0 || x as usize >= grid.width || y as usize >= grid.depth {
                        continue;
                    }
                    for node in self.column_nodes(x as usize, y as usize) {
                        if self.is_removed(node) {
                            continue;
                        }
                        let h = self.heights[node as usize];
                        // Under the feet (or slightly above): preferred over any other.
                        let vertical = if h <= p.z + reach { (p.z - h).max(0.0) } else { (h - p.z) * 4.0 };
                        let at = self.node_position(node);
                        let d = Vec2::new(at.x - p.x, at.y - p.y).length() + vertical;
                        if best.is_none_or(|(bd, _)| d < bd) && fits(at) {
                            best = Some((d, node));
                        }
                    }
                }
            }
            // Found something within this ring: later rings are farther.
            if best.is_some_and(|(d, _)| d <= ring as f32 * grid.cell) {
                break;
            }
        }
        best.filter(|(d, _)| *d <= max_distance + self.settings.agent_height).map(|(_, n)| n)
    }

    /// Where one can walk above or below `p`: the surface nearest in height, at most
    /// `up_down` metres away.
    pub fn surface_at(&self, p: Vec3, up_down: f32) -> Option<Vec3> {
        let grid = self.grid?;
        let (x, y) = (((p.x - grid.origin.x) / grid.cell).floor(), ((p.y - grid.origin.y) / grid.cell).floor());
        if x < 0.0 || y < 0.0 || x as usize >= grid.width || y as usize >= grid.depth {
            return None;
        }
        let heights = self.column_nodes(x as usize, y as usize).filter(|node| !self.is_removed(*node)).map(|node| self.heights[node as usize]);
        let height = heights.min_by(|a, b| (a - p.z).abs().total_cmp(&(b - p.z).abs()))?;
        ((height - p.z).abs() <= up_down).then(|| p.with_z(height))
    }

    /// The path from `from` to `to`, already shortened. The first point is `from`
    /// brought onto the navmesh, the last `to` brought onto the navmesh.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        self.find_path_from(from, to, |_| true)
    }

    /// As [`NavMesh::find_path`], for who can be off the navmesh, pressed against a wall or
    /// the post of a door: the path begins from the nearest point that `reaches` accepts, and
    /// not from one on the other side of the wall. If it accepts none, from the nearest.
    pub fn find_path_from(&self, from: Vec3, to: Vec3, reaches: impl Fn(Vec3) -> bool) -> Option<Vec<Vec3>> {
        let snap = (self.settings.agent_radius * 4.0).max(2.0);
        let cell = self.grid.map_or(0.0, |grid| grid.cell);
        // On the navmesh there is nothing in between.
        let here = |node: Vec3| (node.x - from.x).abs().max((node.y - from.y).abs()) <= cell * 0.51;
        let start = self.nearest_node_where(from, snap, |node| here(node) || reaches(node)).or_else(|| self.nearest_node(from, snap))?;
        let goal = self.nearest_node(to, snap)?;
        if self.regions.get(start as usize) != self.regions.get(goal as usize) {
            return None;
        }
        let nodes = self.astar(start, goal)?;
        let nodes = self.smooth(&nodes);
        let mut points: Vec<Vec3> = nodes.iter().map(|&n| self.node_position(n)).collect();
        // Endpoints: the real positions at the navmesh height, if they fall
        // in their node's cell (otherwise they are off the navmesh and the
        // node's centre is kept).
        let half = self.grid.map_or(0.0, |g| g.cell * 0.5);
        let inside = |p: Vec3, node: u32| {
            let at = self.node_position(node);
            (p.x - at.x).abs() <= half && (p.y - at.y).abs() <= half
        };
        if inside(from, start) {
            points[0] = Vec3::new(from.x, from.y, self.heights[start as usize]);
        }
        if inside(to, goal) {
            let last = points.len() - 1;
            points[last] = Vec3::new(to.x, to.y, self.heights[goal as usize]);
        }
        if points.len() == 1 {
            points.push(points[0]);
        }
        Some(points)
    }

    /// A* with 8 directions; diagonals only if both sides are free.
    fn astar(&self, start: u32, goal: u32) -> Option<Vec<u32>> {
        #[derive(PartialEq)]
        struct Open(f32, u32);
        impl Eq for Open {}
        impl PartialOrd for Open {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for Open {
            fn cmp(&self, other: &Self) -> Ordering {
                other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
            }
        }
        let goal_at = self.node_position(goal);
        let heuristic = |node: u32| {
            let d = (self.node_position(node) - goal_at).abs();
            let (a, b) = (d.x.max(d.y), d.x.min(d.y));
            a + (std::f32::consts::SQRT_2 - 1.0) * b + d.z
        };
        let cell = self.grid?.cell;
        SCRATCH.with_borrow_mut(|scratch| {
            let count = self.heights.len();
            if scratch.stamp.len() < count {
                scratch.cost.resize(count, 0.0);
                scratch.parent.resize(count, 0);
                scratch.stamp.resize(count, 0);
            }
            scratch.current = scratch.current.wrapping_add(1);
            if scratch.current == 0 {
                scratch.stamp.fill(0);
                scratch.current = 1;
            }
            let run = scratch.current;
            let Scratch { cost, parent, stamp, .. } = scratch;
            let known = |stamp: &[u32], node: u32| stamp[node as usize] == run;
            let mut open = BinaryHeap::new();
            cost[start as usize] = 0.0;
            parent[start as usize] = start;
            stamp[start as usize] = run;
            open.push(Open(heuristic(start), start));
            while let Some(Open(estimate, node)) = open.pop() {
                let base = cost[node as usize];
                // Stale entry: the node has already been reached with a lower cost.
                if estimate - heuristic(node) > base + 1e-4 {
                    continue;
                }
                if node == goal {
                    let mut path = vec![goal];
                    let mut at = goal;
                    while at != start {
                        at = parent[at as usize];
                        path.push(at);
                    }
                    path.reverse();
                    return Some(path);
                }
                let links = self.links[node as usize];
                let mut visit = |next: u32, step: f32, open: &mut BinaryHeap<Open>| {
                    let dz = (self.heights[next as usize] - self.heights[node as usize]).abs();
                    let total = base + step * cell + dz;
                    if !known(stamp, next) || total < cost[next as usize] {
                        stamp[next as usize] = run;
                        cost[next as usize] = total;
                        parent[next as usize] = node;
                        open.push(Open(total + heuristic(next), next));
                    }
                };
                for (dir, &next) in links.iter().enumerate() {
                    if next == NO_LINK {
                        continue;
                    }
                    visit(next, 1.0, &mut open);
                    // Diagonal between `dir` and `dir + 1`, reachable from both sides.
                    let side = links[(dir + 1) % 4];
                    if side == NO_LINK {
                        continue;
                    }
                    let a = self.links[next as usize][(dir + 1) % 4];
                    let b = self.links[side as usize][dir];
                    if a != NO_LINK && a == b {
                        visit(a, std::f32::consts::SQRT_2, &mut open);
                    }
                }
            }
            None
        })
    }

    /// Removes the intermediate nodes visible in a straight line (greedy string pulling).
    fn smooth(&self, nodes: &[u32]) -> Vec<u32> {
        if nodes.len() <= 2 {
            return nodes.to_vec();
        }
        let mut out = vec![nodes[0]];
        let mut anchor = 0;
        while anchor < nodes.len() - 1 {
            // The farthest node visible from the anchor.
            let mut far = anchor + 1;
            for candidate in (anchor + 2..nodes.len()).rev() {
                if self.line_of_sight(nodes[anchor], nodes[candidate]) {
                    far = candidate;
                    break;
                }
            }
            out.push(nodes[far]);
            anchor = far;
        }
        out
    }

    /// Can one go in a straight line from `a` to `b` staying on the navmesh?
    /// The segment is walked cell by cell following the links.
    pub fn line_of_sight(&self, a: u32, b: u32) -> bool {
        if a == b {
            return true;
        }
        let Some(grid) = self.grid else { return false };
        let owners_a = self.node_column(a);
        let owners_b = self.node_column(b);
        let (x0, y0) = (owners_a.0 as f32 + 0.5, owners_a.1 as f32 + 0.5);
        let (x1, y1) = (owners_b.0 as f32 + 0.5, owners_b.1 as f32 + 0.5);
        // Is the segment widened by the agent's radius? No: erosion
        // has already removed it from the navmesh. It is enough to stay on the linked cells.
        let steps = ((x1 - x0).abs().max((y1 - y0).abs()) * 4.0).ceil() as usize;
        let mut node = a;
        let (mut cx, mut cy) = owners_a;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 + (x1 - x0) * t).floor() as i64;
            let y = (y0 + (y1 - y0) * t).floor() as i64;
            let (dx, dy) = (x - cx as i64, y - cy as i64);
            if dx == 0 && dy == 0 {
                continue;
            }
            let dir = |dx: i64, dz: i64| DIRS.iter().position(|&(ddx, ddz)| ddx as i64 == dx && ddz as i64 == dz);
            node = if dx != 0 && dy != 0 {
                // Corner: both passages are needed.
                let (Some(dxi), Some(dyi)) = (dir(dx, 0), dir(0, dy)) else { return false };
                let via_x = self.links[node as usize][dxi];
                let via_y = self.links[node as usize][dyi];
                if via_x == NO_LINK || via_y == NO_LINK {
                    return false;
                }
                let n1 = self.links[via_x as usize][dyi];
                let n2 = self.links[via_y as usize][dxi];
                if n1 == NO_LINK || n1 != n2 {
                    return false;
                }
                n1
            } else {
                let Some(d) = dir(dx, dy) else { return false };
                let next = self.links[node as usize][d];
                if next == NO_LINK {
                    return false;
                }
                next
            };
            cx = x as usize;
            cy = y as usize;
            let _ = grid;
        }
        node == b
    }
}

#[cfg(test)]
mod tests {
    use super::super::build::{NavGeometry, NavShape, build};
    use super::super::NavMeshSettings;
    use bevy::prelude::*;

    fn settings() -> NavMeshSettings {
        NavMeshSettings { cell_size: 0.25, agent_radius: 0.4, ..default() }
    }

    fn floor(size: f32) -> NavShape {
        NavShape::Box { center: Vec3::new(0.0, 0.0, -0.1), rotation: Quat::IDENTITY, half: Vec3::new(size, size, 0.1) }
    }

    fn init_pool() {
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    }

    #[test]
    fn walls_are_avoided_and_paths_are_straight() {
        init_pool();
        // 20×20 floor with a wall from x=-5 to x=5 at y=0 (0.5 thick).
        let geometry = NavGeometry {
            shapes: vec![
                floor(10.0),
                NavShape::Box { center: Vec3::new(0.0, 0.0, 1.0), rotation: Quat::IDENTITY, half: Vec3::new(5.0, 0.25, 1.0) },
            ],
        };
        let mesh = build(&geometry, &settings());
        assert!(mesh.walkable_nodes() > 5000, "{} nodes", mesh.walkable_nodes());
        // The wall is not walkable at its base (the wall is on top of it), its top is
        // but it is an island: the wall is 2 m tall, higher than a step.
        let path = mesh.find_path(Vec3::new(0.0, -3.0, 0.0), Vec3::new(0.0, 3.0, 0.0)).expect("path");
        assert!(path.len() >= 3, "must go around the wall: {path:?}");
        let detour = path.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>();
        assert!(detour > 6.0 && detour < 14.0, "length {detour}");
        // No point inside the wall (grown by the radius).
        for p in &path {
            assert!(!(p.x.abs() < 5.3 && p.y.abs() < 0.6), "point in the wall: {p}");
        }
        // In the open the path is a straight line (2 points).
        let straight = mesh.find_path(Vec3::new(-8.0, -3.0, 0.0), Vec3::new(8.0, -6.0, 0.0)).unwrap();
        assert_eq!(straight.len(), 2, "{straight:?}");
    }

    #[test]
    fn steps_slopes_and_islands() {
        init_pool();
        let ramp = Quat::from_rotation_x(15f32.to_radians());
        let steep = Quat::from_rotation_x(60f32.to_radians());
        let geometry = NavGeometry {
            shapes: vec![
                floor(10.0),
                // Low step (0.25 m): walkable.
                NavShape::Box { center: Vec3::new(-6.0, 0.0, 0.125), rotation: Quat::IDENTITY, half: Vec3::new(1.5, 1.5, 0.125) },
                // Platform 1 m high: without a ramp it is an island.
                NavShape::Box { center: Vec3::new(6.0, 6.0, 0.5), rotation: Quat::IDENTITY, half: Vec3::new(1.5, 1.5, 0.5) },
                // Ramp at 15°: walkable. One at 60°: not.
                NavShape::Box { center: Vec3::new(0.0, 6.0, 0.0), rotation: ramp, half: Vec3::new(1.0, 2.0, 0.1) },
                NavShape::Box { center: Vec3::new(3.0, -6.0, 0.0), rotation: steep, half: Vec3::new(1.0, 2.0, 0.1) },
                NavShape::Sphere { center: Vec3::new(-3.0, -6.0, 0.0), radius: 1.0 },
            ],
        };
        let mesh = build(&geometry, &settings());
        let on_step = mesh.find_path(Vec3::new(-9.0, 0.0, 0.0), Vec3::new(-6.0, 0.0, 0.25)).expect("climbs the step");
        assert!((on_step.last().unwrap().z - 0.25).abs() < 0.02, "{on_step:?}");
        assert!(mesh.find_path(Vec3::new(0.0, 0.0, 0.0), Vec3::new(6.0, 6.0, 1.0)).is_none(), "the platform is an island");
        let ramp_top = mesh.nearest_node(Vec3::new(0.0, 6.5, 0.4), 0.3).map(|n| mesh.node_position(n));
        assert!(ramp_top.is_some_and(|p| p.z > 0.05), "the ramp is walkable: {ramp_top:?}");
        let steep_node = mesh.nearest_node(Vec3::new(3.0, -6.0, 0.5), 0.1).map(|n| mesh.node_position(n));
        assert!(steep_node.is_none_or(|p| p.z < 0.05), "the steep ramp is not: {steep_node:?}");
    }
}
