//! Where the levels are in a frame, and Bevy's meshes in the pages: the part of the virtual
//! shadow map that is decided in the main world.
//!
//! The terrain is a grid moved by its own vertex shader, and Bevy's meshes have skins, masks
//! and materials with vertex stages of their own: only their own shadow pipelines draw them
//! right, and those are driven by the light views Bevy makes of the cascades of a light. So
//! in virtual mode the cascades of the sun are **squares**: each a square of pages of one
//! level, as large as a shadow map of Bevy, with the texels and the depths of that level
//! ([`Levels::square_view`]). Bevy draws its meshes into it as into any cascade, and the
//! renderer then puts each square into the pages it covers (`square_fragment` in
//! `resolve.wesl`).
//!
//! Which pages wait for Bevy's meshes is known on the GPU, a frame or two before it is known
//! here ([`Report`]). A page in that state is marked, and the lighting also looks at the
//! wider level there: the shadow of the ground is coarser for those frames, never missing.
//!
//! **A page on screen is never thrown away** because something changed: it is drawn again, a
//! square at a time. Bevy draws its meshes into the square and Facet draws the same pages in
//! the same frame, so that a page is never without its ground. There are two reasons for it:
//!
//! - something that stood still is not there any more, or is another thing: whoever knows
//!   where says so ([`Changed`]), and the pages on screen it falls on are next in line;
//! - it changes and nobody can say where: the sun turns a little ([`Clipmap`]), the foliage
//!   around a camera that moves is made again, finer detail of the models has been loaded.
//!   Each page knows when it was drawn: those on screen that are from before that are drawn
//!   again round after round, some squares a frame ([`pace`]).
//!
//! **Several cameras** look at the same levels, which are around the one that draws the most
//! pixels. The others ask for pages too, and where the levels are too coarse so far from
//! their middle they get a wider one (`mark` in `pages.wesl`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::prepass::DepthPrepass;
use bevy::light::cascade::Cascade;
use bevy::light::{Cascades, DirectionalLightShadowMap};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::view::Msaa;

use super::{MOST_CHANGES, SQUARES};
use super::clipmap::{Clipmap, LEVEL_PAGES, LEVELS, Levels, PAGE, texel};
use super::movers::{Eye, MeshShadows, squares_of_movers};
use crate::patina::surface_cache::PatinaInternal;
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;

/// Frames a square is not asked for again while what it did is not known yet.
const PATIENCE: u32 = 8;

/// On the camera the levels follow: the levels of this frame and the squares Bevy draws.
#[derive(Component, Clone, ExtractComponent)]
#[extract_app(RenderApp)]
pub(crate) struct VirtualShadowView {
    /// Counts the frames of the levels: the pages measure their age with it, and a
    /// [`Report`] says which frame it is of.
    pub serial: u32,
    pub levels: Levels,
    /// In the order of the cascades they are drawn as.
    pub squares: Vec<Square>,
    /// From this one on the squares are of pages that are drawn again, because the sun turned
    /// or what stands still changed: Facet draws them again too.
    pub refresh_from: usize,
    /// From this one on the squares hold Bevy's meshes that move, and only those
    /// (`movers.rs`): they go into the pages of what moves.
    pub moving_from: usize,
    /// For each level the last frame in which what stands still changed and nobody said where.
    pub changed_at: [u32; LEVELS],
    /// Pages along the side of a square.
    pub square_pages: u32,
}

/// On the light that has the virtual shadow map.
#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub(crate) struct VirtualSunLight;

/// A square of pages of one level that Bevy draws its meshes into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Square {
    pub level: u32,
    /// Its first page.
    pub first: IVec2,
}

impl Square {
    /// Whether a page is in it, whose side is so many pages.
    pub(crate) fn holds(&self, level: u32, page: IVec2, square_pages: u32) -> bool {
        let inside = page - self.first;
        self.level == level && inside.cmpge(IVec2::ZERO).all() && inside.cmplt(IVec2::splat(square_pages as i32)).all()
    }
}

/// A page: its level, and where it is in it.
pub(crate) type PageOf = (u32, IVec2);

/// What the renderer says of a frame: for each level a bit for each place of its table, in 512
/// words, for the pages that..
pub(crate) struct Report {
    pub serial: u32,
    /// ..are drawn and still wait for Bevy's meshes;
    pub waiting: Vec<u32>,
    /// ..a pixel asked for;
    pub asked: Vec<u32>,
    /// ..a pixel asked for, and were drawn before the last change that nobody can place.
    pub old: Vec<u32>,
}

/// Where something that stands still is not as the pages on screen have it: a box of the world.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Changed {
    /// The first frame whose new pages have it right.
    pub serial: u32,
    pub low: Vec3,
    pub high: Vec3,
}

/// What the renderer says to the main world.
#[derive(Default)]
pub(crate) struct FromRenderer {
    /// The last one: those before it say nothing more.
    pub report: Option<Report>,
    pub changed: Vec<Changed>,
    /// Something changed and nobody can say where: too much of it, or meshes or finer detail
    /// that have just loaded.
    pub everywhere: bool,
    /// Something of Facet's changed, wherever.
    pub something: bool,
}

/// From the renderer to here.
#[derive(Resource, Clone, Default)]
pub(crate) struct Reports(pub Arc<Mutex<FromRenderer>>);

/// The virtual shadow map of the sun, as the main world keeps it.
#[derive(Resource, Default)]
pub(crate) struct VirtualSun {
    clipmap: Clipmap,
    serial: u32,
    /// The first page of the window of each level in the last frames, by serial.
    windows: VecDeque<(u32, [IVec2; LEVELS])>,
    /// The squares asked for in the last frames, by serial.
    asked: VecDeque<(u32, Square)>,
    /// The pages that wait, by the last report, and its serial.
    waiting: (u32, Vec<(u32, IVec2)>),
    /// The pages on screen, by the last report, and the old ones among them.
    on_screen: Vec<(u32, IVec2)>,
    old: Vec<(u32, IVec2)>,
    /// The epoch of the light and the direction towards it in the last frame, to say by how
    /// much it jumped.
    towards: Option<(u32, Vec3)>,
    /// The light and the camera of this frame, and the first of the squares of what moves.
    drawn: Option<(Entity, Entity, usize)>,
    /// Where something changed, until a report of a frame that knew of it says which of the
    /// pages on screen may be from before.
    changed: Vec<Changed>,
    /// The squares over those pages, to draw again as soon as there is room.
    next: VecDeque<Square>,
    ages: Ages,
    late: Late,
    /// The squares over the old pages still to draw again in this round, how many it had,
    /// and the frame the last of them was drawn in.
    round: (VecDeque<Square>, usize, u32),
}

impl VirtualSun {
    /// The light whose cascades are squares in this frame, the camera they are for, and the
    /// first of the squares of Bevy's meshes that move.
    pub(crate) fn drawn(&self) -> Option<(Entity, Entity, usize)> {
        self.drawn
    }
}

/// The most squares of a frame that go to Bevy's meshes that move.
const MOVER_SQUARES: usize = 3;

/// How far the camera goes before the pages of a level are old, where there is foliage: each
/// plant shows up at a distance of its own from the camera, and nothing says so. As a share of
/// how far away the pixels are that read the level, and at least so many metres.
const STRIDE: (f32, f32) = (0.1, 2.0);
/// Metres up to which the pixels of a level are near: what changes there is drawn at once.
const NEAR: f32 = 100.0;
/// Frames between one time and the next in the levels farther than that. Their pages hold a
/// forest each, and the change is one more tree or some leaves of it.
const WHILE: u32 = 120;

/// Since when the pages of each level are right, as far as something changes and nobody can say
/// where: a page drawn before that is old.
#[derive(Clone, Copy, Debug, Default)]
struct Ages {
    changed_at: [u32; LEVELS],
    /// Where the camera was then.
    strode_from: [Vec3; LEVELS],
    /// Something changed since, and the level has not been told yet.
    owed: [bool; LEVELS],
}

impl Ages {
    /// `eye`: the camera the levels are around. `changed`: something changed in this frame.
    fn advance(&mut self, serial: u32, eye: Eye, changed: bool, foliage: bool) {
        for level in 0..LEVELS {
            let away = texel(level) as f32 / eye.pixel;
            self.owed[level] |= changed;
            let strode = foliage && eye.at.distance(self.strode_from[level]) > (away * STRIDE.0).max(STRIDE.1);
            let waited = away < NEAR || serial.wrapping_sub(self.changed_at[level]) > WHILE;
            if strode || (self.owed[level] && waited) {
                self.changed_at[level] = serial;
                self.strode_from[level] = eye.at;
                self.owed[level] = false;
            }
        }
    }
}

/// When all the pages on screen are drawn again though nobody says that anything changed: some
/// time after the last change, for what arrives late and says nothing (the texture with the
/// holes of a leaf, a mesh that Bevy does not draw until its material has loaded), and
/// every now and then, for all that could change in a way nobody looks for. A page is wrong for
/// as long as it is kept. (`light_shadows.rs` does the same for the lamps.)
#[derive(Clone, Copy, Debug, Default)]
struct Late {
    changed: u32,
    settled: bool,
    round: u32,
}

/// Frames after the last change, and between a round and the next with nothing changed.
const SETTLE: u32 = 60;
const REFRESH: u32 = 900;

impl Late {
    /// Whether it is time. `changed`: something did in this frame. `everywhere`: the pages are
    /// drawn again anyway.
    fn is_time(&mut self, serial: u32, changed: bool, everywhere: bool) -> bool {
        if changed || everywhere {
            self.changed = serial;
            self.settled = false;
        }
        let settles = !self.settled && serial.wrapping_sub(self.changed) >= SETTLE;
        let time = settles || serial.wrapping_sub(self.round) >= REFRESH;
        if settles {
            self.settled = true;
        }
        if time || everywhere {
            self.round = serial;
        }
        time
    }
}

/// What the pages on screen may be off by when their turn comes, in texels.
const DRIFT: f32 = 0.35;

/// How many squares of a round of `squares` to draw again in a frame in which the sun turned
/// by `turn` radians, for a camera whose pixels are `pixel` wide a metre away: so many that
/// the round ends before what the pages hold is off by [`DRIFT`] texels (a texel is half a
/// pixel wide at its smallest), and one at least, so that the shadows of what is far above
/// (a ridge, whose shadow goes fast) do not wait long either.
pub(crate) fn pace(squares: usize, turn: f32, pixel: f32) -> usize {
    let in_a_frame = 2.0 * turn / pixel.max(1e-6);
    ((squares as f32 * in_a_frame / DRIFT).ceil() as usize).max(1)
}

/// The squares that cover some pages, the fine levels first: they are what the eye is on.
/// Those of a level are laid from the corner of its pages, not on a grid of the world: the
/// pages on screen of a level are a patch a square or two wide, and a grid would cut it in
/// four.
pub(crate) fn squares_over(pages: &[(u32, IVec2)], square_pages: u32) -> Vec<Square> {
    let side = IVec2::splat(square_pages as i32);
    let mut squares = Vec::new();
    for level in 0..LEVELS as u32 {
        let of_level = || pages.iter().filter(move |(of, _)| *of == level).map(|(_, page)| *page);
        let Some(corner) = of_level().reduce(IVec2::min) else { continue };
        let mut tiles: Vec<IVec2> = of_level().map(|page| (page - corner).div_euclid(side)).collect();
        tiles.sort_by_key(|tile| (tile.x, tile.y));
        tiles.dedup();
        squares.extend(tiles.into_iter().map(|tile| Square { level, first: corner + tile * side }));
    }
    squares
}

/// The pages among `pages` on which something changed, in these boxes.
pub(crate) fn changed_pages(levels: &Levels, pages: &[PageOf], changes: &[(Vec3, Vec3)]) -> Vec<PageOf> {
    let of_level = |level| changes.iter().filter_map(move |&(low, high)| levels.pages_of(level, low, high)).collect::<Vec<_>>();
    let boxes: [Vec<(IVec2, IVec2)>; LEVELS] = std::array::from_fn(of_level);
    let touched = |(level, page): &(u32, IVec2)| boxes[*level as usize].iter().any(|(first, last)| page.cmpge(*first).all() && page.cmple(*last).all());
    pages.iter().filter(|page| touched(page)).copied().collect()
}

/// The pages of a report: the place of a page in the table of its level names one page of the
/// window the level had in that frame.
fn pages_of(marked: &[u32], windows: &[IVec2; LEVELS]) -> Vec<(u32, IVec2)> {
    let side = LEVEL_PAGES as i32;
    let mut pages = Vec::new();
    for (level, window) in windows.iter().enumerate() {
        for (word, bits) in marked.iter().skip(level * 512).take(512).enumerate() {
            let mut bits = *bits;
            while bits != 0 {
                let slot = word as i32 * 32 + bits.trailing_zeros() as i32;
                bits &= bits - 1;
                let place = IVec2::new(slot % side, slot / side);
                pages.push((level as u32, *window + (place - *window).rem_euclid(IVec2::splat(side))));
            }
        }
    }
    pages
}

/// The squares to draw in a frame: over the pages that wait, the wide levels first (a page
/// that waits shows the wider level meanwhile, so that one comes before), then where the
/// most pages wait. `most` of them at most, none of those in `skip`.
pub(crate) fn plan(waiting: &[(u32, IVec2)], skip: &[Square], most: usize, square_pages: u32) -> Vec<Square> {
    let side = IVec2::splat(square_pages as i32);
    let mut squares: Vec<(Square, u32)> = Vec::new();
    for (level, page) in waiting {
        let square = Square { level: *level, first: page.div_euclid(side) * side };
        if skip.contains(&square) {
            continue;
        }
        match squares.iter_mut().find(|(other, _)| *other == square) {
            Some((_, count)) => *count += 1,
            None => squares.push((square, 1)),
        }
    }
    squares.sort_by_key(|(square, count)| (std::cmp::Reverse(square.level), std::cmp::Reverse(*count), square.first.x, square.first.y));
    squares.into_iter().take(most).map(|(square, _)| square).collect()
}

/// The light view of a square, as a cascade of Bevy.
fn cascade(levels: &Levels, square: &Square, square_pages: u32) -> Cascade {
    let (world_from_cascade, clip_from_cascade) = levels.square_view(square.level as usize, square.first, square_pages);
    Cascade { world_from_cascade, clip_from_cascade, clip_from_world: clip_from_cascade * world_from_cascade.inverse(), texel_size: texel(square.level as usize) as f32 }
}

/// [`super::wanted`], for a system.
pub(crate) fn wanted(scalability: Option<Res<RenderScalability>>, support: Option<Res<crate::facet::FacetSupport>>) -> bool {
    scalability.is_some_and(|scalability| super::wanted(&scalability.shadows, support.as_deref()))
}

/// The same, once the shaders can read the pages (`read_pages`).
pub(crate) fn is_on(scalability: Option<Res<RenderScalability>>, support: Option<Res<crate::facet::FacetSupport>>, pages: Res<super::ShadersReadPages>) -> bool {
    pages.ready && wanted(scalability, support)
}

/// The cameras of the game and of the editor, not those the renderer makes for itself.
type Looks = (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>);

/// Chooses the sun and the camera of the virtual shadow map, moves the levels with the
/// camera, and puts the squares of this frame in the place of the cascades of the sun. After
/// Bevy has built its cascades and the others have changed them, before their frusta.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn place_squares(
    mut commands: Commands,
    scalability: Option<Res<RenderScalability>>,
    (support, pages): (Option<Res<crate::facet::FacetSupport>>, Res<super::ShadersReadPages>),
    mut sun: ResMut<VirtualSun>,
    reports: Res<Reports>,
    mut moving_meshes: Option<ResMut<MeshShadows>>,
    (batches, remade, mut batches_gone): (
        Query<(), With<crate::facet::FacetInstances>>,
        Query<(), bevy::prelude::Changed<crate::facet::FacetInstances>>,
        RemovedComponents<crate::facet::FacetInstances>,
    ),
    shadow_map: Res<DirectionalLightShadowMap>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Option<&RenderLayers>, Option<&Msaa>, Has<DepthPrepass>), Looks>,
    had_levels: Query<Entity, With<VirtualShadowView>>,
    mut lights: Query<(Entity, &GlobalTransform, &DirectionalLight, Option<&RenderLayers>, &mut Cascades, Has<VirtualSunLight>)>,
) {
    let scalability = scalability.as_deref().map(|scalability| &scalability.shadows);
    // (As `is_on`.)
    let enabled = pages.ready && scalability.is_some_and(|shadows| super::wanted(shadows, support.as_deref()));
    let tells = scalability.is_some_and(|shadows| shadows.virtual_stats);
    // The cameras that look, first the one that draws the most pixels: the levels are around
    // it. Its pixels say which pages there have to be, by the depth of a prepass. A camera
    // that has none, or one of several samples, keeps the cascades.
    let mut looking: Vec<_> = cameras.iter().filter(|(_, camera, ..)| enabled && camera.is_active).collect();
    let pixels = |camera: &Camera| camera.physical_viewport_size().map_or(0, |size| size.x * size.y);
    looking.sort_by_key(|(entity, camera, ..)| (std::cmp::Reverse(pixels(camera)), *entity));
    // (The pool has layers as large as Bevy's shadow maps, and its shaders count on a power of two.)
    let chosen_camera = looking.first().filter(|(.., msaa, depth)| *depth && msaa.is_none_or(|msaa| *msaa == Msaa::Off) && shadow_map.size.is_power_of_two());
    let chosen_light = chosen_camera.and_then(|(_, _, _, layers, ..)| {
        let layers = layers.cloned().unwrap_or_default();
        lights
            .iter()
            .filter(|(_, _, light, of_light, ..)| light.shadow_maps_enabled && of_light.cloned().unwrap_or_default().intersects(&layers))
            .max_by(|a, b| a.2.illuminance.total_cmp(&b.2.illuminance))
            .map(|(entity, ..)| entity)
    });
    let chosen_camera = chosen_camera.filter(|_| chosen_light.is_some()).map(|(entity, ..)| *entity);
    for entity in &had_levels {
        if chosen_camera != Some(entity) {
            commands.entity(entity).try_remove::<VirtualShadowView>();
        }
    }
    for (entity, .., had) in &lights {
        if had && chosen_light != Some(entity) {
            commands.entity(entity).try_remove::<VirtualSunLight>();
        }
    }
    let (Some(light), Some(camera)) = (chosen_light, chosen_camera) else {
        if sun.serial != 0 && tells {
            info!("virtual shadows: no sun or no camera in this frame, the levels start over");
        }
        *sun = default();
        if let Some(meshes) = &mut moving_meshes {
            (meshes.stale, meshes.sent) = default();
            meshes.settling.nothing_kept();
        }
        return;
    };
    // (A camera that does not see the sun is not one that looks at its shadows.)
    let of_the_sun = lights.get(light).ok().and_then(|(_, _, _, layers, ..)| layers.cloned()).unwrap_or_default();
    let eyes: Vec<Eye> = looking
        .iter()
        .filter(|(_, _, _, layers, ..)| of_the_sun.intersects(&layers.cloned().unwrap_or_default()))
        .map(|(_, camera, transform, ..)| {
            let rows = camera.physical_viewport_size().map_or(1080.0, |size| size.y as f32);
            Eye { at: transform.translation(), pixel: 2.0 / (camera.clip_from_view().y_axis.y.abs() * rows).max(1e-6) }
        })
        .collect();
    let Eye { at: eye, pixel } = eyes[0];
    // Another light with shadow maps that these cameras see.
    let another = lights.iter().any(|(entity, _, other, layers, ..)| entity != light && other.shadow_maps_enabled && layers.cloned().unwrap_or_default().intersects(&of_the_sun));
    let Ok((_, light_transform, _, _, mut cascades, had)) = lights.get_mut(light) else { return };
    if !had {
        commands.entity(light).try_insert(VirtualSunLight);
    }
    let sun = &mut *sun;
    sun.serial = sun.serial.wrapping_add(1);
    let serial = sun.serial;
    let before = sun.towards;
    let levels = sun.clipmap.update(eye, light_transform.rotation(), pixel);
    sun.towards = Some((levels.light_epoch, levels.axes.towards()));
    if let Some((epoch, towards)) = before
        && epoch != levels.light_epoch
        && tells
    {
        // (The chord: an angle this small is below what `angle_between` tells apart.)
        info!("virtual shadows: the sun jumped by {:.6} radians in a frame, a pixel is {pixel:.6} wide", (towards - levels.axes.towards()).length());
    }
    let square_pages = (shadow_map.size as u32 / PAGE).clamp(1, LEVEL_PAGES);

    // Where Bevy's meshes changed, from this frame on.
    let mut something = false;
    if let Some(meshes) = &mut moving_meshes {
        let stale = std::mem::take(&mut meshes.stale);
        something |= !stale.is_empty();
        sun.changed.extend(stale.iter().map(|&(low, high)| Changed { serial, low, high }));
        meshes.sent.extend(stale);
        meshes.settling.known(serial);
    }
    // What the renderer knows by now, and where Facet's instances changed.
    let mut report = None;
    let mut everywhere = false;
    if let Ok(mut from) = reports.0.lock() {
        report = from.report.take();
        sun.changed.append(&mut from.changed);
        everywhere = std::mem::take(&mut from.everywhere);
        something |= std::mem::take(&mut from.something);
    }
    if let Some(report) = report
        && let Some((_, windows)) = sun.windows.iter().find(|(of, _)| *of == report.serial)
    {
        sun.waiting = (report.serial, pages_of(&report.waiting, windows));
        sun.on_screen = pages_of(&report.asked, windows);
        sun.old = pages_of(&report.old, windows);
        if let Some(meshes) = &mut moving_meshes {
            meshes.settling.on_screen(report.serial, &levels, &sun.on_screen);
        }
        // The pages on screen in that frame may be from before it: they are drawn again where
        // something changed.
        let known = |change: &Changed| report.serial.wrapping_sub(change.serial) < u32::MAX / 2;
        let changes: Vec<(Vec3, Vec3)> = sun.changed.iter().filter(|change| known(change)).map(|change| (change.low, change.high)).collect();
        sun.changed.retain(|change| !known(change));
        if changes.len() > MOST_CHANGES {
            everywhere = true;
        } else if !changes.is_empty() {
            let pages = changed_pages(&levels, &sun.on_screen, &changes);
            let squares = squares_over(&pages, square_pages);
            if tells {
                info!("virtual shadows: {} changes among what stands still, {} pages on screen to draw again in {} squares", changes.len(), pages.len(), squares.len());
            }
            sun.next.extend(squares);
        }
    }
    // Nobody waits for ever: a round does for all of it.
    if sun.changed.len() > 8 * MOST_CHANGES || sun.next.len() > 256 {
        sun.changed.clear();
        sun.next.clear();
        everywhere = true;
    }
    let known = sun.waiting.0;
    sun.asked.retain(|(asked, _)| serial.wrapping_sub(*asked) < PATIENCE && known.wrapping_sub(*asked) > u32::MAX / 2);
    let skip: Vec<Square> = sun.asked.iter().map(|(_, square)| *square).collect();
    let most = SQUARES;
    // Bevy's meshes that move come first of all: they are drawn at every frame.
    let movers = match (&moving_meshes, scalability) {
        (Some(moving), Some(shadows)) if shadows.virtual_moving_pages > 0 => {
            let finest = super::clipmap::level_not_finer(shadows.virtual_moving_finest_texel / 1000.0);
            squares_of_movers(&levels, &moving.moving, &eyes, finest, square_pages, MOVER_SQUARES.min(most.saturating_sub(1)))
        }
        _ => Vec::new(),
    };
    let most = most - movers.len();
    // Then the round, over the pages on screen that are old. The batches of foliage are made
    // again by the hundred while the camera moves, most of them the same plants with more or
    // less detail, some of them plants that were not there. The round comes before the pages
    // that wait for their ground, which it serves too: a page that is not drawn again in time
    // while the sun turns is thrown away and waits, which would leave the round even less
    // room.
    let remade = !remade.is_empty() || batches_gone.read().count() > 0;
    let everywhere = everywhere || remade;
    let late = sun.late.is_time(serial, something, everywhere);
    sun.ages.advance(serial, eyes[0], everywhere || late, !batches.is_empty());
    // (A report from before the last square of the round before was drawn calls old what it
    // has just drawn.)
    if sun.round.0.is_empty() && sun.waiting.0.wrapping_sub(sun.round.2) < u32::MAX / 2 {
        let squares = squares_over(&sun.old, square_pages);
        sun.round.1 = squares.len();
        sun.round.0 = squares.into();
    }
    let turn = pace(sun.round.1, levels.turn, pixel).min(most).min(sun.round.0.len());
    let mut again: Vec<Square> = sun.round.0.drain(..turn).collect();
    if !again.is_empty() {
        sun.round.2 = serial;
    }
    // What is left is for the pages in which something changed and for those that wait for
    // Bevy's meshes, half each when there are both.
    let left = most - again.len();
    let share = if sun.waiting.1.is_empty() { left } else { left.div_ceil(2) };
    for square in sun.next.drain(..share.min(sun.next.len())) {
        if !again.contains(&square) {
            again.push(square);
        }
    }
    if let Some(meshes) = &mut moving_meshes {
        meshes.settling.drawn_again(&again, square_pages);
    }
    let mut squares = plan(&sun.waiting.1, &skip, most - again.len(), square_pages);
    sun.asked.extend(squares.iter().map(|square| (serial, *square)));
    let refresh_from = squares.len();
    squares.extend(again);
    let moving_from = squares.len();
    squares.extend(movers);
    sun.drawn = Some((light, camera, moving_from));
    sun.windows.push_back((serial, levels.levels.map(|level| level.window)));
    while sun.windows.len() > 32 {
        sun.windows.pop_front();
    }

    // The squares in the place of the cascades of this camera; the other cameras read the
    // same pages and need none.
    // Bevy tells the shaders where the cascades of the next light begin by how many this one
    // may have: with another light the ones left are there too, squares of the first level
    // that see next to nothing.
    let left = if another { SQUARES - squares.len() } else { 0 };
    let nothing = Square { level: 0, first: levels.levels[0].window };
    for (of, cascades) in cascades.cascades.iter_mut() {
        cascades.clear();
        if *of == camera {
            let squares = squares.iter().chain(std::iter::repeat_n(&nothing, left));
            cascades.extend(squares.map(|square| cascade(&levels, square, square_pages)));
        }
    }
    let changed_at = sun.ages.changed_at;
    commands.entity(camera).try_insert(VirtualShadowView { serial, levels, squares, refresh_from, moving_from, changed_at, square_pages });
}

#[cfg(test)]
mod tests {
    use bevy::camera::primitives::Aabb;
    use bevy::platform::collections::HashMap;

    use super::super::movers::{Moves, StandsAt, StillShadowChanged, follow_meshes, left};
    use super::*;

    #[test]
    fn the_system_has_no_access_conflicts() {
        IntoSystem::into_system(place_squares).initialize(&mut World::new());
    }

    #[test]
    fn wide_levels_come_first_then_where_the_most_pages_wait() {
        let waiting = [
            (3, IVec2::new(5, 5)),
            (3, IVec2::new(6, 5)),
            (3, IVec2::new(40, -3)),
            (9, IVec2::new(-1, 0)),
            (3, IVec2::new(7, 9)),
        ];
        let squares = plan(&waiting, &[], 8, 16);
        assert_eq!(
            squares,
            [
                Square { level: 9, first: IVec2::new(-16, 0) },
                Square { level: 3, first: IVec2::new(0, 0) },
                Square { level: 3, first: IVec2::new(32, -16) },
            ]
        );
        // Only as many as there are cascades, and never one that was just asked for.
        assert_eq!(plan(&waiting, &[], 1, 16).len(), 1);
        let again = plan(&waiting, &[Square { level: 9, first: IVec2::new(-16, 0) }], 1, 16);
        assert_eq!(again, [Square { level: 3, first: IVec2::new(0, 0) }]);
        assert!(plan(&[], &[], 4, 16).is_empty());
    }

    #[test]
    fn a_report_names_the_pages_of_the_window_it_was_made_with() {
        let mut windows = [IVec2::ZERO; LEVELS];
        windows[2] = IVec2::new(-300, 1000);
        let mut waiting = vec![0; LEVELS * 512];
        let page = IVec2::new(-250, 1100);
        let slot = super::super::clipmap::slot(page);
        waiting[2 * 512 + (slot / 32) as usize] |= 1 << (slot % 32);
        assert_eq!(pages_of(&waiting, &windows), [(2, page)]);
    }

    #[test]
    fn what_changed_is_drawn_again_on_the_pages_it_falls_on() {
        let mut clipmap = Clipmap::default();
        let eye = Vec3::new(700.0, 250.0, 30.0);
        let levels = clipmap.update(eye, Quat::from_rotation_x(-0.9), 0.001);
        // Every page of two levels around the camera is on screen.
        let around = |level: usize| {
            let (middle, _) = levels.place(level, eye);
            (0..400).map(move |index| (level as u32, middle + IVec2::new(index % 20 - 10, index / 20 - 10)))
        };
        let on_screen: Vec<(u32, IVec2)> = around(7).chain(around(10)).collect();
        // A crate three metres away is gone.
        let changes = [(eye + Vec3::new(3.0, 0.0, -1.0), eye + Vec3::new(4.0, 1.0, 0.0))];
        let pages = changed_pages(&levels, &on_screen, &changes);
        for corner in [changes[0].0, changes[0].1, (changes[0].0 + changes[0].1) * 0.5] {
            for level in [7, 10] {
                let (page, _) = levels.place(level, corner);
                assert!(pages.contains(&(level as u32, page)), "level {level}: {page}");
            }
        }
        // A page of the first level is five metres wide: only the few it falls on.
        assert!((2..=8).contains(&pages.len()), "{pages:?}");
        // Another, a kilometre away, touches nothing that is seen.
        assert!(changed_pages(&levels, &on_screen, &[(eye + 1000.0, eye + 1001.0)]).is_empty());
    }

    #[test]
    fn what_arrives_late_is_drawn_too() {
        let mut late = Late::default();
        let mut rounds = Vec::new();
        for serial in 1..=2000 {
            // Something changes in ten frames in a row.
            if late.is_time(serial, (100..110).contains(&serial), false) {
                rounds.push(serial);
            }
        }
        // Once when it has settled, and then every now and then. (The first is that of the start.)
        assert_eq!(rounds, [SETTLE, 109 + SETTLE, 109 + SETTLE + REFRESH, 109 + SETTLE + 2 * REFRESH]);
        // Where everything changes all the time there is nothing to add.
        let mut late = Late::default();
        assert!((1..=2000).all(|serial| !late.is_time(serial, true, true)));
    }

    #[test]
    fn the_pages_of_the_wide_levels_age_more_slowly() {
        let mut ages = Ages::default();
        let mut eye = Eye { at: Vec3::new(5000.0, 0.0, 2.0), pixel: 0.001 };
        ages.advance(1, eye, false, true);
        assert_eq!(ages.changed_at, [1; LEVELS], "the first frame is a stride from nowhere");
        // The camera goes 3 m: a level read 20 m away is old, one read 160 m away is not.
        eye.at.x += 3.0;
        ages.advance(2, eye, false, true);
        assert_eq!((ages.changed_at[6], ages.changed_at[9]), (2, 1));
        // Without foliage nothing shows up on its own.
        eye.at.x += 1000.0;
        ages.advance(3, eye, false, false);
        assert_eq!((ages.changed_at[6], ages.changed_at[9]), (2, 1));
        // Something changes: at once near the camera, after a while in the wide levels.
        ages.advance(4, eye, true, false);
        assert_eq!((ages.changed_at[6], ages.changed_at[12]), (4, 1));
        for serial in 5..200 {
            ages.advance(serial, eye, false, false);
        }
        assert_eq!((ages.changed_at[6], ages.changed_at[12]), (4, 1 + WHILE + 1));
    }

    #[test]
    fn a_sun_that_turns_faster_draws_more_squares_again() {
        let pixel = 0.0016;
        // A day of twenty-four hours at a hundred frames a second: one square a frame is plenty.
        let day = std::f32::consts::TAU / (86400.0 * 100.0);
        assert_eq!(pace(32, day, pixel), 1);
        // A day of ten minutes: the round of thirty-two squares in a few frames.
        let fast = std::f32::consts::TAU / (600.0 * 100.0);
        let squares = pace(32, fast, pixel);
        assert!((6..=16).contains(&squares), "{squares}");
        // When it stops the round goes on, a square at a time.
        assert_eq!(pace(32, 0.0, pixel), 1);
        // The squares of a round: each once, the fine levels first.
        let pages = [(9, IVec2::new(3, 3)), (2, IVec2::new(-1, 40)), (9, IVec2::new(4, 3)), (2, IVec2::new(-20, 40))];
        assert_eq!(
            squares_over(&pages, 16),
            [Square { level: 2, first: IVec2::new(-20, 40) }, Square { level: 2, first: IVec2::new(-4, 40) }, Square { level: 9, first: IVec2::new(3, 3) }]
        );
    }

    /// A renderer that keeps the pages as `pages.wesl` does, and tells of a frame two frames later.
    #[derive(Resource, Default)]
    struct Renderer {
        /// The frame each page on screen was drawn in, and whether what rests was in it.
        pages: HashMap<PageOf, (u32, bool)>,
        light_epoch: u32,
        reports: VecDeque<Report>,
        /// What rests has moved before.
        moved: bool,
        turns: bool,
    }

    /// What moves in these tests, and then rests.
    #[derive(Component)]
    struct Rests;

    fn render(
        mut renderer: ResMut<Renderer>,
        views: Query<(&GlobalTransform, &VirtualShadowView)>,
        rests: Query<(&GlobalTransform, Has<StandsAt>, Has<Moves>), With<Rests>>,
        reports: Res<Reports>,
    ) {
        let (Ok((eye, view)), Ok((at, stands, moves))) = (views.single(), rests.single()) else { return };
        let renderer = &mut *renderer;
        if renderer.light_epoch != view.levels.light_epoch {
            (renderer.light_epoch, renderer.pages) = (view.levels.light_epoch, default());
        }
        let mut on_screen = Vec::new();
        for level in [5, 8, 11] {
            let (middle, _) = view.levels.place(level, eye.translation());
            on_screen.extend((0..400).map(|index| (level as u32, middle + IVec2::new(index % 20 - 10, index / 20 - 10))));
        }
        renderer.pages.retain(|page, _| on_screen.contains(page));
        let again = &view.squares[view.refresh_from..view.moving_from];
        let bits = || vec![0u32; LEVELS * 512];
        let mut report = Report { serial: view.serial, waiting: bits(), asked: bits(), old: bits() };
        for &(level, page) in &on_screen {
            let drawn = renderer.pages.entry((level, page)).or_insert((view.serial, stands));
            if again.iter().any(|square| square.holds(level, page, view.square_pages)) {
                *drawn = (view.serial, stands);
            }
            let slot = super::super::clipmap::slot(page);
            let (word, bit) = (level as usize * 512 + (slot / 32) as usize, 1 << (slot % 32));
            report.asked[word] |= bit;
            if (renderer.turns && drawn.0 != view.serial) || view.changed_at[level as usize].wrapping_sub(drawn.0) as i32 > 0 {
                report.old[word] |= bit;
            }
        }
        renderer.moved |= moves;
        if renderer.moved && !moves {
            let place = (at.translation() - 1.0, at.translation() + 1.0);
            let touched = changed_pages(&view.levels, &on_screen, &[place]);
            assert!(!touched.is_empty() && touched.iter().all(|page| renderer.pages[page].1), "its shadow is missing from a page");
        }
        renderer.reports.push_back(report);
        if renderer.reports.len() > 2 {
            reports.0.lock().unwrap().report = renderer.reports.pop_front();
        }
    }

    /// The frames a mesh that has moved takes to be back among those that stand still, where the
    /// sun turns by so many radians in a frame, something changes in a box of this side in every
    /// frame, and so many other meshes appeared at once.
    fn frames_to_settle(turn: f32, change: f32, others: usize) -> u32 {
        let mut app = App::new();
        let mut scalability = RenderScalability::default();
        scalability.shadows.virtual_maps = true;
        app.init_resource::<VirtualSun>()
            .init_resource::<Reports>()
            .init_resource::<MeshShadows>()
            .insert_resource(Renderer { turns: turn > 0.0, ..default() })
            .insert_resource(DirectionalLightShadowMap { size: 2048 })
            .insert_resource(crate::virtual_shadows::ShadersReadPages { ready: true, ..default() })
            .insert_resource(crate::facet::FacetSupport::lacking(bevy::render::settings::WgpuFeatures::empty()))
            .insert_resource(scalability)
            .add_message::<StillShadowChanged>()
            .add_observer(left);
        let eye = Vec3::new(10.0, 20.0, 2.0);
        let disturb = move |mut frame: Local<u32>, mut lights: Query<&mut GlobalTransform, With<DirectionalLight>>, mut changed: MessageWriter<StillShadowChanged>| {
            *frame += 1;
            for mut light in &mut lights {
                *light = GlobalTransform::from_rotation(Quat::from_rotation_x(-0.9 + *frame as f32 * turn));
            }
            if change > 0.0 {
                changed.write(StillShadowChanged { low: eye - change / 2.0, high: eye + change / 2.0 });
            }
        };
        app.add_systems(Update, (disturb, follow_meshes, place_squares, render).chain());
        let camera = app.world_mut().spawn((Camera3d::default(), Camera::default(), DepthPrepass, GlobalTransform::from_translation(eye))).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, Vec::new());
        app.world_mut().spawn((DirectionalLight { shadow_maps_enabled: true, ..default() }, GlobalTransform::default(), cascades));
        let aabb = Aabb::from_min_max(Vec3::splat(-1.0), Vec3::splat(1.0));
        let mesh = |at: Vec3| (Mesh3d::default(), GlobalTransform::from_translation(at), aabb, InheritedVisibility::VISIBLE);
        let crate_ = app.world_mut().spawn((mesh(eye + Vec3::new(3.0, 0.0, -1.0)), Rests)).id();
        for index in 0..others {
            app.world_mut().spawn(mesh(Vec3::new((index % 20) as f32 * 3.0, (index / 20) as f32 * 3.0, 0.0)));
        }
        (0..5).for_each(|_| app.update());
        *app.world_mut().get_mut::<GlobalTransform>(crate_).unwrap() = GlobalTransform::from_translation(eye + Vec3::new(4.0, 1.0, -1.0));
        app.update();
        app.update();
        assert!(app.world().get::<Moves>(crate_).is_some());
        let rest = crate::virtual_shadows::Rest::default().frames();
        for frame in 0..rest + 1200 {
            app.update();
            if app.world().get::<Moves>(crate_).is_none() {
                // Some more, for the renderer to look at the pages.
                (0..30).for_each(|_| app.update());
                return frame.saturating_sub(rest);
            }
        }
        panic!("it never settles: the sun turns by {turn}, {change} m change, {others} others");
    }

    #[test]
    fn what_rests_settles_whatever_else_goes_on() {
        // Nothing else; a slow sun and a fast one, which has every page drawn again and again;
        // a place that changes in every frame, small and as large as the picture.
        for (turn, change) in [(0.0, 0.0), (1e-5, 0.0), (1e-3, 0.0), (0.0, 2.0), (1e-5, 2.0), (0.0, 60.0), (1e-3, 60.0)] {
            for others in [0, 600] {
                let frames = frames_to_settle(turn, change, others);
                assert!(frames < 200, "{frames} frames with a sun that turns by {turn}, {change} m that change and {others} others");
            }
        }
    }

    #[test]
    fn the_squares_take_the_place_of_the_cascades() {
        let mut world = World::new();
        world.init_resource::<VirtualSun>();
        world.init_resource::<Reports>();
        world.insert_resource(DirectionalLightShadowMap { size: 2048 });
        world.insert_resource(crate::virtual_shadows::ShadersReadPages { ready: true, ..default() });
        let mut scalability = RenderScalability::default();
        scalability.shadows.virtual_maps = true;
        world.insert_resource(scalability);
        let camera = world.spawn((Camera3d::default(), Camera::default(), GlobalTransform::from_xyz(10.0, 20.0, 2.0))).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![Cascade::default(); 4]);
        let sun = |illuminance| DirectionalLight { shadow_maps_enabled: true, illuminance, ..default() };
        let light = world.spawn((sun(100_000.0), GlobalTransform::default(), cascades)).id();
        let of_the_sun = |world: &World| world.get::<Cascades>(light).unwrap().cascades[&camera].len();
        // Without Facet's features the cascades stay.
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(of_the_sun(&world), 4);
        assert!(world.get::<VirtualShadowView>(camera).is_none());
        // With them but without a depth to know the pixels from, too.
        world.insert_resource(crate::facet::FacetSupport::lacking(bevy::render::settings::WgpuFeatures::empty()));
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(of_the_sun(&world), 4);
        // Then they are the squares, and with nothing on screen yet there are none.
        world.entity_mut(camera).insert(DepthPrepass);
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(of_the_sun(&world), 0);
        assert!(world.get::<VirtualShadowView>(camera).unwrap().squares.is_empty() && world.get::<VirtualSunLight>(light).is_some());
        // A weaker light with shadows keeps its cascades, and those of the sun are as many as
        // Bevy counts, so that the shaders find the others after them.
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![Cascade::default(); 2]);
        let moon = world.spawn((sun(1_000.0), GlobalTransform::default(), cascades)).id();
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(of_the_sun(&world), SQUARES);
        assert_eq!(world.get::<Cascades>(moon).unwrap().cascades[&camera].len(), 2);
        assert!(world.get::<VirtualSunLight>(moon).is_none());
        // Unless the camera does not see it.
        world.entity_mut(moon).insert(RenderLayers::layer(3));
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(of_the_sun(&world), 0);
    }
}
