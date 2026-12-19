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
}

/// Borders in the order -X, +X, -Y, +Y.
pub type Borders = [Border; 4];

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
}

impl Modifier {
    fn circle(&self) -> (Vec2, f32) {
        match *self {
            Modifier::Source { center, radius, .. }
            | Modifier::Drain { center, radius, .. }
            | Modifier::Level { center, radius, .. }
            | Modifier::Force { center, radius, .. } => (center, radius.max(0.0)),
        }
    }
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
        let depth = self.sample_cells(&self.depth, p);
        if depth <= DRY {
            return None;
        }
        let bed = self.sample_cells(&self.bed, p);
        let surface = |q: Vec2| self.sample_cells(&self.depth, q) + self.sample_cells(&self.bed, q);
        let e = 0.5;
        let gradient = Vec2::new(surface(p + Vec2::X * e) - surface(p - Vec2::X * e), surface(p + Vec2::Y * e) - surface(p - Vec2::Y * e))
            / (2.0 * e * self.cell);
        // Faces: u at (x - 0.5, y), v at (x, y - 0.5) in cell coordinates.
        let u = sample_field(&self.u, self.width + 1, self.height, p + Vec2::new(0.5, 0.0));
        let v = sample_field(&self.v, self.width, self.height + 1, p + Vec2::new(0.0, 0.5));
        Some(WaterSample {
            height: bed + depth,
            normal: Vec3::new(-gradient.x, -gradient.y, 1.0).normalize(),
            velocity: Vec3::new(u, v, 0.0),
            depth: Some(depth),
            deterministic: true,
        })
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
            self.substep(h, settings, modifiers, borders);
            left -= h;
            report.substeps += 1;
        }
        report.change = before.iter().zip(&self.depth).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) / dt;
        report.volume = self.volume();
        report
    }

    /// One sub-step of `dt` seconds.
    pub fn substep(&mut self, dt: f32, settings: &FlowSettings, modifiers: &[Modifier], borders: Borders) {
        self.advect_velocity(dt);
        self.integrate_depth(dt, borders);
        self.accelerate(dt, settings, borders);
        self.apply_modifiers(dt, modifiers);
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
        // Flux through each face (depth taken upstream), m²/s.
        let flux_u = |x: usize, y: usize| -> f32 {
            let s = u[y * (w + 1) + x];
            if x == 0 {
                return if open(0) && s < 0.0 { s * depth[y * w] } else { 0.0 };
            }
            if x == w {
                return if open(1) && s > 0.0 { s * depth[y * w + w - 1] } else { 0.0 };
            }
            s * if s > 0.0 { depth[y * w + x - 1] } else { depth[y * w + x] }
        };
        let flux_v = |x: usize, y: usize| -> f32 {
            let s = v[y * w + x];
            if y == 0 {
                return if open(2) && s < 0.0 { s * depth[x] } else { 0.0 };
            }
            if y == h {
                return if open(3) && s > 0.0 { s * depth[(h - 1) * w + x] } else { 0.0 };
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

    fn accelerate(&mut self, dt: f32, settings: &FlowSettings, borders: Borders) {
        let (w, h) = (self.width, self.height);
        let g = GRAVITY * dt / self.cell;
        let max = settings.max_speed.min(0.5 * self.cell / dt.max(1e-6)).max(0.0);
        let n2 = settings.roughness.max(0.0).powi(2);
        let depth = &self.depth;
        let bed = &self.bed;
        let surface = |i: usize| depth[i] + bed[i];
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
        self.u.par_chunks_mut(w + 1).with_min_len(rows_per_job(w + 1)).enumerate().for_each(|(y, row)| {
            for (x, s) in row.iter_mut().enumerate() {
                *s = if x == 0 {
                    // Open: the water keeps the speed it had leaving.
                    if open(0) { s.min(0.0).max(-max) } else { 0.0 }
                } else if x == w {
                    if open(1) { s.max(0.0).min(max) } else { 0.0 }
                } else {
                    face(*s, y * w + x - 1, y * w + x)
                };
            }
        });
        self.v.par_chunks_mut(w).with_min_len(rows_per_job(w)).enumerate().for_each(|(y, row)| {
            for (x, s) in row.iter_mut().enumerate() {
                *s = if y == 0 {
                    if open(2) { s.min(0.0).max(-max) } else { 0.0 }
                } else if y == h {
                    if open(3) { s.max(0.0).min(max) } else { 0.0 }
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
