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

use bevy::camera::visibility::RenderLayers;
use bevy::pbr::{ExtractedClusterConfig, ExtractedDirectionalLight, MAX_CASCADES_PER_LIGHT, prepare_lights};
use bevy::prelude::*;
use bevy::render::camera::{SortedCameras, sort_cameras};
use bevy::render::sync_world::MainEntity;
use bevy::render::view::{RenderShadowMapVisibleEntities, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderSystems};

pub struct SunShadowsPlugin;

impl Plugin for SunShadowsPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app.add_systems(Render, wait_for_cascades.in_set(RenderSystems::CreateViews).after(sort_cameras).before(prepare_lights));
    }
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
    use bevy::camera::CameraOutputMode;
    use bevy::camera::primitives::Frustum;
    use bevy::light::CascadeShadowConfig;
    use bevy::light::cascade::Cascade;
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
