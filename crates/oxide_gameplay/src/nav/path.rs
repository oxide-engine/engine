//! Pathfinding on the navmesh.
//!
//! First from square to square, by the passages between them ([`super::tile::Outline`]): it
//! says at once whether there is a way, and through where, also across kilometres of a world
//! that nobody has loaded. Then, near who walks, A* on the surfaces (8 directions) inside the
//! squares of that way, shortened to a straight line where the navmesh allows it (paths do
//! not follow the grid). What is farther stays a line through the passages, and is looked at
//! again when one gets there.
//!
//! The functions only read the [`NavMesh`], which is immutable and shared
//! (`Arc`): they are called from several threads at once.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;

use super::NavMesh;
use super::tile::{self, DIRS, Ground, NONE, Passage, SIDE};

/// A surface where one can stand, in the navmesh that said it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NavNode {
    /// Which of the squares of the mesh, which of its columns, and which surface of that.
    pub(super) square: u32,
    column: u16,
    layer: u8,
}

/// A way from a place to another.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Route {
    pub points: Vec<Vec3>,
    /// How many of the points, from the first, are where one really walks: those after them only
    /// say through where.
    pub sure: usize,
    /// The squares that the sure part goes through, and when they were made: as long as they
    /// are the same, so is the way.
    pub through: Vec<(IVec2, u64)>,
    /// It begins away from who asked for it, who was off the navmesh.
    pub off: bool,
}

/// Squares that a way is made in all its steps for, at most.
const IN_DETAIL: usize = 10;

/// How much more what is left of a way counts than what is behind. With 1 the way is the
/// shortest, and among many obstacles nearly every place is looked at to be sure of it: over
/// 300 m, 30 ms. So it takes a seventh of the time, and is 2 % longer (`bench_gameplay`).
const HURRY: f32 = 1.2;

/// Passages looked at before saying that there is no way.
const PATIENCE: usize = 200_000;

/// What the search looks at next: the smallest estimate first.
struct Open<T>(f32, T);

impl<T> PartialEq for Open<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl<T> Eq for Open<T> {}
impl<T> PartialOrd for Open<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Open<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0)
    }
}

/// Working memory of A*, one per thread and reused between searches: for each square it goes
/// through, one cost and one parent per surface, valid only if `stamp` is that of the
/// current search (so nothing is cleared between one search and the next).
#[derive(Default)]
struct Scratch {
    pages: Vec<Page>,
    /// The page of each square of this search.
    page_of: HashMap<u32, usize>,
    current: u32,
}

#[derive(Default)]
struct Page {
    cost: Vec<f32>,
    parent: Vec<NavNode>,
    stamp: Vec<u32>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

impl Scratch {
    fn start(&mut self) {
        self.page_of.clear();
        self.current = self.current.wrapping_add(1);
        if self.current == 0 {
            self.pages.iter_mut().for_each(|page| page.stamp.fill(0));
            self.current = 1;
        }
    }

    fn page(&mut self, square: u32, surfaces: usize) -> usize {
        let next = self.page_of.len();
        *self.page_of.entry(square).or_insert_with(|| {
            if self.pages.len() == next {
                self.pages.push(Page::default());
            }
            let page = &mut self.pages[next];
            if page.stamp.len() < surfaces {
                page.cost.resize(surfaces, 0.0);
                page.parent.resize(surfaces, NavNode::default());
                page.stamp.resize(surfaces, 0);
            }
            next
        })
    }
}

impl NavMesh {
    /// The square and the column of a place.
    fn column_at(&self, at: Vec2) -> (IVec2, usize) {
        let cell = (at / self.cell()).floor().clamp(Vec2::splat(-1e9), Vec2::splat(1e9)).as_ivec2();
        let side = IVec2::splat(SIDE as i32);
        let (square, inside) = (cell.div_euclid(side), cell.rem_euclid(side));
        (square, (inside.y * SIDE as i32 + inside.x) as usize)
    }

    fn ground(&self, node: NavNode) -> &Ground {
        self.squares[node.square as usize].ground.as_ref().expect("it has a node")
    }

    fn index(&self, node: NavNode) -> usize {
        self.ground(node).index(node.column as usize, node.layer)
    }

    fn height(&self, node: NavNode) -> f32 {
        self.ground(node).heights[self.index(node)]
    }

    /// The cell of a node, from the origin of the world.
    fn cell_of(&self, node: NavNode) -> IVec2 {
        let column = node.column as i32;
        self.squares[node.square as usize].at * SIDE as i32 + IVec2::new(column % SIDE as i32, column / SIDE as i32)
    }

    /// Centre of the node's cell, at the surface height.
    pub fn node_position(&self, node: NavNode) -> Vec3 {
        ((self.cell_of(node).as_vec2() + 0.5) * self.cell()).extend(self.height(node))
    }

    /// The surfaces of the column of a place, from the lowest.
    fn nodes_at(&self, square: IVec2, column: usize) -> impl Iterator<Item = (NavNode, f32)> + '_ {
        let slot = self.slots.get(&square).copied();
        let ground = slot.and_then(|slot| self.squares[slot as usize].ground.as_ref());
        let there = ground.into_iter().flat_map(move |ground| ground.heights[ground.column(column)].iter());
        there.enumerate().map(move |(layer, height)| (NavNode { square: slot.unwrap_or_default(), column: column as u16, layer: layer as u8 }, *height))
    }

    /// The surface one goes on to from `node` in a direction.
    fn next(&self, node: NavNode, direction: usize) -> Option<NavNode> {
        let square = &self.squares[node.square as usize];
        let ground = square.ground.as_ref()?;
        let index = ground.index(node.column as usize, node.layer);
        let layer = ground.links[index][direction];
        if layer == NONE {
            return None;
        }
        if let Some(column) = tile::beside(node.column as usize, direction) {
            return Some(NavNode { column: column as u16, layer, ..node });
        }
        let slot = *self.slots.get(&(square.at + DIRS[direction]))?;
        let column = tile::across(node.column as usize, direction);
        let there = self.squares[slot as usize].ground.as_ref()?;
        // One of the two may have been made before something changed on the border, and the
        // other after: until the first is made again they do not agree.
        let height = there.heights[there.column(column)].get(layer as usize)?;
        let near = (height - ground.heights[index]).abs() <= self.settings.step_height.max(self.cell() * 2.0);
        near.then_some(NavNode { square: slot, column: column as u16, layer })
    }

    /// The node closest to `p`: first in its column (the surface below,
    /// or just above within a step), then in rings of cells that get
    /// wider up to `max_distance`.
    pub fn nearest_node(&self, p: Vec3, max_distance: f32) -> Option<NavNode> {
        self.nearest_node_where(p, max_distance, |_| true)
    }

    /// As [`NavMesh::nearest_node`], among the nodes that `fits` accepts.
    pub fn nearest_node_where(&self, p: Vec3, max_distance: f32, fits: impl Fn(Vec3) -> bool) -> Option<NavNode> {
        let cell = self.cell();
        let middle = (p.xy() / cell).floor();
        let rings = (max_distance / cell).ceil() as i32;
        let reach = self.settings.step_height + self.settings.agent_height * 0.5;
        let mut best: Option<(f32, NavNode)> = None;
        for ring in 0..=rings {
            for dy in -ring..=ring {
                let sides = if dy.abs() == ring { 1 } else { (ring * 2).max(1) };
                for dx in (-ring..=ring).step_by(sides as usize) {
                    let at = (middle + Vec2::new(dx as f32, dy as f32) + 0.5) * cell;
                    let (square, column) = self.column_at(at);
                    for (node, h) in self.nodes_at(square, column) {
                        // Under the feet (or slightly above): preferred over any other.
                        let vertical = if h <= p.z + reach { (p.z - h).max(0.0) } else { (h - p.z) * 4.0 };
                        let d = at.distance(p.xy()) + vertical;
                        if best.is_none_or(|(bd, _)| d < bd) && fits(at.extend(h)) {
                            best = Some((d, node));
                        }
                    }
                }
            }
            // Found something within this ring: later rings are farther.
            if best.is_some_and(|(d, _)| d <= ring as f32 * cell) {
                break;
            }
        }
        best.filter(|(d, _)| *d <= max_distance + self.settings.agent_height).map(|(_, n)| n)
    }

    /// Is the surface under `p` on the navmesh?
    pub fn is_on_mesh(&self, p: Vec3) -> bool {
        self.nearest_node(p, 0.0).is_some()
    }

    /// Where one can walk above or below `p`: the surface nearest in height, at most
    /// `up_down` metres away.
    pub fn surface_at(&self, p: Vec3, up_down: f32) -> Option<Vec3> {
        let (square, column) = self.column_at(p.xy());
        let height = self.nodes_at(square, column).map(|(_, height)| height).min_by(|a, b| (a - p.z).abs().total_cmp(&(b - p.z).abs()))?;
        ((height - p.z).abs() <= up_down).then(|| p.with_z(height))
    }

    /// The path from `from` to `to`, already shortened. The first point is `from`
    /// brought onto the navmesh, the last `to` brought onto the navmesh.
    ///
    /// Of a way of many hundred metres only the beginning is made of steps one can take: the rest
    /// says through where it goes.
    pub fn find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        self.find_path_from(from, to, |_| true)
    }

    /// As [`NavMesh::find_path`], for who can be off the navmesh, pressed against a wall or
    /// the post of a door: the path begins from the nearest point that `reaches` accepts, and
    /// not from one on the other side of the wall. If it accepts none, from the nearest.
    pub fn find_path_from(&self, from: Vec3, to: Vec3, reaches: impl Fn(Vec3) -> bool) -> Option<Vec<Vec3>> {
        let start = self.start_of(from, reaches)?;
        self.find_route(from, start, to).map(|route| route.points)
    }

    /// Where the path of who is at `from` begins.
    pub(crate) fn start_of(&self, from: Vec3, reaches: impl Fn(Vec3) -> bool) -> Option<NavNode> {
        let snap = self.snap();
        // On the navmesh there is nothing in between.
        let here = |node: Vec3| (node.xy() - from.xy()).abs().max_element() <= self.cell() * 0.51;
        self.nearest_node_where(from, snap, |node| here(node) || reaches(node)).or_else(|| self.nearest_node(from, snap))
    }

    /// How far off the navmesh an end of a path can be.
    fn snap(&self) -> f32 {
        (self.settings.agent_radius * 4.0).max(2.0)
    }

    pub(crate) fn find_route(&self, from: Vec3, start: NavNode, to: Vec3) -> Option<Route> {
        let snap = self.snap();
        // The real place at the navmesh height, if it falls in the cell of its node: otherwise it
        // is off the navmesh, and the middle of that cell is as near as one gets.
        let brought = |p: Vec3, node: NavNode| {
            let at = self.node_position(node);
            let inside = (p.xy() - at.xy()).abs().max_element() <= self.cell() * 0.5;
            if inside { p.with_z(at.z) } else { at }
        };
        let goal = self.nearest_node(to, snap);
        // Where the ground was let go, or never made, it is enough to know which part of the
        // square it is.
        let (goal_part, goal_at) = match goal {
            Some(node) => ((node.square, self.region(node)), brought(to, node)),
            None => (self.nearest_part(to)?, to),
        };
        let start_part = (start.square, self.region(start));
        let steps = if start_part == goal_part { Vec::new() } else { self.find_passages(start_part, self.node_position(start), goal_part, goal_at)? };

        // How far it can be followed step by step: to the last square whose ground is there.
        let has_ground = |square: u32| self.squares[square as usize].ground.is_some();
        let steady = steps.iter().take(IN_DETAIL).take_while(|(square, _)| has_ground(*square)).count();
        let (target, rest) = match goal {
            Some(goal) if steady == steps.len() => (goal, &steps[steps.len()..]),
            _ => {
                let last = steady.checked_sub(1)?;
                (self.node_of_passage(steps[last].0, steps[last].1)?, &steps[last + 1..])
            }
        };
        let within: HashSet<u32> = steps[..steps.len() - rest.len()]
            .iter()
            .map(|(square, _)| *square)
            .chain([start.square, target.square])
            .flat_map(|square| {
                let at = self.squares[square as usize].at;
                (-1..=1).flat_map(move |y| (-1..=1).map(move |x| at + IVec2::new(x, y)))
            })
            .filter_map(|at| self.slots.get(&at).copied())
            .collect();

        let nodes = self.astar(start, target, &within)?;
        let mut through: Vec<(IVec2, u64)> = Vec::new();
        for node in &nodes {
            let square = &self.squares[node.square as usize];
            if through.last().is_none_or(|(at, _)| *at != square.at) {
                through.push((square.at, square.made));
            }
        }
        let mut points: Vec<Vec3> = self.smooth(&nodes).into_iter().map(|node| self.node_position(node)).collect();
        let there = points.len() - 1;
        if Some(target) == goal {
            points[there] = goal_at;
        }
        points[0] = brought(from, start);
        if points.len() == 1 {
            points.push(points[0]);
        }
        let sure = points.len();
        if Some(target) != goal {
            points.extend(rest.iter().map(|(square, passage)| self.passage_place(*square, passage)));
            points.push(goal_at);
        }
        // Who is off the navmesh goes back to it first: straight to the second point there can be
        // the corner that keeps them off.
        let off = points[0].xy().distance(from.xy()) > self.cell() * 0.75;
        Some(Route { points, sure, through, off })
    }

    pub(super) fn region(&self, node: NavNode) -> u16 {
        self.ground(node).regions[self.index(node)]
    }

    /// The part of a square that a place without ground is most likely in: the one with the
    /// nearest passage.
    fn nearest_part(&self, at: Vec3) -> Option<(u32, u16)> {
        let square = *self.slots.get(&self.square_of(at.xy()))?;
        if self.squares[square as usize].ground.is_some() {
            return None;
        }
        let passages = self.squares[square as usize].outline.passages.iter();
        let nearest = passages.map(|passage| (self.passage_place(square, passage).distance_squared(at), passage.region));
        nearest.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, region)| (square, region))
    }

    /// The middle of a passage, on this side.
    fn passage_place(&self, square: u32, passage: &Passage) -> Vec3 {
        let (x, y) = passage.middle();
        let cell = self.squares[square as usize].at * SIDE as i32 + IVec2::new(x as i32, y as i32);
        ((cell.as_vec2() + 0.5) * self.cell()).extend(passage.here)
    }

    fn node_of_passage(&self, square: u32, passage: &Passage) -> Option<NavNode> {
        let (x, y) = passage.middle();
        let away = |height: f32| (height - passage.here).abs();
        let nodes = self.nodes_at(self.squares[square as usize].at, y * SIDE + x);
        nodes.min_by(|a, b| away(a.1).total_cmp(&away(b.1))).map(|(node, _)| node)
    }

    /// The same passage in the square on its other side.
    fn beyond(&self, square: u32, passage: &Passage) -> Option<(u32, &Passage)> {
        let there = *self.slots.get(&(self.squares[square as usize].at + DIRS[passage.side as usize]))?;
        let other = self.squares[there as usize].outline.passages.iter().find(|other| passage.meets(other))?;
        Some((there, other))
    }

    /// Whether the part of the square `goal` is in is a small place, closed on all sides, that
    /// `start` is not in: a room, the top of a wall. Most of the places one cannot reach are,
    /// and the search from the other side would look everywhere before giving up.
    fn is_shut(&self, goal: (u32, u16), start: (u32, u16)) -> bool {
        const LARGE: usize = 64;
        let mut seen = vec![goal];
        let mut next = 0;
        while let Some(&(square, region)) = seen.get(next) {
            next += 1;
            for passage in self.squares[square as usize].outline.passages.iter().filter(|passage| passage.region == region) {
                let Some((there, other)) = self.beyond(square, passage) else { continue };
                let part = (there, other.region);
                if part == start || seen.len() >= LARGE {
                    return false;
                }
                if !seen.contains(&part) {
                    seen.push(part);
                }
            }
        }
        true
    }

    /// The passages from a part of a square to another: the square one leaves by each of them.
    fn find_passages(&self, start: (u32, u16), from: Vec3, goal: (u32, u16), to: Vec3) -> Option<Vec<(u32, &Passage)>> {
        if !self.is_joined(start, goal).unwrap_or_else(|| !self.is_shut(goal, start)) {
            return None;
        }
        /// A passage, by its square and its place among those of the square.
        type Key = (u32, u16);
        const ARRIVED: Key = (u32::MAX, 0);
        const LEFT: Key = (u32::MAX, 1);
        let mut known: HashMap<Key, (f32, Key)> = HashMap::default();
        let mut open: BinaryHeap<Open<(Key, f32)>> = BinaryHeap::new();
        // From a place in a part of a square, to all the passages that leave it.
        let go = |known: &mut HashMap<Key, (f32, Key)>, open: &mut BinaryHeap<Open<(Key, f32)>>, (square, region): (u32, u16), at: Vec3, cost: f32, parent: Key| {
            let mut reach = |key: Key, cost: f32, left: f32| {
                let better = known.get(&key).is_none_or(|(before, _)| cost < *before);
                if better {
                    known.insert(key, (cost, parent));
                    open.push(Open(cost + left, (key, cost)));
                }
            };
            if (square, region) == goal {
                reach(ARRIVED, cost + at.distance(to), 0.0);
            }
            for (index, passage) in self.squares[square as usize].outline.passages.iter().enumerate().filter(|(_, passage)| passage.region == region) {
                let place = self.passage_place(square, passage);
                reach((square, index as u16), cost + at.distance(place), place.distance(to));
            }
        };
        go(&mut known, &mut open, start, from, 0.0, LEFT);
        for _ in 0..PATIENCE {
            let Open(_, (key, cost)) = open.pop()?;
            if known[&key].0 < cost {
                continue;
            }
            if key == ARRIVED {
                let mut way = Vec::new();
                let mut at = known[&ARRIVED].1;
                while at != LEFT {
                    way.push((at.0, &self.squares[at.0 as usize].outline.passages[at.1 as usize]));
                    at = known[&at].1;
                }
                way.reverse();
                return Some(way);
            }
            let passage = &self.squares[key.0 as usize].outline.passages[key.1 as usize];
            if let Some((there, other)) = self.beyond(key.0, passage) {
                go(&mut known, &mut open, (there, other.region), self.passage_place(there, other), cost + self.cell(), key);
            }
        }
        None
    }

    /// A* with 8 directions inside some squares; diagonals only if both sides are free.
    fn astar(&self, start: NavNode, goal: NavNode, within: &HashSet<u32>) -> Option<Vec<NavNode>> {
        let cell = self.cell();
        let goal_at = self.node_position(goal);
        let heuristic = |node: NavNode| {
            let d = (self.node_position(node) - goal_at).abs();
            let (a, b) = (d.x.max(d.y), d.x.min(d.y));
            (a + (std::f32::consts::SQRT_2 - 1.0) * b + d.z) * HURRY
        };
        SCRATCH.with_borrow_mut(|scratch| {
            scratch.start();
            let run = scratch.current;
            let mut open: BinaryHeap<Open<(NavNode, f32)>> = BinaryHeap::new();
            let place = |scratch: &mut Scratch, node: NavNode| (scratch.page(node.square, self.ground(node).heights.len()), self.index(node));
            let (page, index) = place(scratch, start);
            let first = &mut scratch.pages[page];
            (first.cost[index], first.parent[index], first.stamp[index]) = (0.0, start, run);
            open.push(Open(heuristic(start), (start, 0.0)));
            while let Some(Open(_, (node, base))) = open.pop() {
                let (page, index) = place(scratch, node);
                // Stale entry: the node has already been reached with a lower cost.
                if base > scratch.pages[page].cost[index] {
                    continue;
                }
                if node == goal {
                    let mut path = vec![goal];
                    let mut at = goal;
                    while at != start {
                        let (page, index) = place(scratch, at);
                        at = scratch.pages[page].parent[index];
                        path.push(at);
                    }
                    path.reverse();
                    return Some(path);
                }
                let height = self.height(node);
                let mut visit = |next: NavNode, step: f32| {
                    if next.square != node.square && !within.contains(&next.square) {
                        return;
                    }
                    let (page, index) = place(scratch, next);
                    let total = base + step * cell + (self.height(next) - height).abs();
                    let page = &mut scratch.pages[page];
                    if page.stamp[index] != run || total < page.cost[index] {
                        (page.cost[index], page.parent[index], page.stamp[index]) = (total, node, run);
                        open.push(Open(total + heuristic(next), (next, total)));
                    }
                };
                let beside = [0, 1, 2, 3].map(|direction| self.next(node, direction));
                for (direction, next) in beside.into_iter().enumerate() {
                    let Some(next) = next else { continue };
                    visit(next, 1.0);
                    // Diagonal between `direction` and the one after, reachable from both sides.
                    let turn = (direction + 1) % 4;
                    let Some(side) = beside[turn] else { continue };
                    if let Some(corner) = self.next(next, turn)
                        && self.next(side, direction) == Some(corner)
                    {
                        visit(corner, std::f32::consts::SQRT_2);
                    }
                }
            }
            None
        })
    }

    /// Removes the intermediate nodes visible in a straight line (greedy string pulling).
    fn smooth(&self, nodes: &[NavNode]) -> Vec<NavNode> {
        let mut out = vec![nodes[0]];
        let (mut anchor, last) = (0, nodes.len() - 1);
        while anchor < last {
            // Farther and farther as long as one sees, then between the last that is seen and
            // the first that is not: from the end backwards a long way costs too much.
            let (mut seen, mut step) = (anchor + 1, 2);
            let mut hidden = last + 1;
            while seen < last {
                let next = (anchor + step).min(last);
                if !self.line_of_sight(nodes[anchor], nodes[next]) {
                    hidden = next;
                    break;
                }
                (seen, step) = (next, step * 2);
            }
            while hidden <= last && hidden - seen > 1 {
                let middle = (seen + hidden) / 2;
                if self.line_of_sight(nodes[anchor], nodes[middle]) { seen = middle } else { hidden = middle }
            }
            out.push(nodes[seen]);
            anchor = seen;
        }
        out
    }

    /// Can one go in a straight line from `a` to `b` staying on the navmesh?
    /// The segment is walked cell by cell following the links.
    pub fn line_of_sight(&self, a: NavNode, b: NavNode) -> bool {
        let (from, to) = (self.cell_of(a), self.cell_of(b));
        let way = to - from;
        // Is the segment widened by the agent's radius? No: erosion
        // has already removed it from the navmesh. It is enough to stay on the linked cells.
        let steps = way.abs().max_element() * 4;
        let (mut node, mut at) = (a, IVec2::ZERO);
        for i in 1..=steps {
            let next = (way.as_vec2() * (i as f32 / steps as f32) + 0.5).floor().as_ivec2();
            let d = next - at;
            if d == IVec2::ZERO {
                continue;
            }
            let go = |node: NavNode, way: IVec2| DIRS.iter().position(|direction| *direction == way).and_then(|direction| self.next(node, direction));
            let there = if d.x != 0 && d.y != 0 {
                // Corner: both passages are needed.
                let (along_x, along_y) = (IVec2::new(d.x, 0), IVec2::new(0, d.y));
                let corner = go(node, along_x).and_then(|side| go(side, along_y));
                corner.filter(|corner| go(node, along_y).and_then(|side| go(side, along_x)) == Some(*corner))
            } else {
                go(node, d)
            };
            let Some(there) = there else { return false };
            (node, at) = (there, next);
        }
        node == b
    }
}

#[cfg(test)]
mod tests {
    use super::super::build::{NavGeometry, NavShape, build};
    use super::super::{NavMesh, NavMeshSettings};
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

    fn length(path: &[Vec3]) -> f32 {
        path.windows(2).map(|w| w[0].distance(w[1])).sum()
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
        let detour = length(&path);
        assert!(detour > 6.0 && detour < 14.0, "length {detour}");
        // No point inside the wall (grown by the radius).
        for p in &path {
            assert!(!(p.x.abs() < 5.3 && p.y.abs() < 0.6), "point in the wall: {p}");
        }
        // In the open the path is a straight line (2 points).
        let straight = mesh.find_path(Vec3::new(-8.0, -3.0, 0.0), Vec3::new(8.0, -6.0, 0.0)).unwrap();
        assert_eq!(straight.len(), 2, "{straight:?}");
    }

    /// A box as a level can have it: a shape, or the triangles of a model.
    fn as_triangles(center: Vec3, rotation: Quat, half: Vec3) -> NavShape {
        let corner = |i: usize| center + rotation * Vec3::select(BVec3::new(i & 1 == 0, i & 2 == 0, i & 4 == 0), -half, half);
        let faces = [[0, 2, 1, 3], [4, 5, 6, 7], [0, 1, 4, 5], [2, 6, 3, 7], [0, 4, 2, 6], [1, 3, 5, 7]];
        NavShape::Triangles(faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*c, *b, *d]]).map(|corners| corners.map(corner)).collect())
    }

    /// Every way to say the same wall.
    fn walls(center: Vec3, turn: f32, half: Vec3) -> [NavShape; 2] {
        let rotation = Quat::from_rotation_z(turn);
        [NavShape::Box { center, rotation, half }, as_triangles(center, rotation, half)]
    }

    /// Wherever it stands: also between the middles of two cells, where no column meets it.
    #[test]
    fn a_wall_thinner_than_a_cell_is_a_wall() {
        init_pool();
        let mut open = Vec::new();
        for turn in [0.0f32, 0.3, std::f32::consts::FRAC_PI_4, std::f32::consts::FRAC_PI_2] {
            let across = Vec3::new(-turn.sin(), turn.cos(), 0.0);
            for thickness in [0.12f32, 0.02] {
                for step in 0..6 {
                    let at = across * (step as f32 * 0.05);
                    for (kind, wall) in walls(at.with_z(1.0), turn, Vec3::new(20.0, thickness / 2.0, 1.0)).into_iter().enumerate() {
                        let mesh = build(&NavGeometry { shapes: vec![floor(8.0), wall] }, &settings());
                        if let Some(path) = mesh.find_path(at - across * 3.0, at + across * 3.0) {
                            open.push((turn, thickness, step, kind, path.len()));
                        }
                        // It takes away what is near it and no more: 0.4 m on each side.
                        let near = |away: f32| [1.0, -1.0].map(|side| mesh.surface_at(at + across * (away + thickness / 2.0) * side, 0.1).is_some());
                        assert_eq!(near(0.95), [true; 2], "{turn} {thickness} {step} {kind}");
                    }
                }
            }
        }
        assert!(open.is_empty(), "{} walls of 96 are not there: {open:?}", open.len());
    }

    /// A door of 90 cm in a thin wall is a way for who is 80 cm wide, and it goes through the
    /// middle of it, not along the post.
    #[test]
    fn a_door_in_a_thin_wall_is_a_way() {
        init_pool();
        for step in 0..6 {
            for slide in 0..5 {
                let (y, x) = (step as f32 * 0.05, slide as f32 * 0.05);
                let mut shapes = vec![floor(8.0)];
                for side in [-1.0, 1.0] {
                    let half = Vec3::new(5.0, 0.06, 1.0);
                    shapes.push(NavShape::Box { center: Vec3::new(x + side * (half.x + 0.5), y, 1.0), rotation: Quat::IDENTITY, half });
                }
                let mesh = build(&NavGeometry { shapes }, &NavMeshSettings { agent_radius: 0.35, ..settings() });
                let path = mesh.find_path(Vec3::new(3.0, -3.0, 0.0), Vec3::new(3.0, 3.0, 0.0)).unwrap_or_else(|| panic!("no way with the wall at {y} and the door at {x}"));
                for pair in path.windows(2) {
                    for part in 0..=50 {
                        let at = pair[0].lerp(pair[1], part as f32 / 50.0);
                        if (at.y - y).abs() < 0.1 {
                            assert!((at.x - x).abs() < 0.3, "beside the post: {at} with the door at {x}");
                        }
                    }
                }
            }
        }
    }

    /// What one steps over is no wall, what hangs above the head neither; a post is there.
    #[test]
    fn thin_things_that_are_no_walls() {
        init_pool();
        for step in 0..6 {
            let y = step as f32 * 0.05;
            let way = |low: f32, high: f32| {
                let middle = Vec3::new(0.0, y, (low + high) / 2.0);
                walls(middle, 0.0, Vec3::new(20.0, 0.06, (high - low) / 2.0)).map(|thing| {
                    let mesh = build(&NavGeometry { shapes: vec![floor(8.0), thing] }, &settings());
                    mesh.find_path(Vec3::new(0.0, -3.0, 0.0), Vec3::new(0.0, 3.0, 0.0)).is_some()
                })
            };
            assert_eq!((way(0.0, 0.15), way(2.2, 3.0), way(0.8, 1.0)), ([true; 2], [true; 2], [false; 2]), "a sill, a lintel, a rail at {y}");
            let post = |shape: NavShape| {
                let mesh = build(&NavGeometry { shapes: vec![floor(8.0), shape] }, &settings());
                !mesh.is_on_mesh(Vec3::new(0.03, y, 0.0))
            };
            let at = Vec3::new(0.03, y, 1.0);
            assert!(post(NavShape::Cylinder { center: at, rotation: Quat::IDENTITY, half_height: 1.0, radius: 0.05 }), "a pole at {y}");
            assert!(walls(at, 0.0, Vec3::new(0.05, 0.05, 1.0)).into_iter().all(post), "a post at {y}");
        }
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

    /// A town of blocks, across many squares: the way found by the passages first is as long as
    /// the shortest one, or nearly, and there is one whenever there is a place to stand.
    #[test]
    fn a_way_across_many_squares_is_a_good_one() {
        init_pool();
        let mut shapes = vec![floor(120.0)];
        for x in -5..=5 {
            for y in -5..=5 {
                let center = Vec3::new(x as f32 * 20.0 + (y % 2) as f32 * 5.0, y as f32 * 20.0, 3.0);
                shapes.push(NavShape::Box { center, rotation: Quat::from_rotation_z(0.2 * x as f32), half: Vec3::new(6.0, 7.0, 3.0) });
            }
        }
        let geometry = NavGeometry { shapes };
        let mesh = build(&geometry, &settings());
        assert_eq!(mesh.region_count(), 1 + 121, "the streets, and every roof");
        let mut seed = 5u32;
        let mut place = || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            let along = |bits: u32| (bits % 2300) as f32 / 10.0 - 115.0;
            Vec3::new(along(seed >> 4), along(seed >> 17), 0.0)
        };
        let mut ways = 0;
        for _ in 0..150 {
            let (from, to) = (place(), place());
            let on_street = |mesh: &NavMesh, at: Vec3| mesh.surface_at(at, 0.5).is_some();
            if !on_street(&mesh, from) || !on_street(&mesh, to) {
                continue;
            }
            ways += 1;
            let start = mesh.start_of(from, |_| true).expect("it is on the ground");
            let route = mesh.find_route(from, start, to).unwrap_or_else(|| panic!("from {from} to {to}"));
            let straight = from.distance(to);
            assert!(length(&route.points) < straight * 1.45 + 8.0, "{} for {straight}: {:?}", length(&route.points), route.points);
            assert!(route.points[0].distance(from) < 0.01 && route.points.last().unwrap().distance(to) < 0.01);
            assert!(route.sure == route.points.len() || straight > 150.0, "near enough to be sure of it all");
            // Each step of the sure part stays on the mesh.
            for pair in route.points[..route.sure].windows(2) {
                let steps = (pair[0].distance(pair[1]) / 0.5).ceil() as usize;
                assert!((0..=steps).all(|step| mesh.nearest_node(pair[0].lerp(pair[1], step as f32 / steps.max(1) as f32), 0.3).is_some()), "{pair:?}");
            }
        }
        assert!(ways > 30, "{ways} pairs of places in the streets");
        // Onto a roof there is no way, and it does not take long to know.
        assert!(mesh.find_path(Vec3::new(10.0, 10.0, 0.0), Vec3::new(0.0, 0.0, 6.0)).is_none());
    }
}
