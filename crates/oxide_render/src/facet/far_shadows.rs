//! Shadow maps that are not drawn at every frame.
//!
//! In a wood the far cascades of the sun hold a hundred thousand trees, and drawing
//! them cost more than the picture itself. Their texels are tens of centimetres wide:
//! what moves out there cannot be seen from one frame to the next. So a far cascade is
//! drawn once every few frames, into a depth texture that stays; the frames in between
//! copy it into Bevy's shadow map.
//!
//! No frame may pay for the others: the far cascades take turns, one in each frame, and
//! the larger ones are drawn a piece of the plants at a time, into a second texture that
//! takes the place of the first when it is whole. So every frame has about the same work.
//!
//! For that the matrix of the cascade must stay too. Bevy fits a cascade to what the
//! camera sees, which changes as soon as the camera turns: a far one is fitted instead
//! to the ball around the camera that its slice sweeps while turning, with a margin for
//! walking. Bevy's own meshes, the terrain and what moves among Facet's instances are
//! drawn at every frame with that same matrix, and so stay up to date.
//!
//! Only with vegetation ([`FacetInstances`]) in the scene: elsewhere the cascades cost
//! little, and Bevy's fit makes a better use of their texels.

use std::collections::HashMap;

use bevy::light::cascade::Cascade;
use bevy::light::{CascadeShadowConfig, Cascades, DirectionalLightShadowMap};
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::view::RetainedViewEntity;

use super::FacetInstances;

/// Metres from the camera beyond which a cascade is far.
const FAR: f32 = 40.0;
/// Frames between two turns of the same cascade, at least.
const TURNS: u32 = 2;
/// The most pieces a cascade is drawn in.
const MOST_PIECES: u32 = 4;
/// Frames after which nothing is left in a map of what was drawn into it, when every cascade
/// but the first is far: from the first piece of a map to the last frame it is shown.
pub(crate) const MEMORY: u32 = 2 * (bevy::pbr::MAX_CASCADES_PER_LIGHT as u32 - 1) * MOST_PIECES;
/// How far the camera may go before the cascade follows, as a share of its reach.
const MARGIN: f32 = 0.05;
/// The same for a camera that goes very fast: the texels are wider, but the map lasts.
const MOST_MARGIN: f32 = 0.4;
/// How much the light may turn meanwhile, in radians.
const TURN: f32 = 0.01;

/// In how many turns a cascade that ends at this distance is drawn: the farther, the
/// more it holds, and the less can be seen of what moves in it.
fn pieces(end: f32) -> u32 {
    match end {
        ..150.0 => 1,
        ..600.0 => 2,
        _ => MOST_PIECES,
    }
}

/// The far cascades: what is shown of each, and what is being drawn.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct FarCascades {
    frame: u32,
    held: HashMap<RetainedViewEntity, Held>,
    /// Where each camera was, to know how fast it goes.
    eyes: HashMap<Entity, Vec3>,
}

#[derive(Clone)]
struct Held {
    shown: Shot,
    /// The one that will take its place, and the pieces of it already drawn.
    next: Option<(Shot, u32)>,
    /// How far the camera saw into the cascade in the last frame.
    reach: f32,
    texels: usize,
    work: Option<Work>,
    seen: u32,
}

/// The cascade of one drawing, and what it was made for.
#[derive(Clone)]
struct Shot {
    cascade: Cascade,
    /// Its ball.
    centre: Vec3,
    radius: f32,
    /// Where the camera was: the plants drawn are those of that place.
    eye: Vec3,
    light: Quat,
}

impl Shot {
    /// The camera is at `eye`, sees as far as `reach`, and goes on by `step` in each of the
    /// `frames` that a whole map takes, while its reach grows by `growth` (a zoom).
    fn new(eye: Vec3, step: Vec3, reach: f32, growth: f32, frames: u32, light: Quat, texels: usize) -> Self {
        // It will be shown from when it is whole to when the next one is: it is made for the
        // middle of that time, if the camera goes on, and holds the camera if it stops.
        let ahead = step * (1.5 * frames as f32);
        let reach = reach + (growth.max(0.0) * 2.0 * frames as f32).min(reach * MOST_MARGIN);
        let mut margin = MARGIN;
        while ahead.length() > reach * margin * 0.6 && margin < MOST_MARGIN {
            margin *= 2.0;
        }
        let centre = eye + ahead.clamp_length_max(reach * margin * 0.6);
        let radius = reach * (1.0 + margin);
        Self { cascade: ball_cascade(centre, radius, light, texels), centre, radius, eye, light }
    }

    /// Whether it still holds everything that can be seen from `eye`.
    fn covers(&self, eye: Vec3, light: Quat, reach: f32) -> bool {
        self.centre.distance(eye) + reach < self.radius * 0.99 && self.light.angle_between(light) < TURN
    }
}

/// What is to be drawn of a far cascade in this frame.
#[derive(Clone)]
pub(crate) struct Work {
    pub(crate) cascade: Cascade,
    pub(crate) eye: Vec3,
    pub(crate) piece: u32,
    pub(crate) of: u32,
}

impl Work {
    fn new(shot: &Shot, piece: u32, of: u32) -> Self {
        let mut cascade = shot.cascade.clone();
        crate::sun_shadows::raise(&mut cascade);
        Self { cascade, eye: shot.eye, piece, of }
    }
}

impl FarCascades {
    /// Whether this light view is a far cascade, and what there is to draw of it.
    pub(crate) fn work(&self, view: &RetainedViewEntity) -> Option<Option<&Work>> {
        self.held.get(view).map(|held| held.work.as_ref())
    }
}

/// `--facet-shadow-every-frame`: no far cascades, to compare.
#[derive(Resource)]
pub(crate) struct HoldFarCascades(pub bool);

/// Gives the far cascades the matrix of the map they are shown with, and says which
/// piece of the next one is to be drawn. After Bevy has built its own, before their
/// frusta.
pub(crate) fn hold_far_cascades(
    mut far: ResMut<FarCascades>,
    hold: Res<HoldFarCascades>,
    shadow_map: Res<DirectionalLightShadowMap>,
    plants: Query<(), With<FacetInstances>>,
    cameras: Query<(&GlobalTransform, &Projection)>,
    mut lights: Query<(Entity, &GlobalTransform, &DirectionalLight, &CascadeShadowConfig, &mut Cascades)>,
) {
    let far = &mut *far;
    far.frame = far.frame.wrapping_add(1);
    let frame = far.frame;
    if !hold.0 || plants.is_empty() {
        far.held.clear();
        far.eyes.clear();
        return;
    }
    let texels = shadow_map.size;
    let mut eyes = HashMap::new();
    for (light, light_transform, directional, config, mut cascades) in &mut lights {
        if !directional.shadow_maps_enabled {
            continue;
        }
        let rotation = light_transform.rotation();
        for (&camera, cascades) in cascades.cascades.iter_mut() {
            let Ok((transform, projection)) = cameras.get(camera) else { continue };
            let eye = transform.translation();
            let step = far.eyes.get(&camera).map_or(Vec3::ZERO, |before| eye - *before);
            eyes.insert(camera, eye);
            let is_far = |index: usize| index > 0 && config.bounds.get(index - 1).is_some_and(|near| *near >= FAR);
            let count = cascades.len().min(config.bounds.len());
            let turns = TURNS.max((0..count).filter(|&index| is_far(index)).count() as u32);
            for (rank, index) in (0..count).filter(|&index| is_far(index)).enumerate() {
                let corners = projection.get_frustum_corners(-config.bounds[index - 1], -config.bounds[index]);
                let reach = corners.iter().map(|corner| corner.length()).fold(0.0, f32::max);
                let key = RetainedViewEntity::new(light.into(), Some(camera.into()), index as u32);
                let pieces = pieces(config.bounds[index]);
                let held = far.held.remove(&key).filter(|held| held.texels == texels);
                // The reach changes with the angle of view: a zoom is a camera that moves, not
                // another cascade. (It was: a flight that began with three seconds of zoom drew
                // every far cascade whole at every frame of them.)
                let growth = held.as_ref().map_or(0.0, |held| reach - held.reach);
                let shot = |step: Vec3| Shot::new(eye, step, reach, growth, pieces * turns, rotation, texels);
                let mut held = match held {
                    Some(mut held) => {
                        held.work = None;
                        // One in each frame.
                        if frame % turns == rank as u32 % turns {
                            let (shot, done) = held.next.take().filter(|(_, done)| *done < pieces).unwrap_or_else(|| (shot(step), 0));
                            held.work = Some(Work::new(&shot, done, pieces));
                            if done + 1 == pieces {
                                held.shown = shot;
                            } else {
                                held.next = Some((shot, done + 1));
                            }
                        }
                        held
                    }
                    None => {
                        let shown = shot(Vec3::ZERO);
                        Held { work: Some(Work::new(&shown, 0, 1)), shown, next: None, reach, texels, seen: frame }
                    }
                };
                if !held.shown.covers(eye, rotation, reach) {
                    // A cut, or faster than was thought: everything at once.
                    held.shown = shot(Vec3::ZERO);
                    held.next = None;
                    held.work = Some(Work::new(&held.shown, 0, 1));
                }
                held.reach = reach;
                held.seen = frame;
                cascades[index] = held.shown.cascade.clone();
                far.held.insert(key, held);
            }
        }
    }
    far.eyes = eyes;
    far.held.retain(|_, held| held.seen == frame);
}

/// A cascade that holds the ball around `eye`, whichever way the camera looks. Made as
/// Bevy makes its own: a whole number of metres wide and moved by whole texels, or the
/// shadows would crawl.
fn ball_cascade(eye: Vec3, radius: f32, light: Quat, texels: usize) -> Cascade {
    let world_from_light = Mat4::from_quat(light);
    let light_from_world = world_from_light.transpose();
    let diameter = (radius * 2.0).ceil();
    let texel_size = diameter / texels as f32;
    let centre = light_from_world.transform_point3(eye);
    let near = Vec3::new(
        (centre.x / texel_size).floor() * texel_size,
        (centre.y / texel_size).floor() * texel_size,
        centre.z + radius,
    );
    let cascade_from_world = Mat4::from_cols(
        light_from_world.x_axis,
        light_from_world.y_axis,
        light_from_world.z_axis,
        (-near).extend(1.0),
    );
    let world_from_cascade =
        Mat4::from_cols(world_from_light.x_axis, world_from_light.y_axis, world_from_light.z_axis, world_from_light * near.extend(1.0));
    let clip_from_cascade = Mat4::from_cols(
        Vec4::new(2.0 / diameter, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / diameter, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 0.5 / radius, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 1.0),
    );
    Cascade { world_from_cascade, clip_from_cascade, clip_from_world: clip_from_cascade * cascade_from_world, texel_size }
}

/// The two depths of a far cascade: the one that is shown and the one being drawn.
pub(crate) struct FarShadowMap {
    size: UVec2,
    maps: [(TextureView, BindGroup); 2],
    shown: usize,
    /// The one that is shown has been drawn.
    whole: bool,
    /// Pieces of the other one.
    done: u32,
    unused: bool,
}

impl FarShadowMap {
    /// To be copied into the shadow map.
    pub(crate) fn copy(&self) -> Option<&BindGroup> {
        self.whole.then(|| &self.maps[self.shown].1)
    }

    /// To be drawn into.
    pub(crate) fn target(&self) -> &TextureView {
        &self.maps[1 - self.shown].0
    }

    fn drawn(&mut self, (piece, of): (u32, u32)) {
        self.done = piece + 1;
        if self.done == of {
            self.shown = 1 - self.shown;
            self.whole = true;
            self.done = 0;
        }
    }
}

/// What is to be drawn of a map: piece and pieces. A piece that comes when those before it
/// are missing (the pipelines were not ready, say) is left out, and the last one then draws
/// the whole; a map with nothing to show yet is drawn whole, at once.
fn next_piece(whole: bool, done: u32, work: Option<(u32, u32)>) -> Option<(u32, u32)> {
    match work {
        Some((piece, of)) if whole && (piece == 0 || piece == done) => Some((piece, of)),
        Some((piece, of)) if piece + 1 == of => Some((0, 1)),
        _ if !whole => Some((0, 1)),
        _ => None,
    }
}

#[derive(Resource, Default)]
pub(crate) struct FarShadowMaps(HashMap<RetainedViewEntity, FarShadowMap>);

impl FarShadowMaps {
    pub(crate) fn get(&self, view: &RetainedViewEntity) -> Option<&FarShadowMap> {
        self.0.get(view)
    }

    pub(crate) fn mark_drawn(&mut self, view: &RetainedViewEntity, piece: (u32, u32)) {
        if let Some(map) = self.0.get_mut(view) {
            map.drawn(piece);
        }
    }

    /// No light has a far cascade any more: their memory goes.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn begin(&mut self) {
        self.0.values_mut().for_each(|map| map.unused = true);
    }

    /// The piece to draw of a light view, if it is a far cascade (`Some`) and if there is
    /// one in this frame.
    pub(crate) fn prepare(
        &mut self,
        view: RetainedViewEntity,
        size: UVec2,
        cascades: &FarCascades,
        device: &RenderDevice,
        layout: &BindGroupLayout,
    ) -> Option<Option<(u32, u32)>> {
        let work = cascades.work(&view)?;
        if self.0.get(&view).is_none_or(|map| map.size != size) {
            let maps = [(); 2].map(|()| {
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("facet_far_shadow_map"),
                    size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: bevy::pbr::CORE_3D_SHADOW_MAP_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let depth = texture.create_view(&TextureViewDescriptor::default());
                let copy = device.create_bind_group("facet_far_shadow_copy", layout, &BindGroupEntries::with_indices(((36, &depth),)));
                (depth, copy)
            });
            self.0.insert(view, FarShadowMap { size, maps, shown: 0, whole: false, done: 0, unused: false });
        }
        let map = self.0.get_mut(&view)?;
        map.unused = false;
        Some(next_piece(map.whole, map.done, work.map(|work| (work.piece, work.of))))
    }

    pub(crate) fn finish(&mut self) {
        self.0.retain(|_, map| !map.unused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_far_cascade_holds_what_the_camera_sees_whichever_way_it_looks() {
        let projection = Projection::Perspective(PerspectiveProjection { fov: 1.0, aspect_ratio: 16.0 / 9.0, ..default() });
        let corners = projection.get_frustum_corners(-50.0, -200.0);
        let reach = corners.iter().map(|corner| corner.length()).fold(0.0, f32::max);
        let light = Quat::from_euler(EulerRot::XYZ, -0.7, 0.4, 0.2);
        let eye = Vec3::new(-522.0, -101.0, 45.0);
        let cascade = ball_cascade(eye, reach * (1.0 + MARGIN), light, 2048);
        // The camera has turned and walked since.
        for step in 0..32 {
            let turned = Quat::from_euler(EulerRot::ZYX, step as f32 * 0.7, step as f32 * 0.31, 0.0);
            let walked = eye + turned * Vec3::X * reach * MARGIN * 0.8;
            for corner in corners {
                let clip = cascade.clip_from_world.project_point3(walked + turned * Vec3::from(corner));
                assert!(clip.x.abs() <= 1.0 && clip.y.abs() <= 1.0 && (0.0..=1.0).contains(&clip.z), "outside: {clip}");
            }
        }
        // The inverse goes back where it came from.
        let there = cascade.world_from_cascade.transform_point3(Vec3::ZERO);
        assert!((cascade.clip_from_world.project_point3(there) - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-3);
    }

    /// A world with a sun of four cascades, the last two of them far, and vegetation.
    fn wood() -> (World, Entity, impl Fn(u32) -> RetainedViewEntity) {
        let mut world = World::new();
        world.init_resource::<FarCascades>();
        world.insert_resource(HoldFarCascades(true));
        world.insert_resource(DirectionalLightShadowMap { size: 2048 });
        let camera = world.spawn((GlobalTransform::default(), Projection::default())).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![Cascade::default(); 5]);
        let config = CascadeShadowConfig { bounds: vec![12.0, 50.0, 140.0, 400.0, 2000.0], overlap_proportion: 0.2, minimum_distance: 0.1 };
        let light = world
            .spawn((GlobalTransform::default(), DirectionalLight { shadow_maps_enabled: true, ..default() }, config, cascades))
            .id();
        (world, camera, move |index| RetainedViewEntity::new(light.into(), Some(camera.into()), index))
    }

    fn plants(world: &mut World) {
        world.spawn(FacetInstances {
            asset: default(),
            mesh: 0,
            material: default(),
            graph_material: None,
            instances: default(),
            cast_shadows: true,
            wind: 0.0,
            color_variation: 0.0,
            on_ground: default(),
            subsurface: 0.0,
        });
    }

    fn turn(world: &World, view: RetainedViewEntity) -> Option<Option<(u32, u32)>> {
        world.resource::<FarCascades>().work(&view).map(|work| work.map(|work| (work.piece, work.of)))
    }

    #[test]
    fn far_cascades_take_turns_a_piece_at_a_time() {
        let (mut world, camera, key) = wood();
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_far_cascades);
        // Without vegetation Bevy's cascades stay as they are.
        schedule.run(&mut world);
        assert!(turn(&world, key(3)).is_none());

        plants(&mut world);
        schedule.run(&mut world);
        assert_eq!((turn(&world, key(0)), turn(&world, key(1))), (None, None));
        for index in [2, 3, 4] {
            assert_eq!(turn(&world, key(index)), Some(Some((0, 1))), "new: whole, at once");
        }
        let mut drawn: [Vec<(u32, u32)>; 3] = default();
        for _ in 0..24 {
            schedule.run(&mut world);
            let now = [2, 3, 4].map(|index| turn(&world, key(index)).unwrap());
            assert_eq!(now.iter().flatten().count(), 1, "one in each frame, never more");
            for (drawn, now) in drawn.iter_mut().zip(now) {
                drawn.extend(now);
            }
        }
        assert_eq!(drawn[0], [(0, 1); 8]);
        assert_eq!(drawn[1], [(0, 2), (1, 2)].repeat(4));
        assert_eq!(drawn[2], [(0, 4), (1, 4), (2, 4), (3, 4)].repeat(2));
        // A cut: everything has to be drawn again.
        world.entity_mut(camera).insert(GlobalTransform::from_xyz(9000.0, 0.0, 0.0));
        schedule.run(&mut world);
        for index in [2, 3, 4] {
            assert_eq!(turn(&world, key(index)), Some(Some((0, 1))));
        }
    }

    #[test]
    fn a_flight_over_a_wood_never_draws_everything_at_once() {
        let (mut world, camera, key) = wood();
        plants(&mut world);
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_far_cascades);
        // Forty metres a second at sixty frames a second.
        for frame in 0..200 {
            let eye = Vec3::new(frame as f32 * 40.0 / 60.0, 0.0, 30.0);
            world.entity_mut(camera).insert(GlobalTransform::from_translation(eye));
            schedule.run(&mut world);
            if frame > 0 {
                let whole = [3, 4].map(|index| turn(&world, key(index)).unwrap()).into_iter().flatten().any(|(_, of)| of == 1);
                assert!(!whole, "at frame {frame}");
            }
            let far = world.resource::<FarCascades>();
            assert!(far.held.values().all(|held| held.shown.covers(eye, Quat::IDENTITY, held.reach)), "at frame {frame}");
        }
    }

    /// How many frames after the first draw a far cascade whole, of the ones drawn in pieces.
    fn frames_that_draw_everything(frames: u32, camera_at: impl Fn(f32) -> (Vec3, f32)) -> u32 {
        let (mut world, camera, key) = wood();
        plants(&mut world);
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_far_cascades);
        let mut whole = 0;
        for frame in 0..frames {
            let (eye, fov) = camera_at(frame as f32 / 60.0);
            let projection = Projection::Perspective(PerspectiveProjection { fov, aspect_ratio: 16.0 / 9.0, ..default() });
            world.entity_mut(camera).insert((GlobalTransform::from_translation(eye), projection));
            schedule.run(&mut world);
            let drawn = [3, 4].map(|index| turn(&world, key(index)).unwrap());
            whole += (frame > 0 && drawn.into_iter().flatten().any(|(_, of)| of == 1)) as u32;
            let far = world.resource::<FarCascades>();
            assert!(far.held.values().all(|held| held.shown.covers(eye, Quat::IDENTITY, held.reach)), "at frame {frame}");
        }
        whole
    }

    #[test]
    fn a_zoom_does_not_draw_everything_at_every_frame() {
        // Into the shot of a rail: three seconds of flight with the angle that opens slowly.
        let glide = |t: f32| (Vec3::X * 60.0 * t, 0.785 + 0.088 * (t / 3.0).min(1.0));
        assert_eq!(frames_that_draw_everything(240, glide), 0);
        // Aiming and back, a fifth of a second each: closing costs nothing, opening a few frames.
        let aim = |t: f32| (Vec3::ZERO, 1.2 - 0.6 * (t * 5.0).min(1.0) + 0.6 * ((t - 1.0) * 5.0).clamp(0.0, 1.0));
        assert_eq!(frames_that_draw_everything(60, aim), 0);
        let frames = frames_that_draw_everything(120, aim);
        assert!(frames <= 4, "{frames} frames");
    }

    #[test]
    fn a_very_fast_flight_does_not_draw_everything_at_every_frame() {
        // Three hundred metres a second, that begin and end at once.
        let flight = |t: f32| (Vec3::X * 300.0 * (t - 0.5).clamp(0.0, 1.5), 0.8);
        let frames = frames_that_draw_everything(180, flight);
        assert!(frames <= 3, "{frames} frames");
    }

    #[test]
    fn a_map_is_shown_only_when_all_its_pieces_are_there() {
        let map = |whole| (whole, 0);
        // What `FarShadowMap::turn` and `drawn` do, without a graphics card.
        let turn = |(whole, done): (bool, u32), work| next_piece(whole, done, work);
        assert_eq!(turn(map(true), Some((0, 4))), Some((0, 4)));
        assert_eq!(turn((true, 1), Some((1, 4))), Some((1, 4)));
        assert_eq!(turn(map(true), None), None);
        // The pieces before it are missing: the last one draws the whole.
        assert_eq!(turn(map(true), Some((2, 4))), None);
        assert_eq!(turn((true, 2), Some((3, 4))), Some((0, 1)));
        // Nothing to show yet: the whole, now.
        assert_eq!(turn(map(false), None), Some((0, 1)));
        assert_eq!(turn(map(false), Some((0, 4))), Some((0, 1)));
        assert_eq!(turn(map(false), Some((0, 1))), Some((0, 1)));
    }
}
