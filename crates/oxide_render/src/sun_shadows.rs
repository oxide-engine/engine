//! The shadows of a sun may be switched on at any moment.
//!
//! Bevy (0.20.1) computes the cascades of a directional light, and what each of
//! them sees, in `PostUpdate`, and only for the lights that have shadows on at that
//! point. An edit from the editor arrives after it and before the extraction: the
//! renderer then finds a light with shadows, without cascades for the camera or
//! without the lists of what they see, and panics. The same happens to a sun that
//! never had shadows, and to one whose shadows come back after the view changed
//! (Play, Look Through) while they were off.
//!
//! Such a light goes through that one frame without shadows, as in the frame
//! before; in the next one everything is there.
//!
//! The sun is a disc, not a point: what is far above the ground leaves a soft shadow,
//! what touches it a sharp one. The size is that of Bevy's `SunDisk` (the one drawn in
//! the sky; the Earth's by default) and the filter is `shaders/sun_shadow.wesl`, which
//! takes the place of the one Bevy keeps behind `experimental_pbr_pcss` (see the patches
//! in `axes`). It measures how high what casts the shadow is, so the shadow maps must
//! hold it at its height: see [`raise_cascades`].
//!
//! How many cascades a sun has is the engine's choice, not the level's. A level says how
//! far the shadows reach and where the first cascade ends (`CascadeShadowConfig`); with the
//! four cascades of a template a valley of three kilometres had one from 380 m on, with
//! texels of four metres, and no shadow of a tree in it. [`split`] adds cascades until none
//! is more than [`DEEPER`] times as deep as the one before, up to `r.shadows.sun_cascades`
//! (Bevy allows four: `third_party/bevy_pbr` ten). What the level asked for stays in the
//! component for who reads and saves it: [`split_sun_cascades`] writes the engine's bounds
//! before Bevy builds the cascades, [`give_back_what_was_asked`] takes them away at the end
//! of the frame, and they are lent again while Bevy copies the lights for the renderer
//! ([`lend_engine_cascades`]).

use bevy::camera::visibility::RenderLayers;
use bevy::light::cascade::Cascade;
use bevy::light::{CascadeShadowConfig, Cascades, SimulationLightSystems, SunDisk};
use bevy::pbr::{ExtractedClusterConfig, ExtractedDirectionalLight, MAX_CASCADES_PER_LIGHT, extract_lights, prepare_lights};
use bevy::prelude::*;
use bevy::render::camera::{SortedCameras, sort_cameras};
use bevy::render::sync_world::MainEntity;
use bevy::render::view::{RenderShadowMapVisibleEntities, RetainedViewEntity};
use bevy::render::{Extract, ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};

use crate::scalability::RenderScalability;
use crate::virtual_shadows::VirtualSunLight;

/// Metres above what the camera sees where a cascade still tells the heights apart. Bevy
/// ends it at the top of what is seen, and flattens there the crowns that cast the shadow.
const HEADROOM: f32 = 60.0;

/// How many times as deep as the one before a cascade may be. Its texels are as many
/// times larger: with five to eight, as four cascades over a landscape gave, the shadows
/// turned into blots where a cascade ended, and then were not there at all.
const DEEPER: f32 = 3.0;

pub struct SunShadowsPlugin;

impl Plugin for SunShadowsPlugin {
    fn build(&self, app: &mut App) {
        // Bevy reads the bounds more than once in `PostUpdate` (what each cascade sees is
        // listed by their number): they go back when all of it is over, before the editor
        // asks (`RemoteLast`, after `Last`).
        app.add_systems(Last, give_back_what_was_asked).add_systems(
            PostUpdate,
            (
                split_sun_cascades.before(SimulationLightSystems::UpdateDirectionalLightCascades),
                raise_cascades.after(SimulationLightSystems::UpdateDirectionalLightCascades).before(SimulationLightSystems::UpdateLightFrusta),
            ),
        );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<SoftSun>()
            .add_systems(ExtractSchedule, (extract_soft_sun, lend_engine_cascades.before(extract_lights), take_back_engine_cascades.after(extract_lights)))
            .add_systems(Render, (wait_for_cascades.after(sort_cameras), give_the_sun_its_size).before(prepare_lights).in_set(RenderSystems::CreateViews));
    }
}

/// `r.shadows.soft_sun`.
#[derive(Resource, Default)]
struct SoftSun(bool);

fn extract_soft_sun(scalability: Extract<Option<Res<RenderScalability>>>, mut soft: ResMut<SoftSun>) {
    soft.0 = scalability.as_ref().is_none_or(|s| s.shadows.soft_sun);
}

/// Half the angle of the sun, as the shader wants it: its tangent.
fn give_the_sun_its_size(soft: Res<SoftSun>, mut lights: Query<&mut ExtractedDirectionalLight>) {
    for mut light in &mut lights {
        // `SunDisk::OFF` takes the disc off the sky, not the size off the light.
        let angle = if light.sun_disk_angular_size > 0.0 { light.sun_disk_angular_size } else { SunDisk::EARTH.angular_size };
        light.soft_shadow_size = soft.0.then(|| (angle.min(0.5) * 0.5).tan());
    }
}

/// The bounds of the cascades the engine gave a sun, for the renderer, and what its level
/// asked for while the component holds the engine's.
#[derive(Component, Clone, Default)]
pub(crate) struct EngineCascades {
    bounds: Vec<f32>,
    asked: Vec<f32>,
}

/// The bounds of the cascades of a sun whose level asks for `asked`: as far as its last
/// one times `distance`, the first as asked, and as many as it takes for none to be more
/// than [`DEEPER`] times as deep as the one before, `most` at most. Never fewer than asked,
/// if `most` allows, and what already is as the engine would make it stays as it is.
pub(crate) fn split(asked: &[f32], most: usize, distance: f32) -> Vec<f32> {
    let (Some(&first), Some(&last)) = (asked.first(), asked.last()) else { return Vec::new() };
    let most = most.clamp(1, MAX_CASCADES_PER_LIGHT);
    let far = last * distance;
    let first = first.min(far);
    if !(first > 0.0 && far.is_finite()) {
        return asked.to_vec();
    }
    // A hair less than a whole number of steps is that number: 10 m to 270 m are three.
    let steps = ((far / first).ln() / DEEPER.ln() - 1e-4).ceil().max(0.0) as usize;
    let count = (steps + 1).max(asked.len()).min(most);
    if count == asked.len() && distance == 1.0 {
        return asked.to_vec();
    }
    if count == 1 {
        return vec![far];
    }
    (0..count).map(|index| first * (far / first).powf(index as f32 / (count - 1) as f32)).collect()
}

/// Gives every sun the cascades of the engine, and keeps what its level asked for.
pub(crate) fn split_sun_cascades(
    mut commands: Commands,
    scalability: Option<Res<RenderScalability>>,
    mut lights: Query<(Entity, &mut CascadeShadowConfig, Option<&mut EngineCascades>), With<DirectionalLight>>,
) {
    let (most, distance) = scalability.as_ref().map_or((MAX_CASCADES_PER_LIGHT, 1.0), |s| (s.shadows.sun_cascades as usize, s.shadows.sun_distance));
    for (entity, mut config, engine) in &mut lights {
        let bounds = split(&config.bounds, most, distance);
        // Not a change of the level: who watches the component must not see one at every frame.
        let asked = std::mem::replace(&mut config.bypass_change_detection().bounds, bounds.clone());
        match engine {
            Some(mut engine) => {
                if engine.bounds != bounds {
                    engine.bounds = bounds;
                }
                engine.bypass_change_detection().asked = asked;
            }
            // The cascades of this frame are still those asked for: in the next one.
            None => {
                config.bypass_change_detection().bounds = asked;
                commands.entity(entity).try_insert(EngineCascades::default());
            }
        }
    }
}

/// Puts back what the level asked for, once Bevy is done with the lights of the frame: the
/// editor and a save read that.
pub(crate) fn give_back_what_was_asked(mut lights: Query<(&mut CascadeShadowConfig, &mut EngineCascades)>) {
    for (mut config, mut engine) in &mut lights {
        if !engine.bounds.is_empty() {
            config.bypass_change_detection().bounds = std::mem::take(&mut engine.bypass_change_detection().asked);
        }
    }
}

/// While Bevy copies the lights for the renderer the component holds the bounds of the
/// cascades that were built: it copies them with the cascades, and lists what each sees. A sun
/// with a virtual shadow map has squares of pages in the place of the cascades, always as many
/// however many cascades its level asks for: Bevy draws one for each bound, and none without.
fn lend_engine_cascades(
    mut main: ResMut<MainWorld>,
    mut lights: Local<Option<QueryState<(&'static mut CascadeShadowConfig, &'static mut EngineCascades, Has<VirtualSunLight>)>>>,
) {
    let lights = lights.get_or_insert_with(|| main.query());
    for (mut config, mut engine, virtual_sun) in lights.iter_mut(&mut main) {
        if !engine.bounds.is_empty() {
            let mut bounds = engine.bounds.clone();
            if virtual_sun {
                bounds.resize(crate::virtual_shadows::SQUARES, 1.0);
            }
            engine.bypass_change_detection().asked = std::mem::replace(&mut config.bypass_change_detection().bounds, bounds);
        }
    }
}

fn take_back_engine_cascades(mut main: ResMut<MainWorld>, mut lights: Local<Option<QueryState<(&'static mut CascadeShadowConfig, &'static mut EngineCascades)>>>) {
    let lights = lights.get_or_insert_with(|| main.query());
    for (mut config, mut engine) in lights.iter_mut(&mut main) {
        if !engine.bounds.is_empty() {
            config.bypass_change_detection().bounds = std::mem::take(&mut engine.bypass_change_detection().asked);
        }
    }
}

/// Moves the beginning of the cascades up by [`HEADROOM`], after Bevy and Facet
/// (`hold_far_cascades`) have built them.
pub(crate) fn raise_cascades(mut lights: Query<&mut Cascades>) {
    for mut cascades in &mut lights {
        cascades.cascades.values_mut().flatten().for_each(raise);
    }
}

/// Moves the beginning of a cascade up.
pub(crate) fn raise(cascade: &mut Cascade) {
    // Depth is 0 at the far end and 1 at the beginning.
    let length = 1.0 / cascade.clip_from_world.row(2).truncate().length();
    let shrink = Mat4::from_scale(Vec3::new(1.0, 1.0, length / (length + HEADROOM)));
    cascade.clip_from_cascade = shrink * cascade.clip_from_cascade;
    cascade.clip_from_world = shrink * cascade.clip_from_world;
}

/// Switches off, for this frame, the shadows that Bevy has not prepared for every
/// view that would draw them.
fn wait_for_cascades(
    mut lights: Query<(&MainEntity, &mut ExtractedDirectionalLight, &RenderLayers, Option<&RenderShadowMapVisibleEntities>)>,
    cameras: Res<SortedCameras>,
    // The views of `prepare_lights`.
    views: Query<(Entity, &MainEntity, Option<&RenderLayers>), (With<Camera3d>, With<ExtractedClusterConfig>)>,
) {
    for (light_entity, mut light, light_layers, visible) in &mut lights {
        if !light.shadow_maps_enabled {
            continue;
        }
        let ready = cameras.0.iter().filter_map(|camera| views.get(camera.entity).ok()).all(|(view, camera, layers)| {
            !light_layers.intersects(layers.unwrap_or_default()) || is_ready(&light, *light_entity, visible, view, *camera)
        });
        if !ready {
            light.shadow_maps_enabled = false;
        }
    }
}

/// Whether the light has the cascades of this view, and the lists of what they see.
fn is_ready(
    light: &ExtractedDirectionalLight,
    light_entity: MainEntity,
    visible: Option<&RenderShadowMapVisibleEntities>,
    view: Entity,
    camera: MainEntity,
) -> bool {
    let (Some(cascades), Some(frusta), Some(visible)) = (light.cascades.get(&view), light.frusta.get(&view), visible) else {
        return false;
    };
    let count = cascades.len().min(frusta.len()).min(light.cascade_shadow_config.bounds.len()).min(MAX_CASCADES_PER_LIGHT);
    (0..count as u32).all(|index| visible.subviews.contains_key(&RetainedViewEntity::new(light_entity, Some(camera), index)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::{CameraOutputMode, CameraProjection, OrthographicProjection};
    use bevy::camera::primitives::Frustum;
    use bevy::light::CascadeShadowConfig;
    use bevy::light::cluster::Clusters;
    use bevy::render::camera::SortedCamera;

    const CASCADES: usize = 3;

    /// A render world with a camera, and a sun with shadows whose data is missing.
    struct Scene {
        world: World,
        sun: Entity,
        camera: Entity,
    }

    impl Scene {
        fn new() -> Self {
            let mut world = World::new();
            world.insert_resource(SortedCameras(Vec::new()));
            let sun = world
                .spawn((
                    MainEntity::from(Entity::from_raw_u32(500).unwrap()),
                    RenderLayers::layer(0),
                    ExtractedDirectionalLight {
                        color: LinearRgba::WHITE,
                        illuminance: 1.0,
                        transform: default(),
                        shadow_maps_enabled: true,
                        contact_shadows_enabled: false,
                        volumetric: false,
                        affects_lightmapped_mesh_diffuse: false,
                        shadow_depth_bias: 0.0,
                        shadow_normal_bias: 0.0,
                        cascade_shadow_config: CascadeShadowConfig { bounds: vec![10.0; CASCADES], overlap_proportion: 0.2, minimum_distance: 0.1 },
                        cascades: default(),
                        frusta: default(),
                        soft_shadow_size: None,
                        occlusion_culling: false,
                        sun_disk_angular_size: 0.0,
                        sun_disk_intensity: 0.0,
                    },
                ))
                .id();
            let mut scene = Self { world, sun, camera: Entity::PLACEHOLDER };
            scene.camera = scene.add_camera(600, 0);
            scene
        }

        fn add_camera(&mut self, main: u32, layer: usize) -> Entity {
            let camera = self
                .world
                .spawn((
                    MainEntity::from(Entity::from_raw_u32(main).unwrap()),
                    Camera3d::default(),
                    RenderLayers::layer(layer),
                    ExtractedClusterConfig::from(&Clusters::default()),
                ))
                .id();
            let sorted = SortedCamera { entity: camera, order: 0, target: None, output_mode: CameraOutputMode::default() };
            self.world.resource_mut::<SortedCameras>().0.push(sorted);
            camera
        }

        fn give_cascades(&mut self, camera: Entity) {
            let mut light = self.world.get_mut::<ExtractedDirectionalLight>(self.sun).unwrap();
            light.cascades.insert(camera, vec![Cascade::default(); CASCADES]);
            light.frusta.insert(camera, vec![Frustum::default(); CASCADES]);
        }

        fn give_lists(&mut self, camera: Entity) {
            let main = |world: &World, entity| *world.get::<MainEntity>(entity).unwrap();
            let (sun, camera) = (main(&self.world, self.sun), main(&self.world, camera));
            let mut lists = self.world.get::<RenderShadowMapVisibleEntities>(self.sun).cloned().unwrap_or_default();
            for index in 0..CASCADES as u32 {
                lists.subviews.insert(RetainedViewEntity::new(sun, Some(camera), index), default());
            }
            self.world.entity_mut(self.sun).insert(lists);
        }

        /// Whether the shadows are drawn in a frame with this data.
        fn draws(&mut self) -> bool {
            // As the extraction does at every frame.
            self.world.get_mut::<ExtractedDirectionalLight>(self.sun).unwrap().shadow_maps_enabled = true;
            self.world.run_system_cached(wait_for_cascades).unwrap();
            self.world.get::<ExtractedDirectionalLight>(self.sun).unwrap().shadow_maps_enabled
        }
    }

    #[test]
    fn the_cascade_systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(split_sun_cascades).initialize(&mut world);
        IntoSystem::into_system(give_back_what_was_asked).initialize(&mut world);
        IntoSystem::into_system(lend_engine_cascades).initialize(&mut world);
        IntoSystem::into_system(take_back_engine_cascades).initialize(&mut world);
    }

    #[test]
    fn no_cascade_is_much_deeper_than_the_one_before() {
        // The valley of the Landscape template: four cascades became six.
        let valley = split(&[14.0, 70.0, 380.0, 3000.0], 10, 1.0);
        assert_eq!(valley.len(), 6, "{valley:?}");
        assert!(valley[0] == 14.0 && (valley[5] - 3000.0).abs() < 0.01, "{valley:?}");
        assert!(valley.windows(2).all(|pair| pair[1] / pair[0] <= DEEPER + 1e-3), "{valley:?}");
        // What a template asks for within 150 m is already fine, and stays.
        let room = [10.0, 24.66212, 60.82202, 149.99998];
        assert_eq!(split(&room, 8, 1.0), room);
        // Never more than the limit, down to one cascade, and never more than Bevy can hold.
        let low = split(&[14.0, 70.0, 380.0, 3000.0], 3, 1.0);
        assert!(low.len() == 3 && low[0] == 14.0 && (low[1] - 204.94).abs() < 0.01 && (low[2] - 3000.0).abs() < 0.01, "{low:?}");
        assert_eq!(split(&room, 1, 1.0), [149.99998]);
        assert!(split(&[0.5, 100000.0], 64, 1.0).len() <= MAX_CASCADES_PER_LIGHT);
        // Half as far: the cascades it takes for that.
        let near = split(&[14.0, 70.0, 380.0, 3000.0], 8, 0.5);
        assert!(near.len() == 6 && near[0] == 14.0 && (near[5] - 1500.0).abs() < 0.01, "{near:?}");
        assert!(split(&[], 8, 1.0).is_empty());
    }

    #[test]
    fn a_virtual_sun_has_a_view_for_each_square() {
        let asked = vec![10.0, 40.0, 150.0];
        let mut main = MainWorld::default();
        let light = (DirectionalLight::default(), CascadeShadowConfig { bounds: asked.clone(), overlap_proportion: 0.2, minimum_distance: 0.1 });
        let [sun, moon] = [(); 2].map(|()| main.spawn(light.clone()).id());
        main.entity_mut(sun).insert(VirtualSunLight);
        for _ in 0..2 {
            main.run_system_cached(split_sun_cascades).unwrap();
            main.run_system_cached(give_back_what_was_asked).unwrap();
        }
        let mut world = World::new();
        world.insert_resource(main);
        let bounds = |world: &World, light| world.resource::<MainWorld>().get::<CascadeShadowConfig>(light).unwrap().bounds.clone();
        world.run_system_cached(lend_engine_cascades).unwrap();
        assert_eq!(bounds(&world, sun).len(), crate::virtual_shadows::SQUARES);
        assert_eq!(bounds(&world, moon), split(&asked, MAX_CASCADES_PER_LIGHT, 1.0));
        world.run_system_cached(take_back_engine_cascades).unwrap();
        assert_eq!((bounds(&world, sun), bounds(&world, moon)), (asked.clone(), asked));
    }

    #[test]
    fn the_level_keeps_the_cascades_it_asked_for() {
        let mut world = World::new();
        let asked = vec![14.0, 70.0, 380.0, 3000.0];
        let sun = world.spawn((DirectionalLight::default(), CascadeShadowConfig { bounds: asked.clone(), overlap_proportion: 0.2, minimum_distance: 0.1 })).id();
        let bounds = |world: &World| world.get::<CascadeShadowConfig>(sun).unwrap().bounds.clone();
        // The first frame is still as asked.
        world.run_system_cached(split_sun_cascades).unwrap();
        assert_eq!(bounds(&world), asked);
        world.run_system_cached(give_back_what_was_asked).unwrap();
        // From the second one Bevy builds the cascades of the engine...
        world.run_system_cached(split_sun_cascades).unwrap();
        assert_eq!(bounds(&world).len(), 6);
        assert_eq!(world.get::<EngineCascades>(sun).unwrap().bounds, bounds(&world));
        // ...and who reads the level afterwards finds what it asked for.
        world.run_system_cached(give_back_what_was_asked).unwrap();
        assert_eq!(bounds(&world), asked);
        // An edit of the level is what is asked from then on.
        world.get_mut::<CascadeShadowConfig>(sun).unwrap().bounds = vec![10.0, 30.0];
        world.run_system_cached(split_sun_cascades).unwrap();
        world.run_system_cached(give_back_what_was_asked).unwrap();
        assert_eq!(bounds(&world), [10.0, 30.0]);
        assert_eq!(world.get::<EngineCascades>(sun).unwrap().bounds, [10.0, 30.0]);
    }

    #[test]
    fn the_shader_of_the_sun_is_valid() {
        let source = format!(
            "struct Globals {{ frame_count: u32 }} struct View {{ mip_bias: f32 }}
            @group(0) @binding(0) var directional_shadow_textures: texture_depth_2d_array;
            @group(0) @binding(1) var directional_shadow_textures_comparison_sampler: sampler_comparison;
            @group(0) @binding(2) var<uniform> globals: Globals; @group(0) @binding(3) var<uniform> view: View;
            const PI_2: f32 = 6.2831855; fn interleaved_gradient_noise(at: vec2<f32>, frame: u32) -> f32 {{ return at.x; }}
            fn sample_shadow_map_castano_thirteen(at: vec2<f32>, depth: f32, layer: i32) -> f32 {{ return depth; }}\n{}",
            include_str!("shaders/sun_shadow.wesl").replace("view_bindings::", "").replace("utils::", "")
        );
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    #[test]
    fn a_cascade_tells_heights_apart_above_what_is_seen() {
        let mut world = World::new();
        // Looking down from 20 m, 50 m deep.
        let projection = OrthographicProjection { near: 0.0, far: 50.0, area: Rect::new(-5.0, -5.0, 5.0, 5.0), ..OrthographicProjection::default_3d() };
        let clip = projection.get_clip_from_view() * Transform::from_xyz(0.0, 0.0, 20.0).looking_to(Vec3::NEG_Z, Vec3::X).to_matrix().inverse();
        let cascade = Cascade { clip_from_cascade: clip, clip_from_world: clip, ..default() };
        let camera = world.spawn_empty().id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![cascade]);
        let sun = world.spawn(cascades).id();
        world.run_system_cached(raise_cascades).unwrap();
        let clip = world.get::<Cascades>(sun).unwrap().cascades[&camera][0].clip_from_world;
        let depth = |z: f32| clip.project_point3(Vec3::new(1.0, 2.0, z)).z;
        assert!((depth(-30.0)).abs() < 1e-5, "the far end stays: {}", depth(-30.0));
        assert!((depth(20.0 + HEADROOM) - 1.0).abs() < 1e-5, "{}", depth(20.0 + HEADROOM));
        assert_eq!(clip.project_point3(Vec3::new(5.0, 0.0, 0.0)).truncate().length(), 1.0, "as wide as before");
    }

    #[test]
    fn the_sun_has_the_size_of_its_disc() {
        let mut scene = Scene::new();
        let mut size = |soft: bool, disc: f32| {
            scene.world.insert_resource(SoftSun(soft));
            scene.world.get_mut::<ExtractedDirectionalLight>(scene.sun).unwrap().sun_disk_angular_size = disc;
            scene.world.run_system_cached(give_the_sun_its_size).unwrap();
            scene.world.get::<ExtractedDirectionalLight>(scene.sun).unwrap().soft_shadow_size
        };
        assert_eq!(size(false, 0.01), None);
        assert!((size(true, 0.0).unwrap() - 0.00465).abs() < 1e-4, "the sun of the Earth");
        assert!((size(true, 0.1).unwrap() - 0.05).abs() < 1e-3);
    }

    #[test]
    fn shadows_wait_for_their_cascades() {
        let mut scene = Scene::new();
        let camera = scene.camera;
        // A sun that never had shadows: no cascades at all.
        assert!(!scene.draws());
        // Switched off and on: the cascades of before, the lists emptied.
        scene.give_cascades(camera);
        assert!(!scene.draws());
        scene.world.entity_mut(scene.sun).insert(RenderShadowMapVisibleEntities::default());
        assert!(!scene.draws());
        // The next frame.
        scene.give_lists(camera);
        assert!(scene.draws());
    }

    #[test]
    fn only_the_views_the_light_reaches_count() {
        let mut scene = Scene::new();
        let camera = scene.camera;
        scene.give_cascades(camera);
        scene.give_lists(camera);
        // A camera on a layer without this light never gets its shadows.
        scene.add_camera(601, 5);
        assert!(scene.draws());
        // Play: another camera draws, and the cascades are those of the first one.
        let game = scene.add_camera(602, 0);
        assert!(!scene.draws());
        scene.give_cascades(game);
        assert!(!scene.draws());
        scene.give_lists(game);
        assert!(scene.draws());
    }
}
