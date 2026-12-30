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
/// page is drawn and still waits for Bevy's meshes.
pub(crate) struct Report {
    pub serial: u32,
    /// 512 words a level.
    pub waiting: Vec<u32>,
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
}

/// The pages of a report: the place of a page in the table of its level names one page of the
/// window the level had in that frame.
fn waiting_pages(report: &Report, windows: &[IVec2; LEVELS]) -> Vec<(u32, IVec2)> {
    let side = LEVEL_PAGES as i32;
    let mut pages = Vec::new();
    for (level, window) in windows.iter().enumerate() {
        for (word, bits) in report.waiting.iter().skip(level * 512).take(512).enumerate() {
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
        .map(|(entity, _, transform, _)| (entity, transform.translation()));
    for (entity, _, _, had) in &cameras {
        if had && chosen_camera.is_none_or(|(camera, _)| camera != entity) {
            commands.entity(entity).remove::<VirtualShadowView>();
        }
    }
    for (entity, .., had) in &lights {
        if had && chosen_light != Some(entity) {
            commands.entity(entity).remove::<VirtualSunLight>();
        }
    }
    let (Some(light), Some((camera, eye))) = (chosen_light, chosen_camera) else {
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
    let levels = sun.clipmap.update(eye, light_transform.rotation());

    // What the renderer knows by now.
    if let Some(report) = reports.0.lock().ok().and_then(|mut report| report.take())
        && let Some((_, windows)) = sun.windows.iter().find(|(of, _)| *of == report.serial)
    {
        sun.waiting = (report.serial, waiting_pages(&report, windows));
    }
    let known = sun.waiting.0;
    sun.asked.retain(|(asked, _)| serial.wrapping_sub(*asked) < PATIENCE && known.wrapping_sub(*asked) > u32::MAX / 2);
    let skip: Vec<Square> = sun.asked.iter().map(|(_, square)| *square).collect();
    let square_pages = (shadow_map.size as u32 / PAGE).clamp(1, LEVEL_PAGES);
    // As many squares as the light has cascades: Bevy makes a view for each.
    let most = config.bounds.len().min(bevy::pbr::MAX_CASCADES_PER_LIGHT);
    let meshes = scalability.as_ref().is_none_or(|scalability| scalability.shadows.virtual_meshes);
    let squares = if meshes { plan(&sun.waiting.1, &skip, most, square_pages) } else { Vec::new() };
    sun.asked.extend(squares.iter().map(|square| (serial, *square)));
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
    commands.entity(camera).insert(VirtualShadowView { serial, levels, squares, square_pages, meshes });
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
        assert_eq!(waiting_pages(&Report { serial: 7, waiting }, &windows), [(2, page)]);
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
