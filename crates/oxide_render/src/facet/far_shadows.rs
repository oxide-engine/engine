//! Shadow maps that are not drawn at every frame.
//!
//! In a wood the far cascades of the sun hold a hundred thousand trees, and drawing
//! them cost more than the picture itself. Their texels are tens of centimetres wide:
//! what moves out there cannot be seen from one frame to the next. So a far cascade is
//! drawn once every few frames, each one in a frame of its own, into a depth texture
//! that stays; the frames in between copy it into Bevy's shadow map.
//!
//! For that the matrix of the cascade must stay too. Bevy fits a cascade to what the
//! camera sees, which changes as soon as the camera turns: a far one is fitted instead
//! to the ball around the camera that its slice sweeps while turning, with a margin for
//! walking. Bevy's own meshes and the terrain are drawn at every frame with that same
//! matrix, and so stay up to date.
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
/// Frames between two drawings: of the first far cascade, and of those beyond.
const PERIODS: [u32; 2] = [3, 6];
/// How far the camera may go before the cascade follows, as a share of its reach.
const MARGIN: f32 = 0.04;
/// How much the light may turn meanwhile, in radians.
const TURN: f32 = 0.01;

/// The far cascades, as they were when they were last drawn.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct FarCascades {
    frame: u32,
    held: HashMap<RetainedViewEntity, Held>,
}

#[derive(Clone)]
struct Held {
    cascade: Cascade,
    eye: Vec3,
    reach: f32,
    light: Quat,
    texels: usize,
    drawn: u32,
    seen: u32,
}

impl FarCascades {
    /// Whether this light view is a far cascade, and whether this is a frame to draw it.
    pub(crate) fn redraws(&self, view: &RetainedViewEntity) -> Option<bool> {
        self.held.get(view).map(|held| held.drawn == self.frame)
    }
}

/// `--facet-shadow-every-frame`: no far cascades, to compare.
#[derive(Resource)]
pub(crate) struct HoldFarCascades(pub bool);

/// Gives the far cascades the matrix they were last drawn with, or a new one when it is
/// their turn. After Bevy has built its own, before their frusta.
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
        return;
    }
    for (light, light_transform, directional, config, mut cascades) in &mut lights {
        if !directional.shadow_maps_enabled {
            continue;
        }
        for (&camera, cascades) in cascades.cascades.iter_mut() {
            let Ok((transform, projection)) = cameras.get(camera) else { continue };
            let (eye, rotation) = (transform.translation(), light_transform.rotation());
            let mut rank = 0;
            for (index, cascade) in cascades.iter_mut().enumerate().skip(1) {
                if config.bounds.get(index - 1).is_none_or(|near| *near < FAR) {
                    continue;
                }
                let corners = projection.get_frustum_corners(-config.bounds[index - 1], -config.bounds[index]);
                let reach = corners.iter().map(|corner| corner.length()).fold(0.0, f32::max);
                let key = RetainedViewEntity::new(light.into(), Some(camera.into()), index as u32);
                let period = PERIODS[rank.min(PERIODS.len() - 1)];
                let good = far.held.get(&key).is_some_and(|held| {
                    held.reach == reach
                        && held.texels == shadow_map.size
                        && held.eye.distance(eye) < reach * MARGIN * 0.8
                        && held.light.angle_between(rotation) < TURN
                });
                // Each in a frame of its own: 0, 1, 2… of its period.
                if !good || frame % period == rank as u32 % period {
                    let cascade = ball_cascade(eye, reach * (1.0 + MARGIN), rotation, shadow_map.size);
                    let held = Held { cascade, eye, reach, light: rotation, texels: shadow_map.size, drawn: frame, seen: frame };
                    far.held.insert(key, held);
                }
                if let Some(held) = far.held.get_mut(&key) {
                    held.seen = frame;
                    *cascade = held.cascade.clone();
                }
                rank += 1;
            }
        }
    }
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

/// The depth of a far cascade, kept from one drawing to the next.
pub(crate) struct FarShadowMap {
    size: UVec2,
    pub(crate) depth: TextureView,
    pub(crate) copy: BindGroup,
    /// To be drawn in this frame.
    pub(crate) redraw: bool,
    /// Drawn at least once.
    pub(crate) drawn: bool,
    unused: bool,
}

#[derive(Resource, Default)]
pub(crate) struct FarShadowMaps(HashMap<RetainedViewEntity, FarShadowMap>);

impl FarShadowMaps {
    pub(crate) fn get(&self, view: &RetainedViewEntity) -> Option<&FarShadowMap> {
        self.0.get(view)
    }

    pub(crate) fn mark_drawn(&mut self, view: &RetainedViewEntity) {
        if let Some(map) = self.0.get_mut(view) {
            map.drawn = true;
        }
    }

    pub(crate) fn begin(&mut self) {
        self.0.values_mut().for_each(|map| map.unused = true);
    }

    /// The map of a light view, if it is a far cascade.
    pub(crate) fn prepare(
        &mut self,
        view: RetainedViewEntity,
        size: UVec2,
        cascades: &FarCascades,
        device: &RenderDevice,
        layout: &BindGroupLayout,
    ) -> Option<&FarShadowMap> {
        let turn = cascades.redraws(&view)?;
        if self.0.get(&view).is_none_or(|map| map.size != size) {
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
            self.0.insert(view, FarShadowMap { size, depth, copy, redraw: true, drawn: false, unused: false });
        }
        let map = self.0.get_mut(&view)?;
        map.redraw = turn || !map.drawn;
        map.unused = false;
        Some(map)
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

    #[test]
    fn far_cascades_take_turns() {
        let mut world = World::new();
        world.init_resource::<FarCascades>();
        world.insert_resource(HoldFarCascades(true));
        world.insert_resource(DirectionalLightShadowMap { size: 2048 });
        let camera = world.spawn((GlobalTransform::default(), Projection::default())).id();
        let mut cascades = Cascades::default();
        cascades.cascades.insert(camera, vec![Cascade::default(); 4]);
        let config = CascadeShadowConfig { bounds: vec![12.0, 50.0, 200.0, 800.0], overlap_proportion: 0.2, minimum_distance: 0.1 };
        let light = world
            .spawn((GlobalTransform::default(), DirectionalLight { shadow_maps_enabled: true, ..default() }, config, cascades))
            .id();
        let key = |index| RetainedViewEntity::new(light.into(), Some(camera.into()), index);
        let mut schedule = Schedule::default();
        schedule.add_systems(hold_far_cascades);
        // Without vegetation Bevy's cascades stay as they are.
        schedule.run(&mut world);
        assert!(world.resource::<FarCascades>().redraws(&key(3)).is_none());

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
        schedule.run(&mut world);
        let far = world.resource::<FarCascades>();
        assert_eq!((far.redraws(&key(0)), far.redraws(&key(1))), (None, None));
        assert_eq!((far.redraws(&key(2)), far.redraws(&key(3))), (Some(true), Some(true)), "new: both at once");
        let mut drawn = [0, 0];
        for _ in 0..12 {
            schedule.run(&mut world);
            let far = world.resource::<FarCascades>();
            let now = [2, 3].map(|index| far.redraws(&key(index)) == Some(true));
            assert!(!(now[0] && now[1]), "two far cascades in one frame");
            drawn = [drawn[0] + now[0] as u32, drawn[1] + now[1] as u32];
        }
        assert_eq!(drawn, [4, 2]);
        // A cut: everything has to be drawn again.
        world.entity_mut(camera).insert(GlobalTransform::from_xyz(900.0, 0.0, 0.0));
        schedule.run(&mut world);
        let far = world.resource::<FarCascades>();
        assert_eq!((far.redraws(&key(2)), far.redraws(&key(3))), (Some(true), Some(true)));
    }
}
