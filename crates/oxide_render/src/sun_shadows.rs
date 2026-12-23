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

use bevy::camera::visibility::RenderLayers;
use bevy::light::cascade::Cascade;
use bevy::light::{Cascades, SimulationLightSystems, SunDisk};
use bevy::pbr::{ExtractedClusterConfig, ExtractedDirectionalLight, MAX_CASCADES_PER_LIGHT, prepare_lights};
use bevy::prelude::*;
use bevy::render::camera::{SortedCameras, sort_cameras};
use bevy::render::sync_world::MainEntity;
use bevy::render::view::{RenderShadowMapVisibleEntities, RetainedViewEntity};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};

use crate::scalability::RenderScalability;

/// Metres above what the camera sees where a cascade still tells the heights apart. Bevy
/// ends it at the top of what is seen, and flattens there the crowns that cast the shadow.
const HEADROOM: f32 = 60.0;

pub struct SunShadowsPlugin;

impl Plugin for SunShadowsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            raise_cascades.after(SimulationLightSystems::UpdateDirectionalLightCascades).before(SimulationLightSystems::UpdateLightFrusta),
        );
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.init_resource::<SoftSun>().add_systems(ExtractSchedule, extract_soft_sun).add_systems(
            Render,
            (wait_for_cascades.after(sort_cameras), give_the_sun_its_size).before(prepare_lights).in_set(RenderSystems::CreateViews),
        );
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
