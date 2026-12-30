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
//! **A sun that turns** a little at a time keeps its pages ([`Clipmap`]), and what they hold
//! goes off little by little. So while it turns the pages on screen are drawn again in turn,
//! a square at a time: Bevy draws its meshes into the square and Facet draws the same pages
//! in the same frame, so that a page is never without its ground. The faster the sun, the
//! more squares a frame ([`pace`]).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use bevy::light::cascade::Cascade;
use bevy::light::{CascadeShadowConfig, Cascades, DirectionalLightShadowMap};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_component::ExtractComponent;

use super::clipmap::{Clipmap, LEVEL_PAGES, LEVELS, Levels, PAGE, texel};
use crate::scalability::RenderScalability;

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
    /// From this one on the squares are of pages that are drawn again because the sun turned:
    /// Facet draws them again too.
    pub refresh_from: usize,
    /// From this one on the squares hold Bevy's meshes that move, and only those
    /// (`movers.rs`): they go into the pages of what moves.
    pub moving_from: usize,
    /// What stands still is changing in this frame: batches of foliage came, went or were
    /// made again.
    pub churn: bool,
    /// Pages along the side of a square.
    pub square_pages: u32,
    /// Whether Bevy's meshes are drawn at all (`r.shadows.virtual_meshes`): without them a
    /// page has everything as soon as Facet is in it.
    pub meshes: bool,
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

/// What the renderer says of a frame: for each level, a bit for each place of its table whose
/// page is drawn and still waits for Bevy's meshes, and one for each whose page a pixel asked
/// for.
pub(crate) struct Report {
    pub serial: u32,
    /// 512 words a level.
    pub waiting: Vec<u32>,
    pub asked: Vec<u32>,
}

/// From the renderer to here.
#[derive(Resource, Clone, Default)]
pub(crate) struct Reports(pub Arc<Mutex<Option<Report>>>);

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
    /// The pages on screen, by the last report.
    on_screen: Vec<(u32, IVec2)>,
    /// The epoch of the light and the direction towards it in the last frame, to say by how
    /// much it jumped.
    towards: Option<(u32, Vec3)>,
    /// The light and the camera of this frame, and the first of the squares of what moves.
    drawn: Option<(Entity, Entity, usize)>,
    /// The sun turned since the last round of drawing again began: another is owed.
    turned: bool,
    /// The squares of this round still to draw again, and how many it had.
    round: (VecDeque<Square>, usize),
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

/// Chooses the sun and the camera of the virtual shadow map, moves the levels with the
/// camera, and puts the squares of this frame in the place of the cascades of the sun. After
/// Bevy has built its cascades and the others have changed them, before their frusta.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_squares(
    mut commands: Commands,
    scalability: Option<Res<RenderScalability>>,
    support: Option<Res<crate::facet::FacetSupport>>,
    mut sun: ResMut<VirtualSun>,
    reports: Res<Reports>,
    moving_meshes: Option<Res<super::movers::MeshShadows>>,
    (batches, mut batches_gone): (Query<(), Changed<crate::facet::FacetInstances>>, RemovedComponents<crate::facet::FacetInstances>),
    shadow_map: Res<DirectionalLightShadowMap>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Has<VirtualShadowView>), With<Camera3d>>,
    mut lights: Query<(Entity, &GlobalTransform, &DirectionalLight, &CascadeShadowConfig, &mut Cascades, Has<VirtualSunLight>)>,
) {
    let enabled = scalability.as_ref().is_some_and(|scalability| scalability.shadows.virtual_maps) && support.is_some_and(|support| support.supported());
    let chosen_light = lights
        .iter()
        .filter(|(_, _, light, ..)| enabled && light.shadow_maps_enabled)
        .max_by(|a, b| a.2.illuminance.total_cmp(&b.2.illuminance))
        .map(|(entity, ..)| entity);
    // The camera that draws the most pixels.
    let chosen_camera = cameras
        .iter()
        .filter(|(_, camera, ..)| chosen_light.is_some() && camera.is_active)
        .max_by_key(|(entity, camera, ..)| (camera.physical_viewport_size().map_or(0, |size| size.x * size.y), std::cmp::Reverse(*entity)))
        .map(|(entity, camera, transform, _)| {
            // The size of one of its pixels a metre away.
            let rows = camera.physical_viewport_size().map_or(1080.0, |size| size.y as f32);
            (entity, transform.translation(), 2.0 / (camera.clip_from_view().y_axis.y.abs() * rows).max(1e-6))
        });
    for (entity, _, _, had) in &cameras {
        if had && chosen_camera.is_none_or(|(camera, ..)| camera != entity) {
            commands.entity(entity).remove::<VirtualShadowView>();
        }
    }
    for (entity, .., had) in &lights {
        if had && chosen_light != Some(entity) {
            commands.entity(entity).remove::<VirtualSunLight>();
        }
    }
    let (Some(light), Some((camera, eye, pixel))) = (chosen_light, chosen_camera) else {
        if sun.serial != 0 && scalability.as_ref().is_some_and(|scalability| scalability.shadows.virtual_stats) {
            info!("virtual shadows: no sun or no camera in this frame, the levels start over");
        }
        *sun = default();
        return;
    };
    let Ok((_, light_transform, _, config, mut cascades, had)) = lights.get_mut(light) else { return };
    if !had {
        commands.entity(light).insert(VirtualSunLight);
    }
    let sun = &mut *sun;
    sun.serial = sun.serial.wrapping_add(1);
    let serial = sun.serial;
    let before = sun.towards;
    let levels = sun.clipmap.update(eye, light_transform.rotation(), pixel);
    sun.towards = Some((levels.light_epoch, levels.axes.towards()));
    if let Some((epoch, towards)) = before
        && epoch != levels.light_epoch
        && scalability.as_ref().is_some_and(|scalability| scalability.shadows.virtual_stats)
    {
        // (The chord: an angle this small is below what `angle_between` tells apart.)
        info!("virtual shadows: the sun jumped by {:.6} radians in a frame, a pixel is {pixel:.6} wide", (towards - levels.axes.towards()).length());
    }

    // What the renderer knows by now.
    if let Some(report) = reports.0.lock().ok().and_then(|mut report| report.take())
        && let Some((_, windows)) = sun.windows.iter().find(|(of, _)| *of == report.serial)
    {
        sun.waiting = (report.serial, pages_of(&report.waiting, windows));
        sun.on_screen = pages_of(&report.asked, windows);
    }
    let known = sun.waiting.0;
    sun.asked.retain(|(asked, _)| serial.wrapping_sub(*asked) < PATIENCE && known.wrapping_sub(*asked) > u32::MAX / 2);
    let skip: Vec<Square> = sun.asked.iter().map(|(_, square)| *square).collect();
    let square_pages = (shadow_map.size as u32 / PAGE).clamp(1, LEVEL_PAGES);
    // As many squares as the light has cascades: Bevy makes a view for each.
    let most = config.bounds.len().min(bevy::pbr::MAX_CASCADES_PER_LIGHT);
    let meshes = scalability.as_ref().is_none_or(|scalability| scalability.shadows.virtual_meshes);
    // A sun that turns: the pages on screen are drawn again in turn. A round begun is ended,
    // so that when the sun stops every page is of where it stopped. The round comes before
    // the pages that wait: it makes its pages whole too, and a page that is not drawn again
    // in time is thrown away and waits, which would leave the round even less room.
    // The same when what stands still changes without saying where: the batches of foliage
    // are made again by the hundred while the camera moves, most of them the same plants
    // with more or less detail, some of them plants that were not there. A round shows
    // those within a third of a second, and no page is ever without its ground.
    let churn = !batches.is_empty() || batches_gone.read().count() > 0;
    sun.turned |= levels.turn > 0.0 || churn;
    if sun.round.0.is_empty() && std::mem::take(&mut sun.turned) {
        sun.round.0 = squares_over(&sun.on_screen, square_pages).into();
        sun.round.1 = sun.round.0.len();
    }
    // Bevy's meshes that move come first of all: they are drawn at every frame.
    let movers = match (&moving_meshes, &scalability) {
        (Some(moving), Some(scalability)) if meshes && scalability.shadows.virtual_moving_pages > 0 => {
            let finest = super::clipmap::level_not_finer(scalability.shadows.virtual_moving_finest_texel);
            super::movers::squares_of_movers(&levels, &moving.moving, eye, pixel, finest, square_pages, MOVER_SQUARES.min(most.saturating_sub(1)))
        }
        _ => Vec::new(),
    };
    let most = most - movers.len();
    let again = pace(sun.round.1, levels.turn, pixel).min(most).min(sun.round.0.len());
    let again: Vec<Square> = sun.round.0.drain(..again).collect();
    let mut squares = if meshes { plan(&sun.waiting.1, &skip, most - again.len(), square_pages) } else { Vec::new() };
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
    for (of, cascades) in cascades.cascades.iter_mut() {
        cascades.clear();
        if *of == camera {
            cascades.extend(squares.iter().map(|square| cascade(&levels, square, square_pages)));
        }
    }
    commands.entity(camera).insert(VirtualShadowView { serial, levels, squares, refresh_from, moving_from, churn, square_pages, meshes });
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn the_squares_take_the_place_of_the_cascades() {
        let mut world = World::new();
        world.init_resource::<VirtualSun>();
        world.init_resource::<Reports>();
        world.insert_resource(DirectionalLightShadowMap { size: 2048 });
        let mut scalability = RenderScalability::default();
        scalability.shadows.virtual_maps = true;
        world.insert_resource(scalability);
        let camera = world.spawn((Camera3d::default(), Camera::default(), GlobalTransform::from_xyz(10.0, 20.0, 2.0))).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![Cascade::default(); 4]);
        let config = CascadeShadowConfig { bounds: vec![10.0, 30.0, 90.0, 270.0], overlap_proportion: 0.2, minimum_distance: 0.1 };
        let light = world.spawn((DirectionalLight { shadow_maps_enabled: true, ..default() }, GlobalTransform::default(), config, cascades)).id();
        // Without Facet's features the cascades stay.
        world.run_system_cached(place_squares).unwrap();
        assert_eq!(world.get::<Cascades>(light).unwrap().cascades[&camera].len(), 4);
        assert!(world.get::<VirtualShadowView>(camera).is_none());
    }
}
