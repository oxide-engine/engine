//! Wakes (`docs/water.md`, *Bodies in the flow*): the waves that floating
//! bodies make on Surface water, on a grid that follows the camera, added to
//! the waves of the bodies. The scheme is Crest's "dynamic waves"
//! (wave-harmonic/crest, MIT):
//!
//! - the wave equation, integrated with symplectic Euler: the vertical
//!   velocity of each cell takes `c²/h² · (sum of the four neighbours − 4 ·
//!   itself)`, is damped, and moves the height; `c` is the speed of a wave
//!   two cells long, clamped by the Courant number so the step stays stable;
//! - land reflects: a cell without water stays at rest;
//! - the edges of the grid are feathered, so waves leave it without
//!   bouncing back;
//! - a body pushes on the water as a sphere: by its vertical speed where it
//!   is, and by its horizontal speed around its rim (Crest's
//!   `f(a, x) = a x / (1 + (a x)⁶)` falloffs), weighted by how deep it sits.
//!
//! The grid also carries foam: bodies moving through the water churn it up,
//! and it fades. Steps are fixed (60 per second by default) and the grid
//! only moves by whole blocks of cells, so the result does not depend on the
//! frame rate.

use glam::{IVec2, Vec2, Vec3};

use crate::GRAVITY;

/// Cells of the land mask per side of a block: the grid moves by blocks.
pub const BLOCK: i32 = 4;
/// Highest a wake gets, metres.
pub const MAX_HEIGHT: f32 = 1.5;
/// Fastest the surface of a wake moves up or down, m/s.
pub const MAX_SPEED: f32 = 8.0;
/// Faster than this a body jumped (it was moved by hand or teleported): it
/// does not push, as Crest's 500 km/h.
pub const TELEPORT_SPEED: f32 = 139.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeSettings {
    /// Cells per side (a multiple of [`BLOCK`]).
    pub cells: usize,
    /// Side of a cell, metres.
    pub cell: f32,
    /// Steps per second.
    pub frequency: f32,
    /// How fast the waves die, per second.
    pub damping: f32,
    /// Courant number: the fastest wave crosses this share of a cell per step.
    pub courant: f32,
    /// How fast the foam fades, per second.
    pub foam_fade: f32,
}

impl Default for WakeSettings {
    fn default() -> Self {
        // 64 m around the camera at 25 cm, as Crest's defaults.
        Self { cells: 256, cell: 0.25, frequency: 60.0, damping: 0.05, courant: 0.7, foam_fade: 0.8 }
    }
}

/// A body pushing on the water, for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeSource {
    /// Centre of the sphere, world.
    pub center: Vec3,
    pub radius: f32,
    /// Velocity of the body relative to the water there.
    pub velocity: Vec3,
    /// Height of the water surface at the centre.
    pub surface: f32,
    /// Multiplies the push (1 as Crest's default).
    pub weight: f32,
}

/// The wave and foam grid around the camera.
#[derive(Clone, Debug)]
pub struct WakeGrid {
    pub settings: WakeSettings,
    /// Cell coordinates of the first cell (a multiple of [`BLOCK`]).
    origin: IVec2,
    height: Vec<f32>,
    velocity: Vec<f32>,
    foam: Vec<f32>,
    /// Water depth per block, NaN while unknown; at or below 0: land.
    depth: Vec<f32>,
    /// Time not stepped yet.
    pending: f32,
    /// Something moved since the grid was last at rest.
    active: bool,
}

impl WakeGrid {
    pub fn new(settings: WakeSettings) -> Self {
        let cells = settings.cells.max(BLOCK as usize * 2) / BLOCK as usize * BLOCK as usize;
        let settings = WakeSettings { cells, ..settings };
        let blocks = cells / BLOCK as usize;
        Self {
            settings,
            origin: IVec2::ZERO,
            height: vec![0.0; cells * cells],
            velocity: vec![0.0; cells * cells],
            foam: vec![0.0; cells * cells],
            depth: vec![f32::NAN; blocks * blocks],
            pending: 0.0,
            active: false,
        }
    }

    pub fn cells(&self) -> usize {
        self.settings.cells
    }

    fn blocks(&self) -> usize {
        self.settings.cells / BLOCK as usize
    }

    /// World ground position of the grid's corner.
    pub fn corner(&self) -> Vec2 {
        self.origin.as_vec2() * self.settings.cell
    }

    /// Side of the grid, metres.
    pub fn extent(&self) -> f32 {
        self.settings.cells as f32 * self.settings.cell
    }

    /// Heights and foam, row by row.
    pub fn height(&self) -> &[f32] {
        &self.height
    }

    pub fn foam(&self) -> &[f32] {
        &self.foam
    }

    /// Whether any wave or foam is left (nothing to draw or to step when not).
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Follows `center`: the grid moves by whole blocks, the water in the
    /// part that stays keeps its waves, the new part starts at rest.
    pub fn recenter(&mut self, center: Vec2) {
        let n = self.settings.cells as i32;
        let wanted = (center / self.settings.cell).floor().as_ivec2() - IVec2::splat(n / 2);
        let wanted = IVec2::new(wanted.x.div_euclid(BLOCK) * BLOCK, wanted.y.div_euclid(BLOCK) * BLOCK);
        let shift = wanted - self.origin;
        if shift == IVec2::ZERO {
            return;
        }
        self.origin = wanted;
        shift_field(&mut self.height, n, shift, 0.0);
        shift_field(&mut self.velocity, n, shift, 0.0);
        shift_field(&mut self.foam, n, shift, 0.0);
        shift_field(&mut self.depth, n / BLOCK, shift / BLOCK, f32::NAN);
    }

    /// Blocks whose water depth is not known yet: their index and the world
    /// ground position of their centre. The caller measures them and gives
    /// them back with [`WakeGrid::set_depth`].
    pub fn unknown_depths(&self) -> Vec<(usize, Vec2)> {
        let blocks = self.blocks();
        let size = self.settings.cell * BLOCK as f32;
        let corner = self.corner();
        self.depth
            .iter()
            .enumerate()
            .filter(|(_, d)| d.is_nan())
            .map(|(i, _)| (i, corner + (Vec2::new((i % blocks) as f32, (i / blocks) as f32) + 0.5) * size))
            .collect()
    }

    /// The water depth of a block (at or below 0: land, which reflects).
    pub fn set_depth(&mut self, block: usize, depth: f32) {
        if let Some(d) = self.depth.get_mut(block) {
            *d = depth;
        }
    }

    /// Forgets the depths (the bed changed).
    pub fn forget_depths(&mut self) {
        self.depth.fill(f32::NAN);
    }

    /// Forgets the depths under a part of the ground, in world metres.
    pub fn forget_depths_in(&mut self, min: Vec2, max: Vec2) {
        let blocks = self.blocks() as i32;
        let size = self.settings.cell * BLOCK as f32;
        let from = ((min - self.corner()) / size).floor().as_ivec2().max(IVec2::ZERO);
        let to = ((max - self.corner()) / size).floor().as_ivec2().min(IVec2::splat(blocks - 1));
        for y in from.y..=to.y {
            for x in from.x..=to.x {
                self.depth[(y * blocks + x) as usize] = f32::NAN;
            }
        }
    }

    fn depth_of_cell(&self, x: usize, y: usize) -> f32 {
        let blocks = self.blocks();
        let d = self.depth[(y / BLOCK as usize) * blocks + x / BLOCK as usize];
        // Unknown: open water.
        if d.is_nan() { 1000.0 } else { d }
    }

    /// Runs the fixed steps that fit in `dt` (at most four per call, so a
    /// hitch does not stall the frame), with the sources pushing at each.
    pub fn advance(&mut self, dt: f32, sources: &[WakeSource]) -> u32 {
        self.pending = (self.pending + dt.max(0.0)).min(4.0 / self.settings.frequency);
        let h = 1.0 / self.settings.frequency.max(1.0);
        let mut steps = 0;
        while self.pending >= h {
            self.pending -= h;
            if !sources.is_empty() {
                for source in sources {
                    self.push(source, h);
                }
                self.active = true;
            }
            if self.active {
                self.step(h);
            }
            steps += 1;
        }
        steps
    }

    /// One step of `h` seconds.
    pub fn step(&mut self, h: f32) {
        let n = self.settings.cells;
        let cell = self.settings.cell;
        let wavelength = 2.0 * cell;
        let speed = (wavelength * GRAVITY / std::f32::consts::TAU).sqrt().min(self.settings.courant * cell / h);
        let k = h * speed * speed / (cell * cell);
        let keep = 1.0 - (self.settings.damping * h).min(1.0);
        let edge = (n as f32 * 0.1).max(1.0);
        let mut energy = 0.0f32;
        // Velocities from the old heights...
        for y in 0..n {
            for x in 0..n {
                let i = y * n + x;
                let depth = self.depth_of_cell(x, y);
                if depth <= 0.0 {
                    self.velocity[i] = 0.0;
                    continue;
                }
                let at = |xx: usize, yy: usize| self.height[yy * n + xx];
                let here = self.height[i];
                // Outside the grid: the water at rest.
                let left = if x > 0 { at(x - 1, y) } else { 0.0 };
                let right = if x + 1 < n { at(x + 1, y) } else { 0.0 };
                let down = if y > 0 { at(x, y - 1) } else { 0.0 };
                let up = if y + 1 < n { at(x, y + 1) } else { 0.0 };
                let to_edge = x.min(y).min(n - 1 - x).min(n - 1 - y) as f32;
                let feather = 0.95 + 0.05 * (to_edge / edge).min(1.0);
                self.velocity[i] = (self.velocity[i] + k * (left + right + down + up - 4.0 * here)) * keep * feather;
            }
        }
        // ...then the heights from the new velocities.
        for y in 0..n {
            for x in 0..n {
                let i = y * n + x;
                let depth = self.depth_of_cell(x, y);
                if depth <= 0.0 {
                    self.height[i] = 0.0;
                    continue;
                }
                let to_edge = x.min(y).min(n - 1 - x).min(n - 1 - y) as f32;
                let feather = 0.95 + 0.05 * (to_edge / edge).min(1.0);
                // Very shallow water calms the short waves (Crest).
                let shallow = 1.0 - (1.0 - (2.0 * depth / wavelength).clamp(0.0, 1.0)) * h * 2.0;
                self.height[i] = (self.height[i] + h * self.velocity[i]) * feather * shallow;
                // As Crest: nothing that is not a number survives, and no
                // wake grows past what a body could make.
                if !self.height[i].is_finite() || !self.velocity[i].is_finite() {
                    self.height[i] = 0.0;
                    self.velocity[i] = 0.0;
                }
                self.height[i] = self.height[i].clamp(-MAX_HEIGHT, MAX_HEIGHT);
                self.velocity[i] = self.velocity[i].clamp(-MAX_SPEED, MAX_SPEED);
                energy += self.height[i].abs() + self.velocity[i].abs() * h;
            }
        }
        let fade = (1.0 - self.settings.foam_fade * h).max(0.0);
        let mut foam = 0.0f32;
        for f in &mut self.foam {
            *f *= fade;
            foam += *f;
        }
        // At rest again: nothing to step or draw until something pushes.
        self.active = energy > 1e-3 || foam > 1e-2;
        if !self.active {
            self.height.fill(0.0);
            self.velocity.fill(0.0);
            self.foam.fill(0.0);
        }
    }

    /// A body pushing on the water for `h` seconds (Crest's sphere
    /// interaction).
    pub fn push(&mut self, source: &WakeSource, h: f32) {
        let r = source.radius.max(0.05);
        // Submerged: strongest with the centre at the surface; a sphere high
        // above or deep below barely moves the surface.
        let depth = source.surface - source.center.z;
        let weight = if depth >= 0.0 { (-(0.5 * depth / r).powi(2)).exp() } else { (1.0 - (-depth / r).clamp(0.0, 1.0)).sqrt() } * source.weight.max(0.0);
        if weight <= 1e-4 {
            return;
        }
        // At most 100 km/h, as Crest.
        let velocity = source.velocity.clamp_length_max(27.8);
        let n = self.settings.cells as i32;
        let cell = self.settings.cell;
        let min_wavelength = 4.0 * cell;
        let falloff = |a: f32, x: f32| {
            let ax = a * x;
            ax / (1.0 + ax.powi(6))
        };
        let reach = 4.0 * r;
        let corner = self.corner();
        let local = (source.center.truncate() - corner) / cell;
        let span = (reach / cell).ceil() as i32 + 1;
        let (cx, cy) = (local.x.floor() as i32, local.y.floor() as i32);
        let horizontal_speed = velocity.truncate().length();
        for y in (cy - span).max(0)..(cy + span + 1).min(n) {
            for x in (cx - span).max(0)..(cx + span + 1).min(n) {
                let i = y as usize * n as usize + x as usize;
                if self.depth_of_cell(x as usize, y as usize) <= 0.0 {
                    continue;
                }
                let p = corner + (Vec2::new(x as f32, y as f32) + 0.5) * cell;
                let offset = p - source.center.truncate();
                let distance = offset.length();
                if distance > reach {
                    continue;
                }
                let signed = distance - r;
                let normal = if distance > 1e-5 { offset / distance } else { Vec2::ZERO };
                let mut push = -velocity.z * 0.5 * falloff(1.67 / min_wavelength, signed);
                if signed > 0.0 || signed < -r * 0.109 {
                    let inner = if signed < 0.0 { 1.55 } else { 1.0 };
                    push += signed.signum() * normal.dot(velocity.truncate()) * falloff(1.43 / min_wavelength, signed.abs()) * inner;
                }
                let acceleration = weight * 3.75 * push * 0.2 / min_wavelength;
                self.velocity[i] += acceleration * h;
                // The body churns the water white where it cuts through.
                if signed < 0.5 * r {
                    self.foam[i] = (self.foam[i] + h * 1.2 * horizontal_speed * weight).min(1.0);
                }
            }
        }
    }

    /// Height of the wakes at a world ground point (0 off the grid).
    pub fn height_at(&self, point: Vec2) -> f32 {
        sample(&self.height, self.settings.cells, (point - self.corner()) / self.settings.cell - Vec2::splat(0.5))
    }

    pub fn foam_at(&self, point: Vec2) -> f32 {
        sample(&self.foam, self.settings.cells, (point - self.corner()) / self.settings.cell - Vec2::splat(0.5))
    }
}

/// Bilinear, 0 outside.
fn sample(field: &[f32], n: usize, p: Vec2) -> f32 {
    let max = (n - 1) as f32;
    if p.x < 0.0 || p.y < 0.0 || p.x > max || p.y > max {
        return 0.0;
    }
    let (x0, y0) = (p.x.floor() as usize, p.y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(n - 1), (y0 + 1).min(n - 1));
    let (fx, fy) = (p.x - x0 as f32, p.y - y0 as f32);
    let a = field[y0 * n + x0] * (1.0 - fx) + field[y0 * n + x1] * fx;
    let b = field[y1 * n + x0] * (1.0 - fx) + field[y1 * n + x1] * fx;
    a * (1.0 - fy) + b * fy
}

/// Moves a square field by `shift` cells (the grid's origin moved by
/// `shift`): what stays in it keeps its place in the world.
fn shift_field(field: &mut [f32], n: i32, shift: IVec2, fill: f32) {
    let old = field.to_vec();
    for y in 0..n {
        for x in 0..n {
            let from = IVec2::new(x, y) + shift;
            field[(y * n + x) as usize] = if from.x >= 0 && from.y >= 0 && from.x < n && from.y < n { old[(from.y * n + from.x) as usize] } else { fill };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> WakeGrid {
        WakeGrid::new(WakeSettings { cells: 64, ..WakeSettings::default() })
    }

    fn total(grid: &WakeGrid) -> f32 {
        grid.height.iter().map(|h| h * h).sum::<f32>()
    }

    #[test]
    fn still_water_stays_still() {
        let mut grid = small();
        for _ in 0..100 {
            grid.step(1.0 / 60.0);
        }
        assert!(grid.height.iter().all(|h| *h == 0.0));
        assert!(!grid.is_active());
    }

    #[test]
    fn a_drop_spreads_and_dies_without_blowing_up() {
        let mut grid = small();
        let n = grid.cells();
        // A smooth bump, 1 m wide.
        for y in 0..n {
            for x in 0..n {
                let d2 = ((x as f32 - 32.0).powi(2) + (y as f32 - 32.0).powi(2)) / 4.0f32.powi(2);
                grid.height[y * n + x] = 0.2 * (-d2).exp();
            }
        }
        grid.active = true;
        let start = total(&grid);
        let mut seen_away = 0.0f32;
        for _ in 0..1200 {
            grid.step(1.0 / 60.0);
            assert!(grid.height.iter().all(|h| h.is_finite() && h.abs() < 0.5));
            seen_away = seen_away.max(grid.height[32 * n + 46].abs());
        }
        assert!(seen_away > 1e-3, "the ring reached 3.5 m away: {seen_away}");
        // Damping alone leaves e^(-2 · 0.05 · 20) ≈ 13 % of the energy; the
        // feathered edges take more.
        assert!(total(&grid) < 0.15 * start, "{} of {start}", total(&grid));
    }

    #[test]
    fn a_body_pushing_in_place_cannot_build_a_mound() {
        // A body that keeps pushing on one spot (a stale velocity, a stuck
        // body): the wake stays within what a body could make.
        let mut grid = small();
        grid.recenter(Vec2::ZERO);
        let stuck = WakeSource { center: Vec3::ZERO, radius: 1.0, velocity: Vec3::new(0.0, 0.0, -27.8), surface: 0.0, weight: 5.0 };
        for _ in 0..3600 {
            grid.advance(1.0 / 60.0, &[stuck]);
        }
        assert!(grid.height.iter().all(|h| h.is_finite() && h.abs() <= MAX_HEIGHT));
        // A body at rest pushes nothing at all.
        let mut calm = small();
        calm.advance(1.0, &[WakeSource { velocity: Vec3::ZERO, ..stuck }]);
        assert!(calm.height.iter().all(|h| *h == 0.0));
    }

    #[test]
    fn only_the_depths_under_a_change_are_forgotten() {
        let mut grid = small();
        grid.recenter(Vec2::ZERO);
        let all = grid.unknown_depths();
        for (block, _) in &all {
            grid.set_depth(*block, 5.0);
        }
        let size = grid.settings.cell * BLOCK as f32;
        grid.forget_depths_in(Vec2::splat(-0.1 * size), Vec2::splat(0.1 * size));
        let unknown = grid.unknown_depths();
        assert!((1..=4).contains(&unknown.len()) && unknown.iter().all(|(_, at)| at.length() < size), "{unknown:?}");
        grid.forget_depths_in(Vec2::splat(1e5), Vec2::splat(2e5));
        assert_eq!(grid.unknown_depths().len(), unknown.len());
        grid.forget_depths_in(Vec2::splat(-1e5), Vec2::splat(1e5));
        assert_eq!(grid.unknown_depths().len(), all.len());
    }

    #[test]
    fn land_stays_dry() {
        let mut grid = small();
        let blocks = grid.blocks();
        for b in 0..blocks * blocks {
            // Land on the right half.
            grid.set_depth(b, if b % blocks >= blocks / 2 { -1.0 } else { 5.0 });
        }
        let n = grid.cells();
        grid.height[32 * n + 20] = 0.5;
        grid.active = true;
        for _ in 0..300 {
            grid.step(1.0 / 60.0);
            for y in 0..n {
                for x in n / 2..n {
                    assert_eq!(grid.height[y * n + x], 0.0);
                }
            }
        }
    }

    #[test]
    fn moving_the_grid_keeps_the_waves_in_place() {
        let mut grid = small();
        grid.recenter(Vec2::ZERO);
        let n = grid.cells();
        let local = ((Vec2::new(1.1, -2.3) - grid.corner()) / grid.settings.cell).floor().as_ivec2();
        grid.height[(local.y as usize) * n + local.x as usize] = 0.25;
        let world = grid.corner() + (local.as_vec2() + 0.5) * grid.settings.cell;
        assert_eq!(grid.height_at(world), 0.25);
        let before = grid.corner();
        grid.recenter(Vec2::new(3.0, 2.0));
        assert_ne!(grid.corner(), before, "the grid moved");
        assert_eq!(grid.height_at(world), 0.25);
        // The depths of the blocks that came in are unknown.
        assert!(!grid.unknown_depths().is_empty());
    }

    #[test]
    fn a_moving_body_leaves_a_wake_behind() {
        let mut grid = small();
        grid.recenter(Vec2::ZERO);
        let mut center = Vec3::new(-5.0, 0.0, 0.0);
        let velocity = Vec3::new(4.0, 0.0, 0.0);
        for _ in 0..120 {
            center += velocity / 60.0;
            grid.advance(1.0 / 60.0, &[WakeSource { center, radius: 0.8, velocity, surface: 0.0, weight: 1.0 }]);
        }
        // After 2 s the body is at x = 3: waves behind it, calm well ahead.
        let behind: f32 = (0..20).map(|i| grid.height_at(Vec2::new(-1.0 + i as f32 * 0.1, 1.5)).abs()).sum();
        let ahead: f32 = (0..20).map(|i| grid.height_at(Vec2::new(6.0 + i as f32 * 0.1, 1.5)).abs()).sum();
        assert!(behind > ahead * 4.0 && behind > 1e-3, "behind {behind} ahead {ahead}");
        assert!(grid.foam_at(Vec2::new(2.0, 0.0)) > 0.05, "white where it cut through");
    }
}
