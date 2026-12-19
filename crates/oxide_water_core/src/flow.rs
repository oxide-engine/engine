//! Flow: shallow water over a bed, on a regular grid (`docs/water.md`, *Flow*).
//!
//! The state is a depth per cell and a velocity per cell face (a staggered
//! grid). One step, after Chentanez and Müller (2010):
//!
//! 1. the velocity is carried by itself (semi-Lagrangian advection), so a
//!    stream keeps its direction when it enters a lake instead of spreading
//!    every way as in the "virtual pipes" model;
//! 2. the depth changes by the water that crosses each face, taken from the
//!    cell upstream, with every cell's outflow limited to the water it has
//!    (the depth never goes negative and no water is made);
//! 3. the slope of the water surface accelerates the velocity; faces between
//!    dry cells, or where the water would climb a dry bank, stay still;
//! 4. bed friction (Manning) and a speed limit for stability.
//!
//! Then the modifiers (sources, drains, levels, forces) and the borders.
//! Every operation reads the previous state and writes a new one cell by
//! cell, so the result does not depend on how the rows are split among
//! threads: a bake gives the same file on every machine.
//!
//! The `.oxflow` format ([`FlowState::write`], [`FlowState::read`]) keeps
//! the bed, the depth, the velocity and the foam of a settled state.

use crate::grid::Grid;
use crate::{GRAVITY, WaterSample};
use glam::{Vec2, Vec3};
use rayon::prelude::*;

/// Cells one thread takes at least: below this a domain runs on one thread,
/// where handing rows to the pool costs more than it saves.
const CELLS_PER_JOB: usize = 16 * 1024;

/// Rows of `width` cells one thread takes at least.
fn rows_per_job(width: usize) -> usize {
    (CELLS_PER_JOB / width.max(1)).max(1)
}
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Water thinner than this is dry, metres.
pub const DRY: f32 = 1e-3;

/// How the water behaves.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowSettings {
    /// Manning's roughness of the bed: 0.02 smooth concrete, 0.035 a natural
    /// river, 0.1 a flooded forest.
    pub roughness: f32,
    /// The fastest the water may go, m/s (a stability limit).
    pub max_speed: f32,
    /// How much foam fast and broken water makes.
    pub foam_rate: f32,
    /// Seconds for foam to fade to a third.
    pub foam_decay: f32,
    /// Fraction of the cell a step may cross (CFL number), 0.1–0.5.
    pub courant: f32,
}

impl Default for FlowSettings {
    fn default() -> Self {
        Self { roughness: 0.03, max_speed: 20.0, foam_rate: 1.0, foam_decay: 4.0, courant: 0.3 }
    }
}

/// What happens at one side of a domain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Border {
    /// A wall: no water crosses.
    #[default]
    Closed,
    /// Water leaves freely and nothing comes in.
    Open,
    /// Joined to Surface water beyond (a river, the sea): its level and
    /// current, given per edge cell with [`FlowState::step_joined`], drive a
    /// band of cells along the edge, water crosses both ways, and waves
    /// leaving are absorbed in the band instead of bouncing back.
    Joined,
}

/// Borders in the order -X, +X, -Y, +Y.
pub type Borders = [Border; 4];

/// The Surface water beyond one cell of a joined edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeSample {
    /// Height of the surface, world metres; NaN where there is no water
    /// beyond (the edge is a wall there).
    pub level: f32,
    /// Velocity of the water, m/s.
    pub velocity: Vec2,
}

/// The water beyond each side (-X, +X, -Y, +Y): one sample per cell along
/// it (rows for the X sides, columns for the Y sides); empty for a side
/// that is not joined.
pub type EdgeWater = [Vec<EdgeSample>; 4];

/// Cells along a joined edge that the water beyond drives, fading inwards.
pub const JOIN_BAND: usize = 4;
/// Seconds the band takes to follow the water beyond at the edge itself.
pub const JOIN_SECONDS: f32 = 0.25;

/// Something that changes the water inside a circle.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Modifier {
    /// Adds `rate` m³/s, pushing it with `velocity` m/s.
    Source { center: Vec2, radius: f32, rate: f32, velocity: Vec2 },
    /// Removes up to `rate` m³/s.
    Drain { center: Vec2, radius: f32, rate: f32 },
    /// Keeps the surface at `level` (a lake, the sea), pulling towards it in
    /// `seconds`.
    Level { center: Vec2, radius: f32, level: f32, seconds: f32 },
    /// Accelerates the water (wind, a jet), m/s².
    Force { center: Vec2, radius: f32, acceleration: Vec2 },
    /// A body floating on the water, as a pressure on its surface: over a
    /// rectangle of half sides `half` turned by `angle` (radians), the
    /// surface counts `head` metres higher (the body's weight over its
    /// footprint, `m / (ρ A)`). Moving, it pushes the water aside: the bow
    /// wave and the wake come from the equations. `velocity` (relative to
    /// the water) churns foam at its edges.
    Obstacle { center: Vec2, half: Vec2, angle: f32, head: f32, velocity: Vec2 },
}

impl Modifier {
    fn circle(&self) -> (Vec2, f32) {
        match *self {
            Modifier::Source { center, radius, .. }
            | Modifier::Drain { center, radius, .. }
            | Modifier::Level { center, radius, .. }
            | Modifier::Force { center, radius, .. } => (center, radius.max(0.0)),
            Modifier::Obstacle { center, half, .. } => (center, half.length()),
        }
    }
}

/// How much of a cell an obstacle covers, 0–1: a rectangle with edges
/// softened over a cell, so a body sliding across the grid does not jump.
fn obstacle_cover(p: Vec2, center: Vec2, half: Vec2, angle: f32, cell: f32) -> f32 {
    let (sin, cos) = angle.sin_cos();
    let d = p - center;
    let local = Vec2::new(d.x * cos + d.y * sin, -d.x * sin + d.y * cos);
    let outside = local.abs() - half;
    // Signed distance to the rectangle.
    let distance = outside.max(Vec2::ZERO).length() + outside.x.max(outside.y).min(0.0);
    (0.5 - distance / cell).clamp(0.0, 1.0)
}

/// The water of a domain.
#[derive(Clone, Debug, PartialEq)]
pub struct FlowState {
    /// World position of the centre of cell (0, 0).
    pub origin: Vec2,
    /// Side of a cell, metres.
    pub cell: f32,
    pub width: usize,
    pub height: usize,
    /// Height of the bed per cell, metres.
    pub bed: Vec<f32>,
    /// Depth of the water per cell, metres.
    pub depth: Vec<f32>,
    /// Velocity along X on the faces between cells: `(width + 1) × height`.
    /// Face `(x, y)` is the left side of cell `(x, y)`.
    pub u: Vec<f32>,
    /// Velocity along Y: `width × (height + 1)`, face `(x, y)` the bottom of
    /// cell `(x, y)`.
    pub v: Vec<f32>,
    /// Foam per cell, 0–1.
    pub foam: Vec<f32>,
    /// Seconds simulated.
    pub time: f64,
}

/// A place where the water falls ([`FlowState::falls`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fall {
    /// The cell it lands in.
    pub at: usize,
    /// Flow over the lip times the drop, m⁴/s.
    pub power: f32,
    /// How far the surface drops, metres.
    pub drop: f32,
}

/// What a step did: for the cost read-outs and the "settled" test.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepReport {
    pub substeps: u32,
    /// The largest change of the surface in this step, metres per second.
    pub change: f32,
    /// Water in the domain, m³.
    pub volume: f64,
}

impl FlowState {
    /// A dry domain over `bed`.
    pub fn new(bed: &Grid) -> Self {
        let (w, h) = (bed.width, bed.height);
        Self {
            origin: bed.origin,
            cell: bed.cell,
            width: w,
            height: h,
            bed: bed.values.clone(),
            depth: vec![0.0; w * h],
            u: vec![0.0; (w + 1) * h],
            v: vec![0.0; w * (h + 1)],
            foam: vec![0.0; w * h],
            time: 0.0,
        }
    }

    pub fn cells(&self) -> usize {
        self.width * self.height
    }

    /// Bytes the state takes (also on the GPU).
    pub fn memory(&self) -> usize {
        (self.bed.len() + self.depth.len() + self.u.len() + self.v.len() + self.foam.len()) * 4
    }

    fn idx(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }

    fn u_idx(&self, x: usize, y: usize) -> usize {
        y * (self.width + 1) + x
    }

    fn v_idx(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }

    /// The bed as a grid.
    pub fn bed_grid(&self) -> Grid {
        Grid { origin: self.origin, cell: self.cell, width: self.width, height: self.height, values: self.bed.clone() }
    }

    /// Fills every cell up to `level` (where the bed is lower).
    pub fn fill_to(&mut self, level: f32) {
        for (depth, bed) in self.depth.iter_mut().zip(&self.bed) {
            *depth = (level - bed).max(0.0);
        }
    }

    /// Water in the domain, m³.
    pub fn volume(&self) -> f64 {
        self.depth.iter().map(|d| f64::from(*d)).sum::<f64>() * f64::from(self.cell * self.cell)
    }

    /// Velocity at the centre of a cell.
    pub fn cell_velocity(&self, x: usize, y: usize) -> Vec2 {
        Vec2::new(
            0.5 * (self.u[self.u_idx(x, y)] + self.u[self.u_idx(x + 1, y)]),
            0.5 * (self.v[self.v_idx(x, y)] + self.v[self.v_idx(x, y + 1)]),
        )
    }

    /// Cell coordinates (fractional) of a world point.
    fn local(&self, at: Vec2) -> Vec2 {
        (at - self.origin) / self.cell
    }

    /// Whether `at` is over the domain.
    pub fn contains(&self, at: Vec2) -> bool {
        let p = self.local(at);
        p.x >= -0.5 && p.y >= -0.5 && p.x <= self.width as f32 - 0.5 && p.y <= self.height as f32 - 0.5
    }

    /// Bilinear sample of a cell-centred field at cell coordinates.
    fn sample_cells(&self, values: &[f32], p: Vec2) -> f32 {
        sample_field(values, self.width, self.height, p)
    }

    /// The water at a world point, `None` outside the domain or where it is
    /// dry.
    pub fn sample(&self, at: Vec2) -> Option<WaterSample> {
        if !self.contains(at) || self.width < 2 || self.height < 2 {
            return None;
        }
        let p = self.local(at);
        let (height, depth) = self.wet_surface(p)?;
        if depth <= DRY {
            return None;
        }
        let surface = |q: Vec2| self.wet_surface(q).map_or(height, |(h, _)| h);
        let e = 0.5;
        let gradient = Vec2::new(surface(p + Vec2::X * e) - surface(p - Vec2::X * e), surface(p + Vec2::Y * e) - surface(p - Vec2::Y * e))
            / (2.0 * e * self.cell);
        // Faces: u at (x - 0.5, y), v at (x, y - 0.5) in cell coordinates.
        let u = sample_field(&self.u, self.width + 1, self.height, p + Vec2::new(0.5, 0.0));
        let v = sample_field(&self.v, self.width, self.height + 1, p + Vec2::new(0.0, 0.5));
        Some(WaterSample {
            height,
            normal: Vec3::new(-gradient.x, -gradient.y, 1.0).normalize(),
            velocity: Vec3::new(u, v, 0.0),
            depth: Some(depth),
            deterministic: true,
        })
    }

    /// Where the water falls: every face the water crosses towards a cell
    /// whose surface is more than `min_drop` lower (a weir, a step, the lip of
    /// a waterfall). The point is where it lands (the centre of the lower
    /// cell at its surface), the power is the flow over the face times the
    /// drop (m⁴/s, proportional to the energy the fall turns into spray).
    pub fn falls(&self, min_drop: f32) -> Vec<Fall> {
        let mut out = Vec::new();
        let surface = |i: usize| self.bed[i] + self.depth[i];
        let mut face = |from: usize, to: usize, speed: f32| {
            if self.depth[from] <= DRY {
                return;
            }
            let drop = surface(from) - surface(to);
            if drop > min_drop {
                let flow = speed.abs() * self.depth[from] * self.cell;
                out.push(Fall { at: to, power: flow * drop, drop });
            }
        };
        for y in 0..self.height {
            for x in 1..self.width {
                let speed = self.u[self.u_idx(x, y)];
                let (left, right) = (self.idx(x - 1, y), self.idx(x, y));
                if speed > 0.0 {
                    face(left, right, speed);
                } else if speed < 0.0 {
                    face(right, left, speed);
                }
            }
        }
        for y in 1..self.height {
            for x in 0..self.width {
                let speed = self.v[self.v_idx(x, y)];
                let (below, above) = (self.idx(x, y - 1), self.idx(x, y));
                if speed > 0.0 {
                    face(below, above, speed);
                } else if speed < 0.0 {
                    face(above, below, speed);
                }
            }
        }
        out
    }

    /// The borders of a window of `w × h` cells cut from this state at
    /// `(x0, y0)` and run on its own (the local window of a baked domain).
    /// Its sides inside the domain are joined to the water around it here
    /// (level and current of the cells just outside), so the window blends
    /// into the state instead of draining through open sides; its sides on the
    /// domain's edge keep `domain`'s border (a joined one is driven by this
    /// state's own edge cells).
    pub fn window_borders(&self, x0: usize, y0: usize, w: usize, h: usize, domain: Borders) -> (Borders, EdgeWater) {
        let sample = |x: usize, y: usize| {
            let i = self.idx(x, y);
            if self.depth[i] > DRY {
                EdgeSample { level: self.bed[i] + self.depth[i], velocity: self.cell_velocity(x, y) }
            } else {
                EdgeSample { level: f32::NAN, velocity: Vec2::ZERO }
            }
        };
        let column = |x: usize| (y0..y0 + h).map(|y| sample(x, y)).collect::<Vec<_>>();
        let row = |y: usize| (x0..x0 + w).map(|x| sample(x, y)).collect::<Vec<_>>();
        // Per side: on the domain's edge, and the column or row beyond it
        // (or on it, for the domain's edge).
        let sides = [
            (x0 == 0, if x0 == 0 { column(0) } else { column(x0 - 1) }),
            (x0 + w >= self.width, if x0 + w >= self.width { column(self.width - 1) } else { column(x0 + w) }),
            (y0 == 0, if y0 == 0 { row(0) } else { row(y0 - 1) }),
            (y0 + h >= self.height, if y0 + h >= self.height { row(self.height - 1) } else { row(y0 + h) }),
        ];
        let mut borders = [Border::Joined; 4];
        let mut edges: EdgeWater = Default::default();
        for (side, (on_edge, samples)) in sides.into_iter().enumerate() {
            if on_edge && domain[side] != Border::Joined {
                borders[side] = domain[side];
            } else {
                edges[side] = samples;
            }
        }
        (borders, edges)
    }

    /// World centre of a cell, at the water's surface (or the bed when dry).
    pub fn cell_surface(&self, index: usize) -> Vec3 {
        let (x, y) = (index % self.width, index / self.width);
        (self.origin + Vec2::new(x as f32, y as f32) * self.cell).extend(self.bed[index] + self.depth[index])
    }

    /// Height of the surface and depth at cell coordinates `p`, bilinear
    /// over the wet cells only (as the water's shader): a dry neighbour has no
    /// surface, and blending its bed in would raise the water up a bank. The
    /// depth fades to nothing towards dry cells. `None` where all four are dry.
    fn wet_surface(&self, p: Vec2) -> Option<(f32, f32)> {
        let max = Vec2::new((self.width - 1) as f32, (self.height - 1) as f32);
        let p = p.clamp(Vec2::ZERO, max);
        let (x0, y0) = (p.x.floor() as usize, p.y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (fx, fy) = (p.x - x0 as f32, p.y - y0 as f32);
        let mut surface = 0.0;
        let mut depth = 0.0;
        let mut weight = 0.0;
        for (x, y, w) in [(x0, y0, (1.0 - fx) * (1.0 - fy)), (x1, y0, fx * (1.0 - fy)), (x0, y1, (1.0 - fx) * fy), (x1, y1, fx * fy)] {
            let i = self.idx(x, y);
            if self.depth[i] > DRY {
                surface += (self.bed[i] + self.depth[i]) * w;
                depth += self.depth[i] * w;
                weight += w;
            }
        }
        (weight > 0.0).then(|| (surface / weight, depth))
    }

    /// Foam at a world point.
    pub fn foam_at(&self, at: Vec2) -> f32 {
        if !self.contains(at) {
            return 0.0;
        }
        self.sample_cells(&self.foam, self.local(at))
    }

    /// The longest step that stays stable now.
    pub fn stable_step(&self, settings: &FlowSettings) -> f32 {
        let wave = self.depth.par_iter().with_min_len(CELLS_PER_JOB).map(|d| (GRAVITY * d.max(0.0)).sqrt()).reduce(|| 0.0, f32::max);
        let flow = self.u.par_iter().with_min_len(CELLS_PER_JOB).chain(self.v.par_iter().with_min_len(CELLS_PER_JOB)).map(|s| s.abs()).reduce(|| 0.0, f32::max);
        let speed = (wave + flow).max(0.5);
        settings.courant.clamp(0.05, 0.5) * self.cell / speed
    }

    /// Advances by `dt` seconds in as many sub-steps as stability needs (at
    /// most `max_substeps`).
    pub fn step(&mut self, dt: f32, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders, max_substeps: u32) -> StepReport {
        self.step_joined(dt, settings, modifiers, borders, None, max_substeps)
    }

    /// [`FlowState::step`] with the water beyond the joined edges.
    pub fn step_joined(&mut self, dt: f32, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders, edges: Option<&EdgeWater>, max_substeps: u32) -> StepReport {
        let mut report = StepReport::default();
        if dt <= 0.0 || self.cells() == 0 {
            report.volume = self.volume();
            return report;
        }
        let before: Vec<f32> = self.depth.clone();
        let mut left = dt;
        while left > 1e-6 && report.substeps < max_substeps.max(1) {
            let h = self.stable_step(settings).min(left);
            // The last allowed sub-step takes what is left, as large as it is:
            // the speed limit keeps it stable.
            let h = if report.substeps + 1 == max_substeps.max(1) { left } else { h };
            self.substep_joined(h, settings, modifiers, borders, edges);
            left -= h;
            report.substeps += 1;
        }
        report.change = before.iter().zip(&self.depth).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) / dt;
        report.volume = self.volume();
        report
    }

    /// One sub-step of `dt` seconds.
    pub fn substep(&mut self, dt: f32, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders) {
        self.substep_joined(dt, settings, modifiers, borders, None);
    }

    fn substep_joined(&mut self, dt: f32, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders, edges: Option<&EdgeWater>) {
        self.advect_velocity(dt);
        self.integrate_depth(dt, borders);
        let pressure = self.pressure(modifiers);
        self.accelerate(dt, settings, borders, pressure.as_deref());
        self.apply_modifiers(dt, modifiers);
        if let Some(edges) = edges {
            self.join_edges(dt, borders, edges);
        }
        self.update_foam(dt, settings);
        self.time += f64::from(dt);
    }

    fn advect_velocity(&mut self, dt: f32) {
        let (w, h) = (self.width, self.height);
        let cell = self.cell;
        let u_old = self.u.clone();
        let v_old = self.v.clone();
        // Velocity at an arbitrary point in cell coordinates, from the old faces.
        let velocity_at = |p: Vec2| -> Vec2 {
            Vec2::new(sample_field(&u_old, w + 1, h, p + Vec2::new(0.5, 0.0)), sample_field(&v_old, w, h + 1, p + Vec2::new(0.0, 0.5)))
        };
        let back = |p: Vec2, here: Vec2| -> Vec2 {
            // Midpoint (RK2) backtrace.
            let mid = p - here * (0.5 * dt / cell);
            p - velocity_at(mid) * (dt / cell)
        };
        self.u.par_chunks_mut(w + 1).with_min_len(rows_per_job(w + 1)).enumerate().for_each(|(y, row)| {
            for (x, value) in row.iter_mut().enumerate() {
                let p = Vec2::new(x as f32 - 0.5, y as f32);
                let here = Vec2::new(u_old[y * (w + 1) + x], sample_field(&v_old, w, h + 1, p + Vec2::new(0.0, 0.5)));
                let from = back(p, here);
                *value = sample_field(&u_old, w + 1, h, from + Vec2::new(0.5, 0.0));
            }
        });
        self.v.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, value) in row.iter_mut().enumerate() {
                let p = Vec2::new(x as f32, y as f32 - 0.5);
                let here = Vec2::new(sample_field(&u_old, w + 1, h, p + Vec2::new(0.5, 0.0)), v_old[y * w + x]);
                let from = back(p, here);
                *value = sample_field(&v_old, w, h + 1, from + Vec2::new(0.0, 0.5));
            }
        });
    }

    fn integrate_depth(&mut self, dt: f32, borders: Borders) {
        let (w, h) = (self.width, self.height);
        let k = dt / self.cell;
        let depth = &self.depth;
        let (u, v) = (&self.u, &self.v);
        let open = |side: usize| borders[side] == Border::Open;
        let joined = |side: usize| borders[side] == Border::Joined;
        // Flux through each face (depth taken upstream), m²/s. Through a
        // joined edge both ways, with the depth of the edge cell, which the
        // water beyond drives.
        let flux_u = |x: usize, y: usize| -> f32 {
            let s = u[y * (w + 1) + x];
            if x == 0 {
                return if (open(0) && s < 0.0) || joined(0) { s * depth[y * w] } else { 0.0 };
            }
            if x == w {
                return if (open(1) && s > 0.0) || joined(1) { s * depth[y * w + w - 1] } else { 0.0 };
            }
            s * if s > 0.0 { depth[y * w + x - 1] } else { depth[y * w + x] }
        };
        let flux_v = |x: usize, y: usize| -> f32 {
            let s = v[y * w + x];
            if y == 0 {
                return if (open(2) && s < 0.0) || joined(2) { s * depth[x] } else { 0.0 };
            }
            if y == h {
                return if (open(3) && s > 0.0) || joined(3) { s * depth[(h - 1) * w + x] } else { 0.0 };
            }
            s * if s > 0.0 { depth[(y - 1) * w + x] } else { depth[y * w + x] }
        };
        // How much of its outflow each cell can pay for.
        let mut limit = vec![1.0f32; w * h];
        limit.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, l) in row.iter_mut().enumerate() {
                let out = flux_u(x, y).min(0.0).abs() + flux_u(x + 1, y).max(0.0) + flux_v(x, y).min(0.0).abs() + flux_v(x, y + 1).max(0.0);
                let available = depth[y * w + x];
                let wanted = out * k;
                *l = if wanted > available && wanted > 0.0 { available / wanted } else { 1.0 };
            }
        });
        // A face's flux is limited by the cell it leaves.
        let face_u = |x: usize, y: usize| -> f32 {
            let f = flux_u(x, y);
            let from = if f > 0.0 { x.checked_sub(1) } else { (x < w).then_some(x) };
            from.map_or(f, |c| f * limit[y * w + c])
        };
        let face_v = |x: usize, y: usize| -> f32 {
            let f = flux_v(x, y);
            let from = if f > 0.0 { y.checked_sub(1) } else { (y < h).then_some(y) };
            from.map_or(f, |c| f * limit[c * w + x])
        };
        let mut next = vec![0.0f32; w * h];
        next.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, d) in row.iter_mut().enumerate() {
                let net = face_u(x, y) - face_u(x + 1, y) + face_v(x, y) - face_v(x, y + 1);
                *d = (depth[y * w + x] + net * k).max(0.0);
            }
        });
        self.depth = next;
    }

    /// The pressure head of the floating bodies on each cell, metres of
    /// water; `None` without obstacles.
    fn pressure(&self, modifiers: &[Modifier]) -> Option<Vec<f32>> {
        let mut out: Option<Vec<f32>> = None;
        for modifier in modifiers {
            let Modifier::Obstacle { center, half, angle, head, .. } = *modifier else { continue };
            let head = head.max(0.0);
            if head <= 0.0 {
                continue;
            }
            let field = out.get_or_insert_with(|| vec![0.0; self.depth.len()]);
            for (x, y) in self.cells_in(center, half.length() + self.cell) {
                let cover = obstacle_cover(self.cell_center(x, y), center, half, angle, self.cell);
                if cover > 0.0 {
                    let i = y * self.width + x;
                    // Only where there is water to press on.
                    if self.depth[i] > DRY {
                        field[i] += head * cover;
                    }
                }
            }
        }
        out
    }

    fn accelerate(&mut self, dt: f32, settings: &FlowSettings, borders: Borders, pressure: Option<&[f32]>) {
        let (w, h) = (self.width, self.height);
        let g = GRAVITY * dt / self.cell;
        let max = settings.max_speed.min(0.5 * self.cell / dt.max(1e-6)).max(0.0);
        let n2 = settings.roughness.max(0.0).powi(2);
        let depth = &self.depth;
        let bed = &self.bed;
        // A floating body presses the surface down as if it stood higher.
        let surface = |i: usize| depth[i] + bed[i] + pressure.map_or(0.0, |p| p[i]);
        // Speed change of a face between cells `a` and `b` (a on the negative side).
        let face = |speed: f32, a: usize, b: usize| -> f32 {
            let (da, db) = (depth[a], depth[b]);
            if da <= DRY && db <= DRY {
                return 0.0;
            }
            let (sa, sb) = (surface(a), surface(b));
            // Water does not climb onto a dry bank higher than its surface.
            if (da <= DRY && bed[a] >= sb) || (db <= DRY && bed[b] >= sa) {
                return 0.0;
            }
            let mut s = speed - g * (sb - sa);
            // Manning friction on the mean depth of the face (implicit).
            let d = (0.5 * (da + db)).max(DRY);
            s /= 1.0 + dt * GRAVITY * n2 * s.abs() / d.powf(4.0 / 3.0);
            s.clamp(-max, max)
        };
        let open = |side: usize| borders[side] == Border::Open;
        // A joined edge keeps the speed the water beyond gives it.
        let joined = |side: usize| borders[side] == Border::Joined;
        self.u.par_chunks_mut(w + 1).with_min_len(rows_per_job(w + 1)).enumerate().for_each(|(y, row)| {
            for (x, s) in row.iter_mut().enumerate() {
                *s = if x == 0 {
                    // Open: the water keeps the speed it had leaving.
                    if joined(0) { s.clamp(-max, max) } else if open(0) { s.min(0.0).max(-max) } else { 0.0 }
                } else if x == w {
                    if joined(1) { s.clamp(-max, max) } else if open(1) { s.max(0.0).min(max) } else { 0.0 }
                } else {
                    face(*s, y * w + x - 1, y * w + x)
                };
            }
        });
        self.v.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, s) in row.iter_mut().enumerate() {
                *s = if y == 0 {
                    if joined(2) { s.clamp(-max, max) } else if open(2) { s.min(0.0).max(-max) } else { 0.0 }
                } else if y == h {
                    if joined(3) { s.clamp(-max, max) } else if open(3) { s.max(0.0).min(max) } else { 0.0 }
                } else {
                    face(*s, (y - 1) * w + x, y * w + x)
                };
            }
        });
        // Open borders let the edge cells drain along the slope outwards.
        if open(0) || open(1) || open(2) || open(3) {
            for y in 0..h {
                if open(0) {
                    let i = self.u_idx(0, y);
                    let d = self.depth[y * w];
                    self.u[i] = if d > DRY { (self.u[i] - (GRAVITY * d).sqrt() * 0.1).max(-max) } else { 0.0 };
                }
                if open(1) {
                    let i = self.u_idx(w, y);
                    let d = self.depth[y * w + w - 1];
                    self.u[i] = if d > DRY { (self.u[i] + (GRAVITY * d).sqrt() * 0.1).min(max) } else { 0.0 };
                }
            }
            for x in 0..w {
                if open(2) {
                    let d = self.depth[x];
                    self.v[x] = if d > DRY { (self.v[x] - (GRAVITY * d).sqrt() * 0.1).max(-max) } else { 0.0 };
                }
                if open(3) {
                    let i = self.v_idx(x, h);
                    let d = self.depth[(h - 1) * w + x];
                    self.v[i] = if d > DRY { (self.v[i] + (GRAVITY * d).sqrt() * 0.1).min(max) } else { 0.0 };
                }
            }
        }
    }

    fn apply_modifiers(&mut self, dt: f32, modifiers: &[Modifier]) {
        let area = self.cell * self.cell;
        for modifier in modifiers {
            let (center, radius) = modifier.circle();
            let cells = self.cells_in(center, radius);
            if cells.is_empty() {
                continue;
            }
            let n = cells.len() as f32;
            match *modifier {
                Modifier::Source { rate, velocity, .. } => {
                    let add = rate.max(0.0) * dt / (n * area);
                    for &(x, y) in &cells {
                        let i = self.idx(x, y);
                        self.depth[i] += add;
                        if velocity != Vec2::ZERO {
                            self.push(x, y, velocity, 0.5);
                        }
                    }
                }
                Modifier::Drain { rate, .. } => {
                    let take = rate.max(0.0) * dt / (n * area);
                    for &(x, y) in &cells {
                        let i = self.idx(x, y);
                        self.depth[i] = (self.depth[i] - take).max(0.0);
                    }
                }
                Modifier::Level { level, seconds, .. } => {
                    let t = (dt / seconds.max(dt)).clamp(0.0, 1.0);
                    for &(x, y) in &cells {
                        let i = self.idx(x, y);
                        let target = (level - self.bed[i]).max(0.0);
                        self.depth[i] += (target - self.depth[i]) * t;
                    }
                }
                Modifier::Force { acceleration, .. } => {
                    for &(x, y) in &cells {
                        if self.depth[self.idx(x, y)] > DRY {
                            let (ui, vi) = (self.u_idx(x, y), self.v_idx(x, y));
                            self.u[ui] += acceleration.x * dt;
                            self.v[vi] += acceleration.y * dt;
                        }
                    }
                }
                Modifier::Obstacle { center, half, angle, velocity, .. } => {
                    // White water along the body's sides as it cuts through.
                    let speed = velocity.length();
                    if speed > 0.2 {
                        for (x, y) in self.cells_in(center, half.length() + self.cell) {
                            let cover = obstacle_cover(self.cell_center(x, y), center, half, angle, self.cell * 2.0);
                            let edge = 4.0 * cover * (1.0 - cover);
                            let i = self.idx(x, y);
                            if edge > 0.0 && self.depth[i] > DRY {
                                self.foam[i] = (self.foam[i] + dt * 0.4 * speed * edge).min(1.0);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Moves the faces of a cell towards `velocity` by `amount`.
    fn push(&mut self, x: usize, y: usize, velocity: Vec2, amount: f32) {
        for i in [self.u_idx(x, y), self.u_idx(x + 1, y)] {
            self.u[i] += (velocity.x - self.u[i]) * amount;
        }
        for i in [self.v_idx(x, y), self.v_idx(x, y + 1)] {
            self.v[i] += (velocity.y - self.v[i]) * amount;
        }
    }

    /// The cells whose centre is inside a circle (at least the nearest one).
    /// Drives the band along each joined edge towards the water beyond:
    /// depth to its level, the faces to its velocity, strongest at the edge.
    fn join_edges(&mut self, dt: f32, borders: Borders, edges: &EdgeWater) {
        let (w, h) = (self.width, self.height);
        for side in 0..4 {
            if borders[side] != Border::Joined {
                continue;
            }
            let along = if side < 2 { h } else { w };
            let across = if side < 2 { w } else { h };
            if edges[side].len() != along || across == 0 {
                continue;
            }
            let band = JOIN_BAND.min(across);
            for (j, beyond) in edges[side].iter().enumerate() {
                if !beyond.level.is_finite() {
                    // Nothing beyond: a wall here.
                    let face = match side {
                        0 => self.u_idx(0, j),
                        1 => self.u_idx(w, j),
                        2 => self.v_idx(j, 0),
                        _ => self.v_idx(j, h),
                    };
                    if side < 2 {
                        self.u[face] = 0.0;
                    } else {
                        self.v[face] = 0.0;
                    }
                    continue;
                }
                for k in 0..band {
                    let weight = ((band - k) as f32 / band as f32).powi(2) * (dt / JOIN_SECONDS).min(1.0);
                    let (x, y) = match side {
                        0 => (k, j),
                        1 => (w - 1 - k, j),
                        2 => (j, k),
                        _ => (j, h - 1 - k),
                    };
                    let i = y * w + x;
                    let target = (beyond.level - self.bed[i]).max(0.0);
                    self.depth[i] += (target - self.depth[i]) * weight;
                    let wet = target > DRY;
                    let (left, right) = (self.u_idx(x, y), self.u_idx(x, y) + 1);
                    let (down, up) = (self.v_idx(x, y), self.v_idx(x, y) + w);
                    let (vx, vy) = if wet { (beyond.velocity.x, beyond.velocity.y) } else { (0.0, 0.0) };
                    for face in [left, right] {
                        self.u[face] += (vx - self.u[face]) * weight;
                    }
                    for face in [down, up] {
                        self.v[face] += (vy - self.v[face]) * weight;
                    }
                }
            }
        }
    }

    /// World ground position of the centre of a cell.
    fn cell_center(&self, x: usize, y: usize) -> Vec2 {
        self.origin + Vec2::new(x as f32, y as f32) * self.cell
    }

    fn cells_in(&self, center: Vec2, radius: f32) -> Vec<(usize, usize)> {
        let p = self.local(center);
        let r = radius / self.cell;
        let (x0, x1) = ((p.x - r).floor().max(0.0) as usize, ((p.x + r).ceil().max(0.0) as usize).min(self.width.saturating_sub(1)));
        let (y0, y1) = ((p.y - r).floor().max(0.0) as usize, ((p.y + r).ceil().max(0.0) as usize).min(self.height.saturating_sub(1)));
        let mut cells = Vec::new();
        if self.width == 0 || self.height == 0 {
            return cells;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                if Vec2::new(x as f32, y as f32).distance(p) <= r {
                    cells.push((x, y));
                }
            }
        }
        if cells.is_empty() && self.contains(center) {
            let x = p.x.round().clamp(0.0, (self.width - 1) as f32) as usize;
            let y = p.y.round().clamp(0.0, (self.height - 1) as f32) as usize;
            cells.push((x, y));
        }
        cells
    }

    fn update_foam(&mut self, dt: f32, settings: &FlowSettings) {
        let (w, h) = (self.width, self.height);
        let cell = self.cell;
        let old = self.foam.clone();
        let fade = (-dt / settings.foam_decay.max(0.01)).exp();
        let state = &*self;
        let mut next = vec![0.0f32; w * h];
        next.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, f) in row.iter_mut().enumerate() {
                let i = y * w + x;
                let d = state.depth[i];
                if d <= DRY {
                    *f = 0.0;
                    continue;
                }
                let velocity = state.cell_velocity(x, y);
                // Carried by the flow.
                let from = Vec2::new(x as f32, y as f32) - velocity * (dt / cell);
                let carried = sample_field(&old, w, h, from);
                // Made where the flow is fast for its depth (rapids: Froude
                // number over 1) and where it speeds up or slows down sharply.
                let froude = velocity.length() / (GRAVITY * d).sqrt();
                let du = state.u[y * (w + 1) + x + 1] - state.u[y * (w + 1) + x];
                let dv = state.v[(y + 1) * w + x] - state.v[y * w + x];
                let shear = (du.abs() + dv.abs()) / cell;
                let made = settings.foam_rate * ((froude - 0.7).max(0.0) + 0.2 * shear) * dt;
                *f = ((carried + made) * fade).clamp(0.0, 1.0);
            }
        });
        self.foam = next;
    }

    /// Runs until the surface stops changing (less than `tolerance` m/s) or
    /// `max_seconds` pass. Returns the seconds simulated.
    pub fn settle(&mut self, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders, tolerance: f32, max_seconds: f32) -> f32 {
        let mut simulated = 0.0;
        let frame = 0.25;
        while simulated < max_seconds {
            let report = self.step(frame, settings, modifiers, borders, 64);
            simulated += frame;
            if simulated > 2.0 && report.change < tolerance {
                break;
            }
        }
        simulated
    }
}

/// Bilinear sample of a `width × height` field at fractional coordinates,
/// clamped at the edges.
fn sample_field(values: &[f32], width: usize, height: usize, p: Vec2) -> f32 {
    if width == 0 || height == 0 {
        return 0.0;
    }
    let max = Vec2::new((width - 1) as f32, (height - 1) as f32);
    let p = p.clamp(Vec2::ZERO, max);
    let (x0, y0) = (p.x.floor() as usize, p.y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (p.x - x0 as f32, p.y - y0 as f32);
    let at = |x: usize, y: usize| values[y * width + x];
    let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
    let bottom = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
    top + (bottom - top) * fy
}

// ---------------------------------------------------------------------------
// .oxflow

/// First bytes of a `.oxflow` file.
pub const MAGIC: &[u8; 8] = b"OXFLOW01";

/// The header of a `.oxflow` file (JSON after the magic and its length).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlowHeader {
    pub origin: [f32; 2],
    pub cell: f32,
    pub width: usize,
    pub height: usize,
    pub time: f64,
    pub settings: FlowSettings,
}

impl FlowState {
    /// Writes the state as `.oxflow`: the magic, the header, then the bed,
    /// depth, u, v and foam as little-endian `f32`, compressed.
    pub fn write(&self, settings: &FlowSettings, out: &mut impl Write) -> std::io::Result<()> {
        let header = FlowHeader {
            origin: self.origin.to_array(),
            cell: self.cell,
            width: self.width,
            height: self.height,
            time: self.time,
            settings: *settings,
        };
        let json = serde_json::to_vec(&header).map_err(std::io::Error::other)?;
        out.write_all(MAGIC)?;
        out.write_all(&(json.len() as u32).to_le_bytes())?;
        out.write_all(&json)?;
        let mut encoder = flate2::write::DeflateEncoder::new(out, flate2::Compression::default());
        for field in [&self.bed, &self.depth, &self.u, &self.v, &self.foam] {
            let mut bytes = Vec::with_capacity(field.len() * 4);
            for value in field.iter() {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            encoder.write_all(&bytes)?;
        }
        encoder.finish()?;
        Ok(())
    }

    /// Reads a `.oxflow` file.
    pub fn read(input: &mut impl Read) -> std::io::Result<(Self, FlowSettings)> {
        let invalid = |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
        let mut magic = [0u8; 8];
        input.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(invalid("not a flow state (.oxflow)"));
        }
        let mut len = [0u8; 4];
        input.read_exact(&mut len)?;
        let len = u32::from_le_bytes(len) as usize;
        if len > 1 << 20 {
            return Err(invalid("flow state header too long"));
        }
        let mut json = vec![0u8; len];
        input.read_exact(&mut json)?;
        let header: FlowHeader = serde_json::from_slice(&json).map_err(|e| invalid(&e.to_string()))?;
        let (w, h) = (header.width, header.height);
        if w == 0 || h == 0 || w > 16384 || h > 16384 || !(header.cell > 0.0) {
            return Err(invalid("flow state has a wrong size"));
        }
        let mut decoder = flate2::read::DeflateDecoder::new(input);
        let mut field = |count: usize| -> std::io::Result<Vec<f32>> {
            let mut bytes = vec![0u8; count * 4];
            decoder.read_exact(&mut bytes)?;
            Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
        };
        let state = FlowState {
            origin: Vec2::from_array(header.origin),
            cell: header.cell,
            width: w,
            height: h,
            bed: field(w * h)?,
            depth: field(w * h)?,
            u: field((w + 1) * h)?,
            v: field(w * (h + 1))?,
            foam: field(w * h)?,
            time: header.time,
        };
        Ok((state, header.settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sloped channel: the bed falls along +X, with banks along Y.
    fn channel(width: usize, height: usize, slope: f32) -> Grid {
        let mut bed = Grid::new(Vec2::ZERO, 1.0, width, height, 0.0);
        for y in 0..height {
            for x in 0..width {
                let bank = if y == 0 || y + 1 == height { 3.0 } else { 0.0 };
                bed.set(x, y, 10.0 - slope * x as f32 + bank);
            }
        }
        bed
    }

    #[test]
    fn a_window_joined_to_still_water_keeps_its_level() {
        // A still pool 1 m deep; a window cut from its middle and run on its
        // own keeps the level, where open sides would drain it.
        let bed = Grid::new(Vec2::ZERO, 0.5, 40, 30, 0.0);
        let mut pool = FlowState::new(&bed);
        pool.fill_to(1.0);
        let (x0, y0, w, h) = (10, 8, 16, 12);
        let (borders, edges) = pool.window_borders(x0, y0, w, h, [Border::Closed; 4]);
        assert_eq!(borders, [Border::Joined; 4]);
        assert!(edges[0].len() == h && edges[2].len() == w);
        let cut = |state: &FlowState| {
            let mut out = FlowState::new(&Grid::new(state.origin + Vec2::new(x0 as f32, y0 as f32) * state.cell, state.cell, w, h, 0.0));
            for y in 0..h {
                for x in 0..w {
                    out.depth[y * w + x] = state.depth[(y0 + y) * state.width + x0 + x];
                }
            }
            out
        };
        let mut joined = cut(&pool);
        let mut open = cut(&pool);
        for _ in 0..20 {
            joined.step_joined(0.25, &FlowSettings::default(), &[], borders, Some(&edges), 1000);
            open.step(0.25, &FlowSettings::default(), &[], [Border::Open; 4], 1000);
        }
        let level = |s: &FlowState| s.depth.iter().sum::<f32>() / s.depth.len() as f32;
        assert!((level(&joined) - 1.0).abs() < 0.01, "{}", level(&joined));
        assert!(level(&open) < 0.9, "{}", level(&open));
        // On the domain's edge a window keeps the domain's border there.
        let (borders, edges) = pool.window_borders(0, 0, w, h, [Border::Closed, Border::Open, Border::Closed, Border::Joined]);
        assert_eq!(borders, [Border::Closed, Border::Joined, Border::Closed, Border::Joined]);
        assert!(edges[0].is_empty() && !edges[1].is_empty());
    }

    #[test]
    fn the_surface_does_not_climb_a_dry_bank() {
        // Water 1 m deep beside a bank 3 m high: between the last wet cell
        // and the bank the surface stays at the water's level.
        let mut bed = Grid::new(Vec2::ZERO, 1.0, 10, 10, 0.0);
        for y in 0..10 {
            for x in 5..10 {
                bed.set(x, y, 3.0);
            }
        }
        let mut state = FlowState::new(&bed);
        for y in 0..10 {
            for x in 0..5 {
                state.depth[y * 10 + x] = 1.0;
            }
        }
        let at_edge = state.sample(Vec2::new(4.6, 5.0)).expect("wet near the edge");
        assert!((at_edge.height - 1.0).abs() < 1e-4, "{}", at_edge.height);
        assert!(at_edge.depth.unwrap() < 1.0, "the depth fades towards the bank");
        assert!(state.sample(Vec2::new(6.0, 5.0)).is_none(), "the bank is dry");
    }

    #[test]
    fn water_falls_where_it_drops_over_a_step() {
        // A channel with a 1 m step halfway: after the water runs, the falls
        // are at the foot of the step, and nowhere else.
        let mut bed = Grid::new(Vec2::ZERO, 0.5, 40, 6, 0.0);
        for y in 0..6 {
            for x in 0..40 {
                let bank = if y == 0 || y == 5 { 3.0 } else { 0.0 };
                bed.set(x, y, if x < 20 { 2.0 } else { 1.0 } - 0.01 * x as f32 + bank);
            }
        }
        let mut state = FlowState::new(&bed);
        let source = [Modifier::Source { center: Vec2::new(1.0, 1.25), radius: 0.6, rate: 0.3, velocity: Vec2::ZERO }];
        let mut borders = [Border::Closed; 4];
        borders[1] = Border::Open;
        for _ in 0..40 {
            state.step(0.25, &FlowSettings::default(), &source, borders, 1000);
        }
        let falls = state.falls(0.25);
        assert!(!falls.is_empty());
        for fall in &falls {
            let x = fall.at % state.width;
            assert!((20..=22).contains(&x), "fall at x {x}");
            assert!(fall.power > 0.0);
        }
        let at = state.cell_surface(falls[0].at);
        assert!(at.x >= 10.0 && at.x <= 11.0);
        // Still water does not fall.
        let flat = FlowState::new(&Grid::new(Vec2::ZERO, 1.0, 5, 5, 0.0));
        assert!(flat.falls(0.0).is_empty());
    }

    #[test]
    fn still_water_stays_still() {
        // A bowl filled to a level: nothing moves, nothing is lost.
        let mut bed = Grid::new(Vec2::ZERO, 1.0, 20, 20, 0.0);
        for y in 0..20 {
            for x in 0..20 {
                bed.set(x, y, Vec2::new(x as f32 - 9.5, y as f32 - 9.5).length() * 0.2);
            }
        }
        let mut state = FlowState::new(&bed);
        state.fill_to(1.0);
        let volume = state.volume();
        let report = state.step(5.0, &FlowSettings::default(), &[], [Border::Closed; 4], 1000);
        assert!(report.change < 1e-4, "{}", report.change);
        assert!((state.volume() - volume).abs() < 1e-3 * volume);
        assert!(state.u.iter().chain(&state.v).all(|s| s.abs() < 1e-3));
    }

    #[test]
    fn a_floating_body_presses_the_water_down_without_losing_any() {
        let bed = Grid::new(Vec2::ZERO, 0.5, 60, 30, 0.0);
        let mut state = FlowState::new(&bed);
        state.fill_to(2.0);
        let volume = state.volume();
        let boat = [Modifier::Obstacle { center: Vec2::new(15.0, 7.25), half: Vec2::new(2.0, 1.0), angle: 0.3, head: 0.3, velocity: Vec2::ZERO }];
        for _ in 0..80 {
            state.step(0.1, &FlowSettings::default(), &boat, [Border::Closed; 4], 200);
        }
        assert!((state.volume() - volume).abs() < 1e-3 * volume, "{} {volume}", state.volume());
        // At rest, the surface under the body sits lower by about its head,
        // and the water it pushed away raised the rest a little.
        let under = state.sample(Vec2::new(15.0, 7.25)).unwrap().height;
        let away = state.sample(Vec2::new(3.0, 3.0)).unwrap().height;
        assert!((away - under - 0.3).abs() < 0.06, "under {under} away {away}");
    }

    #[test]
    fn a_moving_body_raises_a_bow_wave_and_leaves_foam() {
        let bed = Grid::new(Vec2::ZERO, 0.5, 80, 30, 0.0);
        let mut state = FlowState::new(&bed);
        state.fill_to(2.0);
        let settings = FlowSettings::default();
        let speed = 3.0;
        let mut x = 6.0;
        for _ in 0..60 {
            x += speed * 0.05;
            let boat = [Modifier::Obstacle { center: Vec2::new(x, 7.25), half: Vec2::new(1.5, 0.6), angle: 0.0, head: 0.25, velocity: Vec2::new(speed, 0.0) }];
            state.step(0.05, &settings, &boat, [Border::Closed; 4], 50);
        }
        // Ahead of the bow the water is piled up above the still level.
        let bow = state.sample(Vec2::new(x + 2.0, 7.25)).unwrap().height;
        assert!(bow > 2.0 + 0.01, "bow wave: {bow}");
        let foam: f32 = state.foam.iter().sum();
        assert!(foam > 0.5, "foam {foam}");
        assert!(state.depth.iter().all(|d| d.is_finite() && *d >= 0.0));
    }

    #[test]
    fn a_joined_edge_lets_the_river_in() {
        // A flat channel, dry, joined at -X to a river 1 m deep running at
        // 1 m/s, open at +X.
        let bed = Grid::new(Vec2::ZERO, 0.5, 60, 8, 0.0);
        let mut state = FlowState::new(&bed);
        let borders = [Border::Joined, Border::Open, Border::Closed, Border::Closed];
        let river = vec![EdgeSample { level: 1.0, velocity: Vec2::new(1.0, 0.0) }; 8];
        let edges: EdgeWater = [river, Vec::new(), Vec::new(), Vec::new()];
        for _ in 0..300 {
            state.step_joined(0.1, &FlowSettings::default(), &[], borders, Some(&edges), 200);
        }
        let middle = state.sample(Vec2::new(15.0, 1.75)).expect("water in the middle");
        assert!(middle.depth.unwrap_or(0.0) > 0.3, "{middle:?}");
        assert!(middle.velocity.x > 0.3, "{middle:?}");
        let edge = state.sample(Vec2::new(0.25, 1.75)).unwrap();
        assert!((edge.height - 1.0).abs() < 0.15, "level at the joined edge {}", edge.height);
        assert!(state.depth.iter().all(|d| d.is_finite() && *d >= 0.0));
    }

    #[test]
    fn a_joined_edge_absorbs_waves_a_wall_sends_back() {
        let run = |border: Border| -> f32 {
            let bed = Grid::new(Vec2::ZERO, 0.5, 80, 4, 0.0);
            let mut state = FlowState::new(&bed);
            state.fill_to(1.0);
            // A hump heading to +X.
            for y in 0..4 {
                for x in 50..60 {
                    let i = state.idx(x, y);
                    state.depth[i] += 0.2;
                }
            }
            let borders = [Border::Closed, border, Border::Closed, Border::Closed];
            let sea = vec![EdgeSample { level: 1.0, velocity: Vec2::ZERO }; 4];
            let edges: EdgeWater = [Vec::new(), sea, Vec::new(), Vec::new()];
            // The half heading to +X meets the edge after about 4 s (waves
            // run at √(g·1) ≈ 3.1 m/s); by 6 s a wall has sent it back.
            for _ in 0..60 {
                state.step_joined(0.1, &FlowSettings::default(), &[], borders, Some(&edges), 200);
            }
            // How far the whole surface is from rest.
            (0..80).map(|x| (state.depth[state.idx(x, 2)] - 1.0).abs()).sum::<f32>()
        };
        let wall = run(Border::Closed);
        let joined = run(Border::Joined);
        // The half heading left is in both; the other half is gone.
        assert!(joined < wall * 0.75, "joined {joined} wall {wall}");
    }

    #[test]
    fn a_dam_break_keeps_the_water_and_spreads_it() {
        let bed = Grid::new(Vec2::ZERO, 0.5, 40, 6, 0.0);
        let mut state = FlowState::new(&bed);
        for y in 0..6 {
            for x in 0..10 {
                let i = state.idx(x, y);
                state.depth[i] = 2.0;
            }
        }
        let volume = state.volume();
        for _ in 0..40 {
            state.step(0.1, &FlowSettings::default(), &[], [Border::Closed; 4], 200);
        }
        assert!((state.volume() - volume).abs() < 1e-3 * volume, "{} {volume}", state.volume());
        assert!(state.depth.iter().all(|d| *d >= 0.0));
        // The water reached the far half.
        let far: f32 = (0..6).map(|y| state.depth[state.idx(30, y)]).sum();
        assert!(far > 0.1, "{far}");
    }

    #[test]
    fn a_river_runs_downhill_and_leaves_at_an_open_end() {
        let bed = channel(60, 7, 0.05);
        let mut state = FlowState::new(&bed);
        let settings = FlowSettings::default();
        let source = [Modifier::Source { center: Vec2::new(2.0, 3.0), radius: 1.5, rate: 2.0, velocity: Vec2::new(1.0, 0.0) }];
        let borders = [Border::Closed, Border::Open, Border::Closed, Border::Closed];
        let seconds = state.settle(&settings, &source, borders, 0.002, 300.0);
        assert!(seconds < 300.0, "the river did not settle");
        let mid = state.sample(Vec2::new(30.0, 3.0)).expect("water in the middle of the channel");
        assert!(mid.velocity.x > 0.3, "{:?}", mid.velocity);
        assert!(mid.velocity.y.abs() < mid.velocity.x * 0.3);
        // Settled: what comes in goes out, so the volume stays put.
        let volume = state.volume();
        state.step(10.0, &settings, &source, borders, 1000);
        assert!((state.volume() - volume).abs() < 0.05 * volume, "{} {volume}", state.volume());
    }

    #[test]
    fn a_stream_keeps_going_into_a_lake() {
        // Inertia: a jet into still water goes on in its direction instead of
        // spreading as much sideways.
        let bed = Grid::new(Vec2::ZERO, 1.0, 50, 31, 0.0);
        let mut state = FlowState::new(&bed);
        state.fill_to(1.0);
        let jet = [Modifier::Source { center: Vec2::new(2.0, 15.0), radius: 1.0, rate: 3.0, velocity: Vec2::new(3.0, 0.0) }];
        for _ in 0..40 {
            state.step(0.1, &FlowSettings::default(), &jet, [Border::Closed, Border::Open, Border::Closed, Border::Closed], 200);
        }
        let ahead = state.sample(Vec2::new(12.0, 15.0)).unwrap().velocity.x;
        let side = state.sample(Vec2::new(2.0, 25.0)).unwrap().velocity.length();
        assert!(ahead > 0.2 && ahead > side * 3.0, "{ahead} {side}");
    }

    #[test]
    fn the_result_does_not_depend_on_threads() {
        let bed = channel(30, 9, 0.1);
        let run = |threads: usize| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            pool.install(|| {
                let mut state = FlowState::new(&bed);
                let source = [Modifier::Source { center: Vec2::new(1.0, 4.0), radius: 1.0, rate: 1.0, velocity: Vec2::ZERO }];
                for _ in 0..20 {
                    state.step(0.1, &FlowSettings::default(), &source, [Border::Closed, Border::Open, Border::Closed, Border::Closed], 100);
                }
                state
            })
        };
        assert_eq!(run(1), run(4));
    }

    #[test]
    fn oxflow_round_trips() {
        let bed = channel(9, 5, 0.1);
        let mut state = FlowState::new(&bed);
        state.fill_to(9.5);
        state.u[3] = 1.25;
        state.foam[7] = 0.5;
        state.time = 12.5;
        let settings = FlowSettings { roughness: 0.05, ..Default::default() };
        let mut bytes = Vec::new();
        state.write(&settings, &mut bytes).unwrap();
        let (read, read_settings) = FlowState::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(read, state);
        assert_eq!(read_settings, settings);
        assert!(FlowState::read(&mut &b"OXFLOW99...."[..]).is_err());
    }
}
