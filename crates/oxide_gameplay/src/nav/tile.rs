//! A square of the navmesh: where one can stand in it, and by which sides one leaves it.
//!
//! It is the first half of Recast, simplified, done for a square of the world at a time:
//!
//! 1. **Spans**: for each column of the grid (side `cell_size`) the vertical intervals that the
//!    colliders take, and how much the top of each looks up ([`super::shape`]).
//! 2. **Walkable surfaces**: the top of a span is walkable if the
//!    slope is within `max_slope_degrees` and above it there is room for the agent
//!    (`agent_height`). A column can have several surfaces (bridges, floors).
//! 3. **Links**: two surfaces in neighbouring columns are linked if the
//!    height difference does not exceed `step_height` and nothing stands between them: a wall
//!    thinner than a cell can be on no column.
//! 4. **Erosion**: surfaces closer than `agent_radius` to an
//!    edge (wall, cliff) are removed, so the agent's centre can be anywhere
//!    something is left.
//!
//! A square looks at a few columns more than its own, all around: the one beside it sees the
//! same walls, takes away the same surfaces, and what is on the two sides of their border
//! joins without a seam, whichever of the two was made first.
//!
//! What is left of a square is of two kinds. The [`Ground`] is every place where one can
//! stand, a quarter of a megabyte. The [`Outline`] says only which parts of the square are
//! joined ([`Outline::regions`]) and where each of them goes on in the next square
//! ([`Passage`]): a few hundred bytes, kept for all the world, also where nobody is and
//! nothing is loaded.

use std::collections::BinaryHeap;
use std::sync::{Arc, OnceLock};

use bevy::prelude::*;

use super::shape::{Columns, Crossing, NavShape, Span, Taken};
use super::{NavMeshSettings, NavPolygon};

/// Columns on the side of a square: 32 metres with cells of a quarter of a metre.
pub(super) const SIDE: usize = 128;

/// No surface to go to, no region.
pub(super) const NONE: u8 = u8::MAX;

/// The 4 directions of the links: +x, +y, -x, -y.
pub(super) const DIRS: [IVec2; 4] = [IVec2::X, IVec2::Y, IVec2::NEG_X, IVec2::NEG_Y];

/// A passage is this long at most, in columns: where the ground is open, the way through a
/// square is chosen among several.
const PASSAGE: usize = 32;

/// The side of a cell.
pub(super) fn cell(settings: &NavMeshSettings) -> f32 {
    settings.cell_size.max(0.02)
}

/// The side of a square, in metres.
pub(super) fn length(settings: &NavMeshSettings) -> f32 {
    cell(settings) * SIDE as f32
}

/// How many columns around its own a square looks at.
fn border(settings: &NavMeshSettings) -> usize {
    ((settings.agent_radius.max(0.0) / cell(settings)).ceil() as usize).min(SIDE / 2) + 2
}

/// How far around a square something changes what is in it, in metres.
pub(super) fn margin(settings: &NavMeshSettings) -> f32 {
    border(settings) as f32 * cell(settings)
}

/// The memory of a square of open ground.
pub(super) fn usual_bytes() -> usize {
    (SIDE * SIDE + 1) * 4 + SIDE * SIDE * 10
}

/// Where one can stand in a square.
pub(super) struct Ground {
    /// Where the surfaces of each column begin, and in the end how many they are.
    first: Box<[u32]>,
    pub heights: Box<[f32]>,
    /// The surface of the next column that each one goes on to, in the 4 directions, or
    /// [`NONE`]. On the border the next column is of the next square.
    pub links: Box<[[u8; 4]]>,
    /// Which part of the square each surface is in.
    pub regions: Box<[u16]>,
    /// For who draws it, made the first time somebody asks.
    polygons: OnceLock<Vec<NavPolygon>>,
}

impl Ground {
    /// The surfaces of a column: from the lowest.
    pub fn column(&self, column: usize) -> std::ops::Range<usize> {
        self.first[column] as usize..self.first[column + 1] as usize
    }

    /// The place in the lists of a surface of a column.
    pub fn index(&self, column: usize, layer: u8) -> usize {
        self.first[column] as usize + layer as usize
    }

}

/// Where one leaves a square on foot: a stretch of its border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Passage {
    /// The part of the square one leaves from.
    pub region: u16,
    /// Towards which of [`DIRS`].
    pub side: u8,
    /// The first and the last column along the side.
    pub from: u8,
    pub to: u8,
    /// How high the ground is in the middle of the stretch, here and one step beyond.
    pub here: f32,
    pub there: f32,
}

impl Passage {
    /// The column in the middle, as (x, y) in the square.
    pub fn middle(&self) -> (usize, usize) {
        let along = (self.from as usize + self.to as usize) / 2;
        match self.side {
            0 => (SIDE - 1, along),
            1 => (along, SIDE - 1),
            2 => (0, along),
            _ => (along, 0),
        }
    }

    /// Whether `other`, of the square on that side, is the same stretch seen from there.
    pub fn meets(&self, other: &Self) -> bool {
        (other.side + 2) % 4 == self.side && (other.from, other.to) == (self.from, self.to) && (other.here - self.there).abs() < 0.05
    }
}

/// What is known of a square also where nobody is.
#[derive(Debug, PartialEq)]
pub(super) struct Outline {
    /// How many parts the square has, that are not joined inside it.
    pub regions: u16,
    pub passages: Box<[Passage]>,
    /// How many surfaces there are.
    pub surfaces: u32,
}

/// The square of the world at `at` (in squares, from the origin), from the shapes that reach it.
pub(super) fn build(at: IVec2, shapes: &[Arc<NavShape>], settings: &NavMeshSettings) -> (Outline, Ground) {
    let border = border(settings);
    let side = SIDE + 2 * border;
    let columns = Columns { first: at * SIDE as i32 - border as i32, side, cell: cell(settings), step: settings.step_height };

    let mut taken = Taken { spans: Vec::with_capacity(side * side * 2), ..default() };
    for shape in shapes {
        shape.take(&columns, &mut taken);
    }
    let Taken { mut spans, mut crossings, .. } = taken;
    if !settings.auto_bounds {
        let inside = |column: u32| {
            let at = columns.middle(column as usize % side, column as usize / side);
            at.cmpge(settings.bounds_min.xy()).all() && at.cmple(settings.bounds_max.xy()).all()
        };
        spans.retain(|span| inside(span.column));
    }
    let wide = Wide::new(&mut spans, &mut crossings, &columns, settings);
    let kept = wide.keep(settings);
    wide.cut(&kept, border)
}

/// The surfaces of a square and of the columns around it, before what is too near a wall goes.
struct Wide {
    side: usize,
    cell: f32,
    first: Vec<u32>,
    heights: Vec<f32>,
    links: Vec<[u8; 4]>,
    /// Surfaces beside something that stands between two columns, and how far from it they are,
    /// in cells from half a cell away: as the distances of [`Wide::keep`] are.
    beside_thin: Vec<(usize, f32)>,
}

/// The surfaces that are left: the layer that each has among those of its column, or [`NONE`].
type Kept = Vec<u8>;

impl Wide {
    fn new(spans: &mut [Span], crossings: &mut [Crossing], columns: &Columns, settings: &NavMeshSettings) -> Self {
        let side = columns.side;
        spans.sort_unstable_by(|a, b| a.column.cmp(&b.column).then(a.bottom.total_cmp(&b.bottom)));
        let flat = settings.max_slope_degrees.to_radians().cos();
        let mut wide = Self { side, cell: columns.cell, first: Vec::with_capacity(side * side + 1), heights: Vec::with_capacity(side * side), links: Vec::new(), beside_thin: Vec::new() };
        for of_one in spans.chunk_by(|a, b| a.column == b.column) {
            let start = wide.heights.len();
            wide.first.resize(of_one[0].column as usize + 1, start as u32);
            // Those that touch are one, and its top is that of the highest.
            let mut under = of_one[0];
            for span in &of_one[1..] {
                if span.bottom > under.top + 1e-4 {
                    wide.stand_on(under, span.bottom, flat, settings.agent_height, start);
                    under = *span;
                } else if span.top > under.top {
                    (under.top, under.up) = (span.top, span.up);
                }
            }
            wide.stand_on(under, f32::MAX, flat, settings.agent_height, start);
        }
        wide.first.resize(side * side + 1, wide.heights.len() as u32);

        // On an allowed slope two neighbouring cells differ in height by more than a step
        // when the cell is large: the limit follows the slope.
        let slope = columns.cell * settings.max_slope_degrees.clamp(0.0, 80.0).to_radians().tan();
        let step = settings.step_height.max(slope * 1.01);
        wide.links = vec![[NONE; 4]; wide.heights.len()];
        for y in 0..side {
            for x in 0..side {
                let column = y * side + x;
                for node in wide.column(column) {
                    for direction in 0..4 {
                        let Some(next) = wide.beside(column, direction) else { continue };
                        let next = wide.column(next);
                        // The neighbouring surface with the smallest height difference, if within the step.
                        let mut nearest = step;
                        for (layer, other) in next.enumerate() {
                            let away = (wide.heights[other] - wide.heights[node]).abs();
                            if away <= nearest {
                                nearest = away;
                                wide.links[node][direction] = layer as u8;
                            }
                        }
                    }
                }
            }
        }
        wide.stop_at(crossings, step, settings.agent_height);
        wide
    }

    /// Takes away the links that something stands across, between the height of a step and that
    /// of a head.
    fn stop_at(&mut self, crossings: &mut [Crossing], step: f32, tall: f32) {
        crossings.sort_unstable_by_key(|crossing| crossing.link);
        // The surface, the direction, and how far the obstacle is, in cells.
        let mut stopped: Vec<(usize, usize, f32)> = Vec::new();
        for of_one in crossings.chunk_by(|a, b| a.link == b.link) {
            let (column, direction) = ((of_one[0].link / 2) as usize, (of_one[0].link % 2) as usize);
            let Some(next) = self.beside(column, direction) else { continue };
            for node in self.column(column) {
                let layer = self.links[node][direction];
                if layer == NONE {
                    continue;
                }
                let other = self.first[next] as usize + layer as usize;
                let floor = self.heights[node].max(self.heights[other]);
                let in_the_way = of_one.iter().filter(|crossing| crossing.top > floor + step + 1e-3 && crossing.bottom < floor + tall - 1e-3);
                let near = in_the_way.fold(None, |near: Option<(f32, f32)>, crossing| {
                    let (from, to) = near.unwrap_or((1.0, 0.0));
                    Some((from.min(crossing.from), to.max(crossing.to)))
                });
                if let Some((from, to)) = near {
                    stopped.push((node, direction, from));
                    stopped.push((other, direction + 2, 1.0 - to));
                }
            }
        }
        for &(node, direction, _) in &stopped {
            self.links[node][direction] = NONE;
        }
        // Whichever of the two links was the nearest from the other side.
        for index in 0..stopped.len() {
            let (node, direction, away) = stopped[index];
            self.beside_thin.push((node, away - 0.5));
            // Where it ends, the post of a door: that is as near as half a cell aside.
            let column = self.first.partition_point(|first| *first as usize <= node) - 1;
            for aside in [(direction + 1) % 4, (direction + 3) % 4] {
                let layer = self.links[node][aside];
                let Some(there) = self.beside(column, aside).filter(|_| layer != NONE) else { continue };
                let there = self.first[there] as usize + layer as usize;
                if self.links[there][direction] != NONE {
                    self.beside_thin.push((there, away.hypot(0.5) - 0.5));
                }
            }
        }
    }

    fn stand_on(&mut self, span: Span, ceiling: f32, flat: f32, tall: f32, start: usize) {
        if span.up >= flat && ceiling - span.top >= tall && self.heights.len() - start < NONE as usize {
            self.heights.push(span.top);
        }
    }

    fn column(&self, column: usize) -> std::ops::Range<usize> {
        self.first[column] as usize..self.first[column + 1] as usize
    }

    /// The column after `column` in a direction. `None`: nothing is known beyond.
    fn beside(&self, column: usize, direction: usize) -> Option<usize> {
        let (x, y) = (column % self.side, column / self.side);
        match direction {
            0 => (x + 1 < self.side).then(|| column + 1),
            1 => (y + 1 < self.side).then(|| column + self.side),
            2 => (x > 0).then(|| column - 1),
            _ => (y > 0).then(|| column - self.side),
        }
    }

    /// Which surfaces are farther than the radius of the agent from an edge, with a chamfer
    /// distance (1 and √2 cells) computed from all the edges together.
    fn keep(&self, settings: &NavMeshSettings) -> Kept {
        let mut far: Vec<f32> = vec![f32::MAX; self.heights.len()];
        let radius = settings.agent_radius / self.cell;
        if radius > 0.0 {
            self.measure_edges(&mut far, radius + 1.0);
        }
        let mut kept: Kept = vec![NONE; self.heights.len()];
        for column in 0..self.side * self.side {
            let mut layer = 0;
            for node in self.column(column) {
                // The real edge is half a cell past the edge node's centre.
                if far[node] + 0.5 >= radius {
                    kept[node] = layer;
                    layer += 1;
                }
            }
        }
        kept
    }

    fn measure_edges(&self, far: &mut [f32], limit: f32) {
        #[derive(PartialEq)]
        struct Item(f32, u32, u32);
        impl Eq for Item {}
        impl PartialOrd for Item {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for Item {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                // The nearest first.
                other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
            }
        }
        let mut heap = BinaryHeap::new();
        // From beside something thin it is measured from there, and not from half a cell away.
        let thin: std::collections::HashMap<usize, f32> = self.beside_thin.iter().fold(default(), |mut all: std::collections::HashMap<usize, f32>, (node, away)| {
            all.entry(*node).and_modify(|before| *before = before.min(*away)).or_insert(*away);
            all
        });
        for column in 0..self.side * self.side {
            for node in self.column(column) {
                // Edge: a link is missing (wall, cliff). Where nothing is known there is none.
                let is_thin = thin.get(&node).copied();
                let is_edge = is_thin.is_none() && (0..4).any(|direction| self.links[node][direction] == NONE && self.beside(column, direction).is_some());
                if let Some(away) = is_thin.or(is_edge.then_some(0.0)) {
                    far[node] = away;
                    heap.push(Item(away, node as u32, column as u32));
                }
            }
        }
        let next = |node: usize, column: usize, direction: usize| {
            let layer = self.links[node][direction];
            (layer != NONE).then(|| {
                let column = self.beside(column, direction).expect("it is linked");
                (self.first[column] as usize + layer as usize, column)
            })
        };
        while let Some(Item(distance, node, column)) = heap.pop() {
            let (node, column) = (node as usize, column as usize);
            if distance > far[node] || distance > limit {
                continue;
            }
            for direction in 0..4 {
                let Some((beside, there)) = next(node, column, direction) else { continue };
                let mut reach = |node: usize, column: usize, distance: f32| {
                    if distance < far[node] {
                        far[node] = distance;
                        heap.push(Item(distance, node as u32, column as u32));
                    }
                };
                reach(beside, there, distance + 1.0);
                // Diagonal: going through two consecutive sides.
                if let Some((corner, there)) = next(beside, there, (direction + 1) % 4) {
                    reach(corner, there, distance + std::f32::consts::SQRT_2);
                }
            }
        }
    }

    /// The square itself, without what is around it.
    fn cut(&self, kept: &Kept, border: usize) -> (Outline, Ground) {
        let wide = |x: usize, y: usize| (y + border) * self.side + x + border;
        // The surface that `node` goes on to, if it is still there.
        let next = |node: usize, column: usize, direction: usize| {
            let layer = self.links[node][direction];
            let column = self.beside(column, direction)?;
            let next = self.first[column] as usize + layer as usize;
            (layer != NONE && kept[next] != NONE).then_some((next, column))
        };
        let count = kept.iter().filter(|layer| **layer != NONE).count();
        let mut first = Vec::with_capacity(SIDE * SIDE + 1);
        let (mut heights, mut links) = (Vec::with_capacity(count), Vec::with_capacity(count));
        for y in 0..SIDE {
            for x in 0..SIDE {
                first.push(heights.len() as u32);
                let column = wide(x, y);
                for node in self.column(column).filter(|node| kept[*node] != NONE) {
                    heights.push(self.heights[node]);
                    links.push([0, 1, 2, 3].map(|direction| next(node, column, direction).map_or(NONE, |(next, _)| kept[next])));
                }
            }
        }
        first.push(heights.len() as u32);
        let mut ground = Ground { first: first.into(), heights: heights.into(), links: links.into(), regions: Box::default(), polygons: OnceLock::new() };
        let regions = ground.find_regions();

        let mut passages = Vec::new();
        for side in 0..4u8 {
            // A stretch goes on as long as one can walk along it on both sides of the border.
            let along = (side as usize + 1) % 2;
            struct Open {
                passage: Passage,
                heights: Vec<(f32, f32)>,
                here: (usize, usize),
                there: (usize, usize),
            }
            let mut open: Vec<Open> = Vec::new();
            let close = |open: Open, passages: &mut Vec<Passage>| {
                let (here, there) = open.heights[(open.passage.from as usize + open.passage.to as usize) / 2 - open.passage.from as usize];
                passages.push(Passage { here, there, ..open.passage });
            };
            for step in 0..SIDE {
                let (x, y) = match side {
                    0 => (SIDE - 1, step),
                    1 => (step, SIDE - 1),
                    2 => (0, step),
                    _ => (step, 0),
                };
                let column = wide(x, y);
                let mut now = Vec::new();
                for node in self.column(column).filter(|node| kept[*node] != NONE) {
                    let Some(there) = next(node, column, side as usize) else { continue };
                    let here = (node, column);
                    let heights = (self.heights[node], self.heights[there.0]);
                    let before = (step % PASSAGE != 0).then(|| {
                        let goes_on = |open: &Open| next(open.here.0, open.here.1, along) == Some(here) && next(open.there.0, open.there.1, along) == Some(there);
                        open.iter().position(goes_on)
                    });
                    let mut one = match before.flatten() {
                        Some(index) => open.swap_remove(index),
                        None => {
                            let region = ground.regions[ground.index(y * SIDE + x, kept[node])];
                            Open { passage: Passage { region, side, from: step as u8, to: step as u8, here: 0.0, there: 0.0 }, heights: Vec::new(), here, there }
                        }
                    };
                    (one.passage.to, one.here, one.there) = (step as u8, here, there);
                    one.heights.push(heights);
                    now.push(one);
                }
                open.drain(..).for_each(|open| close(open, &mut passages));
                open = now;
            }
            open.drain(..).for_each(|open| close(open, &mut passages));
        }
        (Outline { regions, passages: passages.into(), surfaces: ground.heights.len() as u32 }, ground)
    }
}

impl Ground {
    /// Gives a number to each part of the square that is joined, and says how many they are.
    fn find_regions(&mut self) -> u16 {
        let mut regions = vec![u16::MAX; self.heights.len()];
        let mut count = 0u16;
        let mut stack = Vec::new();
        for start in 0..SIDE * SIDE {
            for node in self.column(start) {
                if regions[node] != u16::MAX {
                    continue;
                }
                regions[node] = count;
                stack.push((node, start));
                while let Some((node, column)) = stack.pop() {
                    for direction in 0..4 {
                        let layer = self.links[node][direction];
                        if layer == NONE {
                            continue;
                        }
                        let Some(next) = beside(column, direction) else { continue };
                        let index = self.index(next, layer);
                        if regions[index] == u16::MAX {
                            regions[index] = count;
                            stack.push((index, next));
                        }
                    }
                }
                // More than there are numbers for: the crumbs are one, and join nothing that is
                // not joined, since nobody walks from one to another without links.
                count = count.saturating_add(1).min(u16::MAX - 1);
            }
        }
        self.regions = regions.into();
        count
    }
}

/// The column after `column` in a direction, or `None` where the square ends.
pub(super) fn beside(column: usize, direction: usize) -> Option<usize> {
    let (x, y) = (column % SIDE, column / SIDE);
    match direction {
        0 => (x + 1 < SIDE).then(|| column + 1),
        1 => (y + 1 < SIDE).then(|| column + SIDE),
        2 => (x > 0).then(|| column - 1),
        _ => (y > 0).then(|| column - SIDE),
    }
}

/// The column on the other side of the border from `column`, in the next square.
pub(super) fn across(column: usize, direction: usize) -> usize {
    match direction {
        0 => column + 1 - SIDE,
        1 => column % SIDE,
        2 => column + SIDE - 1,
        _ => column % SIDE + SIDE * (SIDE - 1),
    }
}

/// How far a quadrilateral of the drawing can be from the surfaces it
/// covers, in metres.
const POLYGON_TOLERANCE: f32 = 0.15;

impl Ground {
    /// Whether it was made ready to be drawn.
    pub fn is_drawn(&self) -> bool {
        self.polygons.get().is_some()
    }

    /// The square as few quadrilaterals, for who draws it.
    pub fn polygons(&self, at: IVec2, cell: f32) -> &[NavPolygon] {
        self.polygons.get_or_init(|| self.make_polygons(at, cell))
    }

    /// Strips along x of linked surfaces, then merged along y when they cover the same columns
    /// at the same height.
    fn make_polygons(&self, at: IVec2, cell: f32) -> Vec<NavPolygon> {
        // (x0, x1, h0, h1) per row.
        let mut strips: Vec<Vec<(usize, usize, usize, usize)>> = vec![Vec::new(); SIDE];
        for (y, strips) in strips.iter_mut().enumerate() {
            for x in 0..SIDE {
                for node in self.column(y * SIDE + x) {
                    // Start of a run: no neighbour at -x linked.
                    if x > 0 && self.links[node][2] != NONE {
                        continue;
                    }
                    // The run breaks into nearly straight strips: a single strip
                    // between the two ends would cut hills and valleys (and the drawing
                    // would show straight edges that the navmesh does not have).
                    let (mut start, mut x0) = (node, x);
                    let (mut end, mut x1) = (node, x);
                    let (mut low, mut high) = (f32::MIN, f32::MAX);
                    while x1 + 1 < SIDE && self.links[end][0] != NONE {
                        let next = self.index(y * SIDE + x1 + 1, self.links[end][0]);
                        let run = (x1 + 1 - x0) as f32;
                        let rise = self.heights[next] - self.heights[start];
                        let (lo, hi) = (low.max((rise - POLYGON_TOLERANCE) / run), high.min((rise + POLYGON_TOLERANCE) / run));
                        if lo > hi {
                            strips.push((x0, x1, start, end));
                            (start, x0, low, high) = (next, x1 + 1, f32::MIN, f32::MAX);
                        } else {
                            (low, high) = (lo, hi);
                        }
                        end = next;
                        x1 += 1;
                    }
                    strips.push((x0, x1, start, end));
                }
            }
        }
        /// A quadrilateral that grows along y.
        struct Open {
            x0: usize,
            x1: usize,
            y0: usize,
            /// Surfaces at the ends of the first strip and the last one.
            a: usize,
            b: usize,
            last_a: usize,
            last_b: usize,
            /// Slopes along y still possible for the two ends.
            left: [f32; 2],
            right: [f32; 2],
        }
        let origin = (at * SIDE as i32).as_vec2() * cell;
        // Corners in order: (x0, y0), (x1, y0), (x1, y1), (x0, y1).
        let quad = |open: &Open, y1: usize| {
            let lo = origin + Vec2::new(open.x0 as f32, open.y0 as f32) * cell;
            let hi = origin + Vec2::new(open.x1 as f32 + 1.0, y1 as f32 + 1.0) * cell;
            let height = |node: usize| self.heights[node];
            NavPolygon {
                corners: [
                    Vec3::new(lo.x, lo.y, height(open.a)),
                    Vec3::new(hi.x, lo.y, height(open.b)),
                    Vec3::new(hi.x, hi.y, height(open.last_b)),
                    Vec3::new(lo.x, hi.y, height(open.last_a)),
                ],
            }
        };
        let mut out = Vec::new();
        let mut open: Vec<Open> = Vec::new();
        for y in 0..=SIDE {
            let row = strips.get(y).cloned().unwrap_or_default();
            let mut still_open = Vec::new();
            let mut used = vec![false; row.len()];
            for mut item in open.drain(..) {
                // The strip below continues the quadrilateral if it has the same ends
                // and their heights stay close to the line starting from the first.
                let run = (y - item.y0) as f32;
                let corridor = |side: &[f32; 2], from: usize, to: usize| {
                    let rise = self.heights[to] - self.heights[from];
                    [side[0].max((rise - POLYGON_TOLERANCE) / run), side[1].min((rise + POLYGON_TOLERANCE) / run)]
                };
                let continues = row.iter().enumerate().find_map(|(i, &(rx0, rx1, ra, rb))| {
                    if used[i] || rx0 != item.x0 || rx1 != item.x1 {
                        return None;
                    }
                    let (left, right) = (corridor(&item.left, item.a, ra), corridor(&item.right, item.b, rb));
                    (left[0] <= left[1] && right[0] <= right[1]).then_some((i, ra, rb, left, right))
                });
                match continues {
                    Some((i, ra, rb, left, right)) => {
                        used[i] = true;
                        (item.last_a, item.last_b, item.left, item.right) = (ra, rb, left, right);
                        still_open.push(item);
                    }
                    None => out.push(quad(&item, y - 1)),
                }
            }
            for (i, (x0, x1, a, b)) in row.into_iter().enumerate() {
                if !used[i] {
                    let any = [f32::MIN, f32::MAX];
                    still_open.push(Open { x0, x1, y0: y, a, b, last_a: a, last_b: b, left: any, right: any });
                }
            }
            open = still_open;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(center: Vec3, half: Vec3) -> Arc<NavShape> {
        Arc::new(NavShape::Box { center, rotation: Quat::IDENTITY, half })
    }

    /// A wall across the border of two squares, with a gap in it: both see the same stretches,
    /// and each knows how high the other is.
    #[test]
    fn two_squares_agree_on_their_border() {
        let settings = NavMeshSettings::default();
        let shapes = [
            block(Vec3::new(32.0, 16.0, -0.5), Vec3::new(32.0, 16.0, 0.5)),
            // Along the border, from y = 4 to y = 20, a wall that the border cuts in two.
            block(Vec3::new(32.0, 12.0, 1.0), Vec3::new(1.0, 8.0, 1.0)),
        ];
        let [(left, _), (right, _)] = [IVec2::ZERO, IVec2::X].map(|at| build(at, &shapes, &settings));
        let ours: Vec<_> = left.passages.iter().filter(|passage| passage.side == 0).collect();
        let theirs: Vec<_> = right.passages.iter().filter(|passage| passage.side == 2).collect();
        assert!(ours.len() == theirs.len() && ours.iter().all(|passage| theirs.iter().filter(|other| passage.meets(other)).count() == 1), "{ours:?}\n{theirs:?}");
        // Of the 64 columns that the wall leaves free, two are too near each edge.
        let floor: usize = ours.iter().filter(|passage| passage.here < 1.0).map(|passage| (passage.to - passage.from) as usize + 1).sum();
        assert_eq!(floor, 64 - 8);
        assert_eq!((left.regions, right.regions), (2, 2), "the floor and the top of the wall");
        assert!(ours.iter().any(|passage| passage.here == 2.0 && passage.there == 2.0));
    }

    #[test]
    fn what_is_too_near_an_edge_is_taken_away_also_by_the_next_square() {
        let settings = NavMeshSettings { agent_radius: 0.6, ..default() };
        let floor = block(Vec3::new(16.0, 16.0, -0.5), Vec3::new(40.0, 40.0, 0.5));
        // It ends a hand before the border: the first columns of this square are beside it.
        let wall = block(Vec3::new(-1.1, 16.0, 1.0), Vec3::new(1.0, 40.0, 1.0));
        let (outline, ground) = build(IVec2::ZERO, &[floor.clone(), wall], &settings);
        let column = |x: usize| ground.column(64 * SIDE + x).len();
        assert_eq!((column(0), column(1), column(2)), (0, 0, 1), "within 0.6 m of the wall");
        assert_eq!((outline.regions, outline.passages.iter().filter(|passage| passage.side == 2).count()), (1, 0));
        let (outline, ground) = build(IVec2::ZERO, &[floor], &settings);
        assert_eq!(ground.heights.len(), SIDE * SIDE);
        assert_eq!(outline.passages.len(), 4 * SIDE / PASSAGE);
        assert!(ground.links.iter().all(|links| !links.contains(&NONE)), "it goes on beyond the border");
    }

    #[test]
    fn across_the_border_is_the_next_column() {
        for direction in 0..4 {
            let column = 5 * SIDE + 7;
            let (mut at, mut steps) = (column, 0);
            while let Some(next) = beside(at, direction) {
                (at, steps) = (next, steps + 1);
            }
            let mut back = across(at, direction);
            while let Some(next) = beside(back, direction) {
                (back, steps) = (next, steps + 1);
            }
            // Once around, and it is back in its line, on the border.
            assert_eq!((back, across(across(at, direction), (direction + 2) % 4)), (at, at));
            assert!(steps > SIDE - 1);
        }
    }
}
