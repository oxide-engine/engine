//! The levels of a virtual shadow map and the addresses of their pages.
//!
//! No GPU here: where a point of the world falls in each level, which pages a level holds
//! around a camera, and the numbers the shaders get to find the same places. See
//! `docs/virtual-shadow-maps.md`.
//!
//! A level is a square shadow map of the sun, [`LEVEL_TEXELS`] wide, cut in pages of [`PAGE`]
//! texels; each level has texels twice as large as the one before. A page has an absolute
//! address: page `(x, y)` of a level is the same square of the world for as long as the sun
//! does not turn, wherever the camera goes. What follows the camera is the **window** of a
//! level, the [`LEVEL_PAGES`] x [`LEVEL_PAGES`] pages around it that may have memory.
//!
//! The shaders take positions from an **anchor**, a point in whole metres near the camera:
//! the finest level has texels of a third of a millimetre, less than a `f32` tells apart a
//! kilometre from the origin. Here the same sums are done in `f64`, and what the shaders get
//! is rounded once ([`Levels`]), so that whoever draws a page and whoever reads it use the
//! same numbers.

use bevy::math::{DVec2, DVec3, IVec2, IVec3, Mat3, Mat4, Quat, Vec2, Vec3, Vec4};

/// Texels along the side of a page.
pub const PAGE: u32 = 128;
/// Pages along the side of the window of a level.
pub const LEVEL_PAGES: u32 = 128;
/// Texels along the side of a level.
pub const LEVEL_TEXELS: u32 = PAGE * LEVEL_PAGES;
/// How many levels there are.
pub const LEVELS: usize = 16;
/// The number of the first level: the texel of level `n` is `2^(n - 11)` cm.
pub const FIRST_LEVEL: i32 = 6;
/// The largest number a texel of the parameters holds: 24 bits, what a 32-bit float keeps whole.
pub const CODE: u32 = 1 << 24;
/// Added to a whole number that may be negative, to make a code of it.
pub const CODE_ZERO: i32 = 1 << 23;
/// The anchor is at a multiple of this many metres.
const ANCHOR_STEP: f64 = 64.0;
/// How far from its anchor the camera goes before the anchor follows, in metres per axis.
const ANCHOR_REACH: f64 = 96.0;
/// A level tells depths apart over this many of its texels each way from its middle.
const DEPTH_TEXELS: f64 = 524_288.0;

/// Metres along the side of a texel of a level.
pub fn texel(level: usize) -> f64 {
    0.01 * 2f64.powi(FIRST_LEVEL + level as i32 - 11)
}

/// Metres along the side of a page of a level.
pub fn page(level: usize) -> f64 {
    texel(level) * PAGE as f64
}

/// Metres a level tells depths apart over, each way from its middle.
pub fn depth_reach(level: usize) -> f64 {
    texel(level) * DEPTH_TEXELS
}

/// The level whose texels are about as large as `footprint`, the size in metres of a screen
/// pixel at `distance` from the camera: a texel between half a pixel and one, with `bias` 0.
/// Never a level whose window would not reach that far. The same sums as `vsm_level_of` in the
/// shaders.
pub fn level_of(footprint: f32, distance: f32, bias: f32) -> usize {
    let first = texel(0) as f32;
    let wanted = ((footprint / first).max(1e-6).log2() + bias).floor();
    // The window ends 64 pages from the page of the camera: a margin of eight pages.
    let reach = (distance / (first * (PAGE * (LEVEL_PAGES / 2 - 8)) as f32)).max(1e-6).log2().ceil();
    wanted.max(reach).clamp(0.0, (LEVELS - 1) as f32) as usize
}

/// The first level whose texels are not finer than `finest` metres.
pub fn level_not_finer(finest: f32) -> usize {
    (0..LEVELS).take_while(|level| (texel(*level) as f32) < finest * 0.99).count().min(LEVELS - 1)
}

/// The axes of the light, rounded to what the parameters hold: `x` and `y` across the light,
/// `z` towards it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axes {
    pub codes: [u32; 9],
}

impl Axes {
    /// Of a light with this rotation (a light looks along its local -Z).
    pub fn new(light: Quat) -> Self {
        let world_from_light = Mat3::from_quat(light.normalize());
        Self::of([world_from_light.x_axis, world_from_light.y_axis, world_from_light.z_axis])
    }

    /// The axes of a frame before, turned as little as it takes to look `towards` the light
    /// now. A light is its direction: how it is turned around it (a sun that goes with the
    /// time of day spins around its own direction faster than it crosses the sky) is nothing
    /// to a shadow, and would count as turning. None: the direction is another altogether.
    pub fn carried(&self, towards: Vec3) -> Option<Self> {
        let z = towards.normalize();
        // The same direction, to the last digit the codes hold or the one before: a
        // rotation written another way is not another light.
        let code = |value: f32| ((f64::from(value) + 1.0) * f64::from(CODE_ZERO)).round().clamp(0.0, f64::from(CODE)) as u32;
        if z.to_array().map(code).iter().zip(&self.codes[6..]).all(|(now, before)| now.abs_diff(*before) <= 1) {
            return Some(*self);
        }
        let x = self.row(0) - z * self.row(0).dot(z);
        (x.length() > 0.5).then(|| {
            let x = x.normalize();
            Self::of([x, z.cross(x), z])
        })
    }

    fn of(rows: [Vec3; 3]) -> Self {
        let mut codes = [0; 9];
        for (row, axis) in rows.iter().enumerate() {
            for (column, value) in axis.to_array().iter().enumerate() {
                codes[row * 3 + column] = ((f64::from(*value) + 1.0) * f64::from(CODE_ZERO)).round().clamp(0.0, f64::from(CODE)) as u32;
            }
        }
        Self { codes }
    }

    /// One axis, as the shaders decode it.
    pub fn row(&self, row: usize) -> Vec3 {
        let value = |code: u32| code as f32 / CODE_ZERO as f32 - 1.0;
        Vec3::new(value(self.codes[row * 3]), value(self.codes[row * 3 + 1]), value(self.codes[row * 3 + 2]))
    }

    /// A point of the world along the axes of the light, in metres.
    pub fn light(&self, world: DVec3) -> DVec3 {
        DVec3::new(self.row(0).as_dvec3().dot(world), self.row(1).as_dvec3().dot(world), self.row(2).as_dvec3().dot(world))
    }

    /// The direction towards the light.
    pub fn towards(&self) -> Vec3 {
        self.row(2).normalize()
    }
}

/// One level in a frame, as the shaders get it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    /// The page the anchor is in.
    pub anchor_page: IVec2,
    /// The first page of the window.
    pub window: IVec2,
    /// Where the anchor is in its page, as a share of the page: a code.
    pub offset: [u32; 2],
    /// The depth of the anchor: a code.
    pub depth: u32,
    /// Changes when the depths of the level are measured from another place: what was drawn
    /// before is of no use.
    pub epoch: u32,
}

impl Level {
    /// Where the anchor is in its page, in metres.
    pub fn offset_metres(&self, level: usize) -> Vec2 {
        Vec2::new(self.offset[0] as f32, self.offset[1] as f32) * (page(level) as f32 / CODE as f32)
    }

    /// The depth of the anchor, between 0 and 1.
    pub fn depth_of_anchor(&self) -> f32 {
        self.depth as f32 / CODE as f32
    }
}

/// The depth a metre towards the light adds in a level.
pub fn depth_per_metre(level: usize) -> f32 {
    (0.5 / depth_reach(level)) as f32
}

/// The levels of a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Levels {
    pub axes: Axes,
    /// In whole metres.
    pub anchor: IVec3,
    pub levels: [Level; LEVELS],
    /// Changes when the sun jumps: nothing drawn before is of any use.
    pub light_epoch: u32,
    /// By how much the light turned since the frame before, in radians, when it turned a
    /// little: around the camera, and the pages stay ([`Clipmap`]).
    pub turn: f32,
}

impl Levels {
    /// Where a point of the world is in a level: its page, and the texel in the page.
    pub fn place(&self, level: usize, world: Vec3) -> (IVec2, Vec2) {
        let texels = self.texels(level, world);
        let relative = (texels / PAGE as f32).floor();
        (self.levels[level].anchor_page + relative.as_ivec2(), texels - relative * PAGE as f32)
    }

    /// The pages of a level that a box of the world falls on, among those of its window: the
    /// first and the last. None: it is outside the window, or too small for the level to
    /// draw (less than a quarter of a texel, as Facet's culling has it).
    pub fn pages_of(&self, level: usize, low: Vec3, high: Vec3) -> Option<(IVec2, IVec2)> {
        if (high - low).length() * 0.5 < texel(level) as f32 * 0.25 {
            return None;
        }
        let (mut first, mut last) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        for corner in 0..8 {
            let at = Vec3::new(if corner & 1 == 0 { low.x } else { high.x }, if corner & 2 == 0 { low.y } else { high.y }, if corner & 4 == 0 { low.z } else { high.z });
            let texels = self.texels(level, at);
            (first, last) = (first.min(texels), last.max(texels));
        }
        let here = &self.levels[level];
        // Far from the window the sums are larger than a page number can be.
        let most = LEVEL_PAGES as f32 * 4.0;
        let relative = |texels: Vec2| (texels / PAGE as f32).floor().clamp(Vec2::splat(-most), Vec2::splat(most)).as_ivec2();
        let first = (here.anchor_page + relative(first)).max(here.window);
        let last = (here.anchor_page + relative(last)).min(here.window + IVec2::splat(LEVEL_PAGES as i32 - 1));
        (first.cmple(last).all()).then_some((first, last))
    }

    /// A point of the world in texels of a level, from the corner of the page of the anchor:
    /// the sums of the shaders, in `f32`.
    pub fn texels(&self, level: usize, world: Vec3) -> Vec2 {
        let from_anchor = world - self.anchor.as_vec3();
        let across = Vec2::new(self.axes.row(0).dot(from_anchor), self.axes.row(1).dot(from_anchor));
        (across + self.levels[level].offset_metres(level)) / texel(level) as f32
    }

    /// The depth of a point of the world in a level: 1 towards the light.
    pub fn depth(&self, level: usize, world: Vec3) -> f32 {
        let from_anchor = world - self.anchor.as_vec3();
        self.levels[level].depth_of_anchor() + self.axes.row(2).dot(from_anchor) * depth_per_metre(level)
    }

    /// A light view that holds the window of a level, with a page to spare on each side:
    /// what the view looks from and its projection, as Bevy makes those of a cascade. For
    /// the culling, which needs no more than that: who draws takes the places from
    /// [`Self::texels`].
    pub fn window_view(&self, level: usize) -> (Mat4, Mat4) {
        let here = &self.levels[level];
        let share = Vec2::new(here.offset[0] as f32, here.offset[1] as f32) / CODE as f32;
        let middle = ((here.window + IVec2::splat(LEVEL_PAGES as i32 / 2) - here.anchor_page).as_vec2() - share) * page(level) as f32;
        let (x, y, z) = (self.axes.row(0), self.axes.row(1), self.axes.row(2));
        let reach = depth_reach(level) as f32;
        let eye = self.anchor.as_vec3() + x * middle.x + y * middle.y + z * reach;
        let world_from_view = Mat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), eye.extend(1.0));
        let half = (page(level) * f64::from(LEVEL_PAGES / 2 + 1)) as f32;
        let clip_from_view = Mat4::from_cols(
            Vec4::new(1.0 / half, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0 / half, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.5 / reach, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        );
        (world_from_view, clip_from_view)
    }

    /// A light view that draws a square of `pages` x `pages` pages of a level, from page
    /// `first`, with the texels and the depths of the level: what it looks from and its
    /// projection. Texel `(x, y)` of the square is at `(x, pages * 128 - 1 - y)` of what
    /// the view draws, whose rows go down while those of a level go up.
    pub fn square_view(&self, level: usize, first: IVec2, pages: u32) -> (Mat4, Mat4) {
        let here = &self.levels[level];
        let share = Vec2::new(here.offset[0] as f32, here.offset[1] as f32) / CODE as f32;
        let side = (page(level) * f64::from(pages)) as f32;
        let middle = ((first - here.anchor_page).as_vec2() - share) * page(level) as f32 + side * 0.5;
        let (x, y, z) = (self.axes.row(0), self.axes.row(1), self.axes.row(2));
        // From where the depth of the level is 1: a view looks along its -Z, and that is 0 here.
        let per_metre = depth_per_metre(level);
        let above = (1.0 - here.depth_of_anchor()) / per_metre;
        let eye = self.anchor.as_vec3() + x * middle.x + y * middle.y + z * above;
        let world_from_view = Mat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), eye.extend(1.0));
        let clip_from_view = Mat4::from_cols(
            Vec4::new(2.0 / side, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 / side, 0.0, 0.0),
            Vec4::new(0.0, 0.0, per_metre, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        );
        (world_from_view, clip_from_view)
    }

    /// Whether a page is in the window of its level.
    pub fn holds(&self, level: usize, page: IVec2) -> bool {
        let relative = page - self.levels[level].window;
        relative.cmpge(IVec2::ZERO).all() && relative.cmplt(IVec2::splat(LEVEL_PAGES as i32)).all()
    }
}

/// Where a page is in the table of its level: around, so that it stays there while the window moves.
pub fn slot(page: IVec2) -> u32 {
    let wrapped = page.rem_euclid(IVec2::splat(LEVEL_PAGES as i32));
    (wrapped.y * LEVEL_PAGES as i32 + wrapped.x) as u32
}

/// A light that turns by more than this many pixels in a frame has jumped: what the pages
/// hold would be off by four texels at once. Less is not a jump even when it comes all at
/// once: the sky moves its sun in steps of a fiftieth of a degree, about a pixel, however
/// slow the day is (`sky.rs` compares rotations by their angle, which single precision
/// does not tell below that).
const JUMP: f32 = 2.0;

/// What stays from one frame to the next: the anchor, the light, and where each level measures
/// its depths from.
///
/// A sun that goes with the time of day turns at every frame. Throwing the pages away at
/// every frame would keep nothing, so a light that turns a little turns **around the
/// camera**: the place of the camera along the axes of the light stays what it was, and
/// with it the addresses of the pages. What a page holds is then off by the angle times
/// its distance from the camera, which near the camera is very little; the pages count it
/// and are drawn again in turn (`keep` in `pages.wesl`, `windows.rs`).
#[derive(Clone, Debug, Default)]
pub struct Clipmap {
    axes: Option<Axes>,
    anchor: IVec3,
    /// Where the anchor is along the axes of the light, in metres: what the turns around
    /// the camera made of it, not the axes times the anchor.
    anchor_light: DVec3,
    light_epoch: u32,
    /// Per level: the middle of its depths along the light, in metres, and its epoch.
    middles: [(f64, u32); LEVELS],
}

impl Clipmap {
    /// The levels around a camera at `eye`, for a light with this rotation. `pixel`: the
    /// size of a pixel of the camera a metre away.
    pub fn update(&mut self, eye: Vec3, light: Quat, pixel: f32) -> Levels {
        let towards = Mat3::from_quat(light.normalize()).z_axis;
        let axes = self.axes.and_then(|before| before.carried(towards)).unwrap_or_else(|| Axes::new(light));
        let eye = eye.as_dvec3();
        // How far the light turned: the most any of its axes moved.
        let turn = self.axes.map(|before| (0..3).map(|row| (axes.row(row) - before.row(row)).length()).fold(0.0, f32::max));
        let turned = turn.is_none_or(|turn| turn > pixel * JUMP);
        let near = |eye: DVec3| ((eye / ANCHOR_STEP).round() * ANCHOR_STEP).as_ivec3();
        if turned {
            self.light_epoch = self.light_epoch.wrapping_add(1);
            self.anchor = near(eye);
            self.anchor_light = axes.light(self.anchor.as_dvec3());
        } else {
            let from_anchor = eye - self.anchor.as_dvec3();
            if let Some(before) = self.axes.filter(|before| *before != axes) {
                // Around the camera: it stays where it was along the axes.
                self.anchor_light += before.light(from_anchor) - axes.light(from_anchor);
            }
            if from_anchor.abs().max_element() > ANCHOR_REACH {
                let next = near(eye);
                self.anchor_light += axes.light((next - self.anchor).as_dvec3());
                self.anchor = next;
            }
        }
        self.axes = Some(axes);
        let anchor = self.anchor_light;
        let eye = anchor + axes.light(eye - self.anchor.as_dvec3());
        let mut levels = [Level { anchor_page: IVec2::ZERO, window: IVec2::ZERO, offset: [0; 2], depth: 0, epoch: 0 }; LEVELS];
        for (index, level) in levels.iter_mut().enumerate() {
            let (page, reach) = (page(index), depth_reach(index));
            let (middle, epoch) = &mut self.middles[index];
            if turned || (eye.z - *middle).abs() > reach * 0.5 {
                *middle = (eye.z / (reach * 0.25)).round() * reach * 0.25;
                *epoch = epoch.wrapping_add(1);
            }
            let anchor_page = (DVec2::new(anchor.x, anchor.y) / page).floor();
            let inside = DVec2::new(anchor.x, anchor.y) / page - anchor_page;
            let code = |share: f64| ((share * f64::from(CODE)).floor() as u32).min(CODE - 1);
            let eye_page = (DVec2::new(eye.x, eye.y) / page).floor();
            *level = Level {
                anchor_page: anchor_page.as_ivec2(),
                window: eye_page.as_ivec2() - IVec2::splat(LEVEL_PAGES as i32 / 2),
                offset: [code(inside.x), code(inside.y)],
                depth: ((0.5 + (anchor.z - *middle) * 0.5 / reach) * f64::from(CODE)).round().clamp(0.0, f64::from(CODE)) as u32,
                epoch: *epoch,
            };
        }
        Levels { axes, anchor: self.anchor, levels, light_epoch: self.light_epoch, turn: if turned { 0.0 } else { turn.unwrap_or(0.0) } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pixel a metre away: 1080 rows and a field of view of sixty degrees or so.
    const PIXEL: f32 = 0.001;

    fn sun() -> Quat {
        Quat::from_euler(bevy::math::EulerRot::ZYX, 0.7, -0.4, 0.9)
    }

    #[test]
    fn each_level_has_texels_twice_as_large() {
        assert!((texel(0) - 0.0003125).abs() < 1e-12);
        assert!((texel(LEVELS - 1) - 10.24).abs() < 1e-9);
        for level in 1..LEVELS {
            assert_eq!(texel(level), texel(level - 1) * 2.0);
        }
        assert!((page(0) * LEVEL_PAGES as f64 - 5.12).abs() < 1e-9);
    }

    #[test]
    fn a_pixel_gets_texels_of_about_its_size() {
        // 1440 pixels high, 60 degrees: a pixel a metre away is 0.8 mm.
        let per_metre = 2.0 * (30f32).to_radians().tan() / 1440.0;
        for distance in [0.5f32, 3.0, 20.0, 150.0, 1000.0, 6000.0] {
            let footprint = distance * per_metre;
            let level = level_of(footprint, distance, 0.0);
            let ratio = texel(level) as f32 / footprint;
            assert!((0.5..=1.0).contains(&ratio), "{distance} m: level {level}, {ratio} pixels a texel");
            assert_eq!(level_of(footprint, distance, 1.0), level + 1);
        }
        // Nothing finer than the first level, nothing wider than the last.
        assert_eq!(level_of(1e-6, 0.01, 0.0), 0);
        assert_eq!(level_of(1e3, 1e6, 0.0), LEVELS - 1);
        // A long lens: the pixel is small, but the window of its level would not reach.
        let level = level_of(100.0 * 1e-5, 100.0, 0.0);
        assert!(texel(level) * f64::from(PAGE * (LEVEL_PAGES / 2 - 8)) >= 100.0, "level {level}");
    }

    #[test]
    fn a_page_is_the_same_square_wherever_the_camera_is() {
        let mut clipmap = Clipmap::default();
        let point = Vec3::new(812.25, -1403.5, 37.75);
        let first = clipmap.update(point + Vec3::new(3.0, 1.0, 2.0), sun(), PIXEL);
        let places: Vec<_> = (0..LEVELS).map(|level| first.place(level, point)).collect();
        let depths: Vec<_> = (0..LEVELS).map(|level| first.depth(level, point)).collect();
        // A walk of three hundred metres: the anchor moves, the pages do not.
        let mut anchors = std::collections::HashSet::new();
        for step in 1..=300 {
            let eye = point + Vec3::new(3.0 + step as f32, 1.0 - step as f32 * 0.4, 2.0);
            let levels = clipmap.update(eye, sun(), PIXEL);
            anchors.insert(levels.anchor);
            assert_eq!(levels.light_epoch, first.light_epoch);
            for level in 0..LEVELS {
                let (page, inside) = levels.place(level, point);
                // Within a twentieth of a texel, also across the border of a page.
                let moved = (page - places[level].0).as_vec2() * PAGE as f32 + inside - places[level].1;
                assert!(moved.abs().max_element() < 0.05, "level {level}, step {step}: moved by {moved} texels");
                if levels.levels[level].epoch == first.levels[level].epoch {
                    let depth = (levels.depth(level, point) - depths[level]).abs() / depth_per_metre(level);
                    assert!(f64::from(depth) < texel(level) * 0.25, "level {level}, step {step}: depth off by {depth} m");
                }
            }
        }
        assert!(anchors.len() > 1, "the anchor never moved");
    }

    #[test]
    fn the_window_of_a_level_is_around_the_camera() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(-250.0, 90.0, 12.0);
        let levels = clipmap.update(eye, sun(), PIXEL);
        for level in 0..LEVELS {
            let (page, _) = levels.place(level, eye);
            assert_eq!(page - levels.levels[level].window, IVec2::splat(64), "level {level}");
            assert!(levels.holds(level, page));
            assert!(!levels.holds(level, page + IVec2::new(64, 0)));
            // What a pixel of this level can be at is inside.
            let reach = (texel(level) * f64::from(PAGE * (LEVEL_PAGES / 2 - 8))) as f32;
            for direction in [Vec3::X, Vec3::NEG_Y, Vec3::new(0.6, 0.6, -0.5).normalize()] {
                assert!(levels.holds(level, levels.place(level, eye + direction * reach).0), "level {level}");
            }
        }
    }

    #[test]
    fn the_view_of_a_level_holds_its_window() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(1250.0, -90.0, 30.0);
        let levels = clipmap.update(eye, sun(), PIXEL);
        for level in [0, 5, 11, LEVELS - 1] {
            let (world_from_view, clip_from_view) = levels.window_view(level);
            let clip_from_world = clip_from_view * world_from_view.inverse();
            // The camera is in the middle, within a page.
            let middle = clip_from_world.project_point3(eye);
            assert!(middle.truncate().abs().max_element() <= 1.5 / 65.0, "level {level}: {middle}");
            // A point is as far from the middle in the view as in pages.
            let side = levels.axes.row(0) * (page(level) * 60.0) as f32;
            let there = clip_from_world.project_point3(eye + side);
            assert!(((there.x - middle.x) - 60.0 / 65.0).abs() < 1e-3, "level {level}: {there}");
            assert!((0.0..=1.0).contains(&there.z));
        }
    }

    #[test]
    fn a_square_of_pages_is_drawn_with_the_texels_and_depths_of_its_level() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(-420.0, 310.0, 55.0);
        let levels = clipmap.update(eye, sun(), PIXEL);
        for level in [4, 9, 13] {
            let (page_of_eye, _) = levels.place(level, eye);
            let first = page_of_eye - IVec2::new(5, 9);
            let (world_from_view, clip_from_view) = levels.square_view(level, first, 16);
            let clip_from_world = clip_from_view * world_from_view.inverse();
            let towards = levels.axes.towards();
            for step in [Vec3::ZERO, levels.axes.row(0) * 3.0, levels.axes.row(1) * -2.0 + towards * 7.0] {
                let point = eye + step * (page(level) as f32);
                let clip = clip_from_world.project_point3(point);
                // As a shadow map of 2048 texels would hold it.
                let drawn = Vec2::new(clip.x * 0.5 + 0.5, 0.5 - clip.y * 0.5) * 2048.0;
                let (page, inside) = levels.place(level, point);
                let in_square = (page - first).as_vec2() * PAGE as f32 + inside;
                let expected = Vec2::new(in_square.x, 2048.0 - in_square.y);
                assert!((drawn - expected).abs().max_element() < 0.05, "level {level}: {drawn} against {expected}");
                assert!((clip.z - levels.depth(level, point)).abs() < 2e-6, "level {level}: {} against {}", clip.z, levels.depth(level, point));
            }
        }
    }

    #[test]
    fn depth_grows_towards_the_light_and_holds_what_a_level_sees() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(40.0, -700.0, 150.0);
        let levels = clipmap.update(eye, sun(), PIXEL);
        let towards = levels.axes.towards();
        for level in 0..LEVELS {
            let here = levels.depth(level, eye);
            assert!(levels.depth(level, eye + towards * texel(level) as f32 * 4.0) > here, "level {level}");
            let reach = (texel(level) * f64::from(LEVEL_TEXELS / 2)) as f32;
            for side in [-1.0, 1.0] {
                let depth = levels.depth(level, eye + towards * reach * side);
                assert!((0.05..0.95).contains(&depth), "level {level}: {depth}");
            }
        }
    }

    #[test]
    fn a_level_measures_its_depths_from_the_same_place_while_it_can() {
        let mut clipmap = Clipmap::default();
        let towards = Axes::new(sun()).towards();
        let first = clipmap.update(Vec3::ZERO, sun(), PIXEL);
        // Sixty metres towards the sun: the first level tells apart 164 m each way.
        let near = clipmap.update(towards * 60.0, sun(), PIXEL);
        assert_eq!(near.levels[0].epoch, first.levels[0].epoch);
        let far = clipmap.update(towards * 120.0, sun(), PIXEL);
        assert_ne!(far.levels[0].epoch, first.levels[0].epoch);
        assert_eq!(far.levels[3].epoch, first.levels[3].epoch);
        assert!((0.3..0.7).contains(&far.depth(0, towards * 120.0)));
    }

    #[test]
    fn a_sun_that_turns_is_another_shadow_map() {
        let mut clipmap = Clipmap::default();
        let first = clipmap.update(Vec3::ZERO, sun(), PIXEL);
        assert_eq!(clipmap.update(Vec3::X, sun(), PIXEL).light_epoch, first.light_epoch);
        let turned = clipmap.update(Vec3::X, sun() * Quat::from_rotation_x(0.004), PIXEL);
        assert_ne!(turned.light_epoch, first.light_epoch);
        assert!(turned.levels.iter().zip(&first.levels).all(|(now, before)| now.epoch != before.epoch));
    }

    #[test]
    fn a_box_falls_on_the_pages_of_its_corners() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(120.0, -75.0, 9.0);
        let levels = clipmap.update(eye, sun(), PIXEL);
        let (low, high) = (eye + Vec3::new(2.0, -1.0, 0.0), eye + Vec3::new(3.5, 0.5, 2.0));
        for level in 0..LEVELS {
            let Some((first, last)) = levels.pages_of(level, low, high) else {
                // A level too fine to hold it in its window, or too coarse to draw it.
                let small = f64::from((high - low).length()) * 0.5 < texel(level) * 0.25;
                assert!(page(level) * f64::from(LEVEL_PAGES / 2) < 4.0 || small, "level {level}");
                continue;
            };
            let window = levels.levels[level].window;
            assert!(first.cmpge(window).all() && last.cmplt(window + IVec2::splat(LEVEL_PAGES as i32)).all());
            // Every point of the box that the window holds is on one of them.
            for step in 0..27 {
                let share = Vec3::new((step % 3) as f32, (step / 3 % 3) as f32, (step / 9) as f32) * 0.5;
                let (at, _) = levels.place(level, low + (high - low) * share);
                if levels.holds(level, at) {
                    assert!(at.cmpge(first).all() && at.cmple(last).all(), "level {level}: {at} outside {first}..{last}");
                }
            }
        }
        // The coarse levels hold all of it in a page or two.
        let (first, last) = levels.pages_of(12, low, high).unwrap();
        assert!((last - first).max_element() <= 1);
        // A grain of sand is nothing to a level whose texels are metres.
        assert_eq!(levels.pages_of(15, low, low + Vec3::splat(0.01)), None);
    }

    #[test]
    fn a_sun_that_turns_a_little_keeps_its_pages_around_the_camera() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(830.0, -415.0, 40.0);
        let first = clipmap.update(eye, sun(), PIXEL);
        // A hundred frames of a day of ten minutes at sixty frames a second.
        let step = std::f32::consts::TAU / (600.0 * 60.0);
        let mut levels = first.clone();
        for frame in 1..=100 {
            levels = clipmap.update(eye, sun() * Quat::from_rotation_y(step * frame as f32), PIXEL);
            assert_eq!(levels.light_epoch, first.light_epoch, "frame {frame}");
            assert!(levels.turn > step * 0.5 && levels.turn < step * 2.0, "frame {frame}: {}", levels.turn);
        }
        assert_ne!(levels.axes, first.axes);
        let turned = step * 100.0;
        for level in 0..LEVELS {
            assert_eq!(levels.levels[level].epoch, first.levels[level].epoch);
            // The camera is where it was, and a point is off by no more than the angle times
            // its distance from the camera.
            let at = |levels: &Levels, world: Vec3| {
                let (page, inside) = levels.place(level, world);
                page.as_dvec2() * f64::from(PAGE) + inside.as_dvec2()
            };
            let moved = (at(&levels, eye) - at(&first, eye)).length();
            assert!(moved < 0.05, "level {level}: the camera moved by {moved} texels");
            for away in [Vec3::new(3.0, 0.0, 0.0), Vec3::new(0.0, -40.0, 5.0), Vec3::new(-300.0, 200.0, -20.0)] {
                let moved = (at(&levels, eye + away) - at(&first, eye + away)).length() * texel(level);
                let most = f64::from(away.length() * turned) * 1.05 + texel(level) * 0.1;
                assert!(moved <= most, "level {level}, {away}: moved by {moved} m, at most {most}");
            }
        }
        // The camera walks on while the sun turns, past where the anchor moves: still the same pages.
        let far = eye + Vec3::new(250.0, 0.0, 0.0);
        let walked = clipmap.update(far, sun() * Quat::from_rotation_y(step * 101.0), PIXEL);
        assert_ne!(walked.anchor, levels.anchor);
        assert_eq!(walked.light_epoch, first.light_epoch);
        let (page, inside) = walked.place(9, eye);
        let (before, was) = levels.place(9, eye);
        let moved = ((page - before).as_vec2() * PAGE as f32 + inside - was).length() * texel(9) as f32;
        assert!(moved <= 250.0 * step * 1.05 + 0.01, "moved by {moved} m");
    }

    #[test]
    fn a_light_is_its_direction() {
        let mut clipmap = Clipmap::default();
        let first = clipmap.update(Vec3::ZERO, sun(), PIXEL);
        // Turned around its own direction, by a lot: the same light.
        let spun = clipmap.update(Vec3::ZERO, sun() * Quat::from_rotation_z(0.8), PIXEL);
        assert_eq!((spun.axes, spun.turn, spun.light_epoch), (first.axes, 0.0, first.light_epoch));
        // Its direction moves a little while it spins a lot: it turned a little.
        let moved = clipmap.update(Vec3::ZERO, sun() * Quat::from_rotation_x(0.0001) * Quat::from_rotation_z(1.9), PIXEL);
        assert_eq!(moved.light_epoch, first.light_epoch);
        assert!((moved.turn - 0.0001).abs() < 0.00002, "{}", moved.turn);
        // And the axes stay at right angles, of length one.
        let (x, y, z) = (moved.axes.row(0), moved.axes.row(1), moved.axes.row(2));
        assert!(x.dot(y).abs() < 1e-6 && x.dot(z).abs() < 1e-6 && (x.cross(y) - z).length() < 1e-6);
        assert!((z - (sun() * Quat::from_rotation_x(0.0001) * Vec3::Z)).length() < 1e-6);
    }

    #[test]
    fn the_table_of_a_level_goes_around() {
        assert_eq!(slot(IVec2::new(0, 0)), 0);
        assert_eq!(slot(IVec2::new(-1, 0)), 127);
        assert_eq!(slot(IVec2::new(128, 1)), 128);
        assert_eq!(slot(IVec2::new(5, -1)), 127 * 128 + 5);
        // Two pages of the same window never share a place.
        let seen: std::collections::HashSet<_> = (0..128).flat_map(|y| (0..128).map(move |x| slot(IVec2::new(x - 9000, y + 4321)))).collect();
        assert_eq!(seen.len(), 128 * 128);
    }

    #[test]
    fn the_axes_come_back_from_their_codes() {
        let axes = Axes::new(sun());
        let exact = Mat3::from_quat(sun());
        for (row, axis) in [exact.x_axis, exact.y_axis, exact.z_axis].into_iter().enumerate() {
            assert!((axes.row(row) - axis).abs().max_element() < 2e-7, "row {row}");
        }
        assert!(axes.towards().dot(sun() * Vec3::Z) > 0.999_999);
    }
}
