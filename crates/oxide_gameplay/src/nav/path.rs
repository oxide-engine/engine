//! Ricerca del percorso sulla navmesh: A* sulle superfici (8 direzioni),
//! poi accorciamento in linea retta dove la navmesh lo permette (i percorsi
//! non seguono la griglia).
//!
//! Le funzioni leggono solo la [`NavMesh`], che è immutabile e condivisa
//! (`Arc`): si chiamano da più thread insieme.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use bevy::prelude::*;

use super::build::DIRS;
use super::{NO_LINK, NavMesh};

/// Memoria di lavoro dell'A*, una per thread e riusata fra le ricerche: un
/// costo e un genitore per nodo, validi solo se `stamp` è quello della
/// ricerca in corso (così non si azzera niente fra una ricerca e l'altra).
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
    /// Il nodo più vicino a `p`: prima nella sua colonna (la superficie sotto,
    /// o appena sopra entro un gradino), poi in anelli di celle sempre più
    /// larghi fino a `max_distance`.
    pub fn nearest_node(&self, p: Vec3, max_distance: f32) -> Option<u32> {
        let grid = self.grid?;
        let cx = ((p.x - grid.origin.x) / grid.cell).floor() as i64;
        let cz = ((p.z - grid.origin.y) / grid.cell).floor() as i64;
        let rings = (max_distance / grid.cell).ceil() as i64;
        let reach = self.settings.step_height + self.settings.agent_height * 0.5;
        let mut best: Option<(f32, u32)> = None;
        for ring in 0..=rings {
            for dz in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dz.abs() != ring {
                        continue;
                    }
                    let (x, z) = (cx + dx, cz + dz);
                    if x < 0 || z < 0 || x as usize >= grid.width || z as usize >= grid.depth {
                        continue;
                    }
                    for node in self.column_nodes(x as usize, z as usize) {
                        if self.is_removed(node) {
                            continue;
                        }
                        let h = self.heights[node as usize];
                        // Sotto i piedi (o poco sopra): preferita a ogni altra.
                        let vertical = if h <= p.y + reach { (p.y - h).max(0.0) } else { (h - p.y) * 4.0 };
                        let at = self.node_position(node);
                        let d = Vec2::new(at.x - p.x, at.z - p.z).length() + vertical;
                        if best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, node));
                        }
                    }
                }
            }
            // Trovato qualcosa entro questo anello: gli anelli dopo sono più lontani.
            if best.is_some_and(|(d, _)| d <= ring as f32 * grid.cell) {
                break;
            }
        }
        best.filter(|(d, _)| *d <= max_distance + self.settings.agent_height).map(|(_, n)| n)
    }

    /// Il percorso da `from` a `to`, già accorciato. Il primo punto è `from`
    /// portato sulla navmesh, l'ultimo `to` portato sulla navmesh.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        let snap = (self.settings.agent_radius * 4.0).max(2.0);
        let start = self.nearest_node(from, snap)?;
        let goal = self.nearest_node(to, snap)?;
        if self.regions.get(start as usize) != self.regions.get(goal as usize) {
            return None;
        }
        let nodes = self.astar(start, goal)?;
        let nodes = self.smooth(&nodes);
        let mut points: Vec<Vec3> = nodes.iter().map(|&n| self.node_position(n)).collect();
        // Estremi: le posizioni vere all'altezza della navmesh, se cadono
        // nella cella del loro nodo (altrimenti sono fuori dalla navmesh e si
        // tiene il centro del nodo).
        let half = self.grid.map_or(0.0, |g| g.cell * 0.5);
        let inside = |p: Vec3, node: u32| {
            let at = self.node_position(node);
            (p.x - at.x).abs() <= half && (p.z - at.z).abs() <= half
        };
        if inside(from, start) {
            points[0] = Vec3::new(from.x, self.heights[start as usize], from.z);
        }
        if inside(to, goal) {
            let last = points.len() - 1;
            points[last] = Vec3::new(to.x, self.heights[goal as usize], to.z);
        }
        if points.len() == 1 {
            points.push(points[0]);
        }
        Some(points)
    }

    /// A* con 8 direzioni; le diagonali solo se entrambi i lati sono liberi.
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
            let (a, b) = (d.x.max(d.z), d.x.min(d.z));
            a + (std::f32::consts::SQRT_2 - 1.0) * b + d.y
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
                // Voce vecchia: il nodo è già stato raggiunto con un costo minore.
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
                    let dy = (self.heights[next as usize] - self.heights[node as usize]).abs();
                    let total = base + step * cell + dy;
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
                    // Diagonale fra `dir` e `dir + 1`, raggiungibile da entrambi i lati.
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

    /// Toglie i nodi intermedi visibili in linea retta (string pulling greedy).
    fn smooth(&self, nodes: &[u32]) -> Vec<u32> {
        if nodes.len() <= 2 {
            return nodes.to_vec();
        }
        let mut out = vec![nodes[0]];
        let mut anchor = 0;
        while anchor < nodes.len() - 1 {
            // Il nodo più lontano visibile dall'ancora.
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

    /// Si può andare in linea retta da `a` a `b` restando sulla navmesh?
    /// Si cammina il segmento cella per cella seguendo i collegamenti.
    pub fn line_of_sight(&self, a: u32, b: u32) -> bool {
        if a == b {
            return true;
        }
        let Some(grid) = self.grid else { return false };
        let owners_a = self.node_column(a);
        let owners_b = self.node_column(b);
        let (x0, z0) = (owners_a.0 as f32 + 0.5, owners_a.1 as f32 + 0.5);
        let (x1, z1) = (owners_b.0 as f32 + 0.5, owners_b.1 as f32 + 0.5);
        // Il segmento viene allargato del raggio dell'agente? No: l'erosione
        // l'ha già tolto dalla navmesh. Basta restare sulle celle collegate.
        let steps = ((x1 - x0).abs().max((z1 - z0).abs()) * 4.0).ceil() as usize;
        let mut node = a;
        let (mut cx, mut cz) = owners_a;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 + (x1 - x0) * t).floor() as i64;
            let z = (z0 + (z1 - z0) * t).floor() as i64;
            let (dx, dz) = (x - cx as i64, z - cz as i64);
            if dx == 0 && dz == 0 {
                continue;
            }
            let dir = |dx: i64, dz: i64| DIRS.iter().position(|&(ddx, ddz)| ddx as i64 == dx && ddz as i64 == dz);
            node = if dx != 0 && dz != 0 {
                // Angolo: servono entrambi i passaggi.
                let (Some(dxi), Some(dzi)) = (dir(dx, 0), dir(0, dz)) else { return false };
                let via_x = self.links[node as usize][dxi];
                let via_z = self.links[node as usize][dzi];
                if via_x == NO_LINK || via_z == NO_LINK {
                    return false;
                }
                let n1 = self.links[via_x as usize][dzi];
                let n2 = self.links[via_z as usize][dxi];
                if n1 == NO_LINK || n1 != n2 {
                    return false;
                }
                n1
            } else {
                let Some(d) = dir(dx, dz) else { return false };
                let next = self.links[node as usize][d];
                if next == NO_LINK {
                    return false;
                }
                next
            };
            cx = x as usize;
            cz = z as usize;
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
        NavShape::Box { center: Vec3::new(0.0, -0.1, 0.0), rotation: Quat::IDENTITY, half: Vec3::new(size, 0.1, size) }
    }

    fn init_pool() {
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
    }

    #[test]
    fn walls_are_avoided_and_paths_are_straight() {
        init_pool();
        // Pavimento 20×20 con un muro da x=-5 a x=5 a z=0 (spesso 0,5).
        let geometry = NavGeometry {
            shapes: vec![
                floor(10.0),
                NavShape::Box { center: Vec3::new(0.0, 1.0, 0.0), rotation: Quat::IDENTITY, half: Vec3::new(5.0, 1.0, 0.25) },
            ],
        };
        let mesh = build(&geometry, &settings());
        assert!(mesh.walkable_nodes() > 5000, "{} nodi", mesh.walkable_nodes());
        // Il muro non è calpestabile alla base (c'è sopra il muro), la cima sì
        // ma è un'isola: il muro è alto 2 m, oltre il gradino.
        let path = mesh.find_path(Vec3::new(0.0, 0.0, -3.0), Vec3::new(0.0, 0.0, 3.0)).expect("percorso");
        assert!(path.len() >= 3, "deve aggirare il muro: {path:?}");
        let detour = path.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>();
        assert!(detour > 6.0 && detour < 14.0, "lunghezza {detour}");
        // Nessun punto dentro il muro (allargato del raggio).
        for p in &path {
            assert!(!(p.x.abs() < 5.3 && p.z.abs() < 0.6), "punto nel muro: {p}");
        }
        // In campo aperto il percorso è una linea retta (2 punti).
        let straight = mesh.find_path(Vec3::new(-8.0, 0.0, -3.0), Vec3::new(8.0, 0.0, -6.0)).unwrap();
        assert_eq!(straight.len(), 2, "{straight:?}");
    }

    #[test]
    fn steps_slopes_and_islands() {
        init_pool();
        let ramp = Quat::from_rotation_x(-15f32.to_radians());
        let steep = Quat::from_rotation_x(-60f32.to_radians());
        let geometry = NavGeometry {
            shapes: vec![
                floor(10.0),
                // Gradino basso (0,25 m): si sale.
                NavShape::Box { center: Vec3::new(-6.0, 0.125, 0.0), rotation: Quat::IDENTITY, half: Vec3::new(1.5, 0.125, 1.5) },
                // Piattaforma alta 1 m: senza rampa è un'isola.
                NavShape::Box { center: Vec3::new(6.0, 0.5, 6.0), rotation: Quat::IDENTITY, half: Vec3::new(1.5, 0.5, 1.5) },
                // Rampa a 15°: calpestabile. Una a 60°: no.
                NavShape::Box { center: Vec3::new(0.0, 0.0, 6.0), rotation: ramp, half: Vec3::new(1.0, 0.1, 2.0) },
                NavShape::Box { center: Vec3::new(3.0, 0.0, -6.0), rotation: steep, half: Vec3::new(1.0, 0.1, 2.0) },
                NavShape::Sphere { center: Vec3::new(-3.0, 0.0, -6.0), radius: 1.0 },
            ],
        };
        let mesh = build(&geometry, &settings());
        let on_step = mesh.find_path(Vec3::new(-9.0, 0.0, 0.0), Vec3::new(-6.0, 0.25, 0.0)).expect("sale il gradino");
        assert!((on_step.last().unwrap().y - 0.25).abs() < 0.02, "{on_step:?}");
        assert!(mesh.find_path(Vec3::new(0.0, 0.0, 0.0), Vec3::new(6.0, 1.0, 6.0)).is_none(), "la piattaforma è un'isola");
        let ramp_top = mesh.nearest_node(Vec3::new(0.0, 0.4, 6.5), 0.3).map(|n| mesh.node_position(n));
        assert!(ramp_top.is_some_and(|p| p.y > 0.05), "la rampa è calpestabile: {ramp_top:?}");
        let steep_node = mesh.nearest_node(Vec3::new(3.0, 0.5, -6.0), 0.1).map(|n| mesh.node_position(n));
        assert!(steep_node.is_none_or(|p| p.y < 0.05), "la rampa ripida no: {steep_node:?}");
    }
}
