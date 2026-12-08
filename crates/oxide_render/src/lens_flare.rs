//! Lens flare and sun glare (`RenderSettings::lens_flare`), like the Lens
//! Flares of another engine: a starburst glare around the sun, a halo ring and ghosts
//! (the reflections between lens elements) along the line from the sun through
//! the screen centre.
//!
//! A fullscreen pass in HDR after bloom and before tonemapping. The sun's
//! position on screen comes from the brightest directional light; how strong
//! the flare is comes from the scene itself, averaged around that position,
//! so a sun hidden behind geometry or clouds gives no flare and the exposure
//! is already in.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::light::DirectionalLight;
use bevy::platform::collections::HashMap;
use bevy::post_process::bloom::bloom;
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::ViewTarget;
use bevy::render::{Extract, ExtractSchedule, RenderApp, RenderStartup};
use bytemuck::{Pod, Zeroable};

use crate::settings::{LensFlareSettings, RenderInternal, RenderSettings};

pub struct LensFlarePlugin;

impl Plugin for LensFlarePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "lens_flare.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<LensFlarePipelines>()
            .add_systems(RenderStartup, init_lens_flare)
            .add_systems(ExtractSchedule, extract_lens_flare)
            .add_systems(Core3d, lens_flare.after(bloom).before(tonemapping).in_set(Core3dSystems::PostProcess));
    }
}

/// The flare of a view, in shader values.
#[derive(Component, Clone, Copy)]
struct ViewLensFlare(GpuLensFlare);

/// `LensFlare` in `lens_flare.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Debug)]
struct GpuLensFlare {
    /// The sun on screen (uv), how much of it counts (in front of the camera,
    /// near the screen), the aspect ratio.
    sun: [f32; 4],
    /// Intensity, glare, glare size, ghosts.
    strength: [f32; 4],
    /// Ghost count, halo, two free.
    extra: [f32; 4],
    /// Tint of ghosts and halo, w free.
    tint: [f32; 4],
}

impl GpuLensFlare {
    fn new(s: &LensFlareSettings, sun_uv: Vec2, weight: f32, aspect: f32) -> Self {
        let tint = s.tint.to_linear();
        Self {
            sun: [sun_uv.x, sun_uv.y, weight.clamp(0.0, 1.0), aspect.max(0.01)],
            strength: [s.intensity.max(0.0), s.glare.max(0.0), s.glare_size.clamp(0.01, 2.0), s.ghosts.max(0.0)],
            extra: [s.ghost_count.min(8) as f32, s.halo.max(0.0), 0.0, 0.0],
            tint: [tint.red, tint.green, tint.blue, 0.0],
        }
    }
}

/// Where the sun (direction `to_sun`) falls on the screen of a camera, as uv,
/// and how much the flare counts: 0 behind the camera, fading out a little
/// beyond the screen edges.
pub fn sun_on_screen(clip_from_world: Mat4, to_sun: Vec3) -> Option<(Vec2, f32)> {
    let clip = clip_from_world * to_sun.extend(0.0);
    if clip.w <= 1e-5 {
        return None;
    }
    let ndc = clip.truncate().truncate() / clip.w;
    let uv = Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let outside = (uv - Vec2::splat(0.5)).abs().max_element() - 0.5;
    let weight = 1.0 - (outside / 0.25).clamp(0.0, 1.0);
    (weight > 0.0).then_some((uv, weight))
}

#[allow(clippy::type_complexity)]
fn extract_lens_flare(
    mut commands: Commands,
    cameras: Extract<Query<(RenderEntity, &Camera, &GlobalTransform, Option<&RenderSettings>, Option<&crate::view_style::ViewStyle>), (With<Camera3d>, Without<RenderInternal>)>>,
    globals: Extract<Query<(Entity, &RenderSettings), Without<Camera>>>,
    lights: Extract<Query<(&DirectionalLight, &GlobalTransform, &ViewVisibility)>>,
) {
    let global = globals.iter().min_by_key(|(entity, _)| *entity).map(|(_, s)| s);
    // The sun: the brightest visible directional light, as for the sky.
    let sun = lights
        .iter()
        .filter(|(light, _, visible)| visible.get() && light.illuminance > 0.0)
        .max_by(|a, b| a.0.illuminance.total_cmp(&b.0.illuminance))
        .map(|(_, transform, _)| transform.back().as_vec3());
    for (render_entity, camera, transform, own, style) in &cameras {
        let Ok(mut entity) = commands.get_entity(render_entity) else { continue };
        let lit = style.is_none_or(|style| *style == crate::view_style::ViewStyle::Lit);
        let settings = own.or(global).filter(|s| camera.is_active && lit && s.lens_flare.enabled && s.lens_flare.intensity > 0.0);
        let viewport = camera.logical_viewport_size().unwrap_or(Vec2::ONE);
        let on_screen = sun.and_then(|to_sun| sun_on_screen(camera.clip_from_view() * transform.to_matrix().inverse(), to_sun));
        match (settings, on_screen) {
            (Some(settings), Some((uv, weight))) => {
                entity.insert(ViewLensFlare(GpuLensFlare::new(&settings.lens_flare, uv, weight, viewport.x / viewport.y.max(1.0))));
            }
            _ => {
                entity.remove::<ViewLensFlare>();
            }
        }
    }
}

#[derive(Resource)]
struct LensFlareShader {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    sampler: Sampler,
}

#[derive(Resource, Default)]
struct LensFlarePipelines(HashMap<TextureFormat, CachedRenderPipelineId>);

fn init_lens_flare(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>, device: Res<RenderDevice>) {
    commands.insert_resource(LensFlareShader {
        layout: BindGroupLayoutDescriptor::new(
            "lens_flare",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    uniform_buffer_sized(false, None),
                ),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "lens_flare.wesl"),
        fullscreen: fullscreen.clone(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("lens_flare"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
}

fn lens_flare(
    view: ViewQuery<(&ViewTarget, &ViewLensFlare)>,
    shader: Option<Res<LensFlareShader>>,
    mut pipelines: ResMut<LensFlarePipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, flare) = view.into_inner();
    let Some(shader) = shader else { return };
    let format = target.main_texture_format();
    let id = *pipelines.0.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("lens_flare".into()),
            layout: vec![shader.layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let device = ctx.render_device().clone();
    let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("lens_flare_params"),
        contents: bytemuck::bytes_of(&flare.0),
        usage: BufferUsages::UNIFORM,
    });
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "lens_flare",
        &pipeline_cache.get_bind_group_layout(&shader.layout),
        &BindGroupEntries::sequential((post.source, &shader.sampler, buffer.as_entire_binding())),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("lens_flare"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sun_on_screen() {
        // A camera at the origin looking down -Z with a 90° field of view.
        use bevy::camera::CameraProjection as _;
        let projection = bevy::camera::PerspectiveProjection { fov: std::f32::consts::FRAC_PI_2, aspect_ratio: 1.0, ..default() }.get_clip_from_view();
        let (centre, weight) = sun_on_screen(projection, Vec3::NEG_Z).unwrap();
        assert!((centre - Vec2::splat(0.5)).length() < 1e-4 && weight == 1.0);
        // Up and to the right is up and to the right on screen (uv y goes down).
        let (corner, _) = sun_on_screen(projection, Vec3::new(0.5, 0.5, -1.0).normalize()).unwrap();
        assert!(corner.x > 0.5 && corner.y < 0.5);
        // Behind the camera, or far outside the screen: no flare.
        assert!(sun_on_screen(projection, Vec3::Z).is_none());
        assert!(sun_on_screen(projection, Vec3::new(5.0, 0.0, -1.0).normalize()).is_none());
    }

    #[test]
    fn shader_values_stay_in_range() {
        let settings = LensFlareSettings { ghost_count: 40, glare_size: 0.0, intensity: -1.0, ..default() };
        let gpu = GpuLensFlare::new(&settings, Vec2::ZERO, 2.0, 0.0);
        assert_eq!(gpu.extra[0], 8.0);
        assert_eq!(gpu.strength[0], 0.0);
        assert!(gpu.strength[2] > 0.0 && gpu.sun[2] == 1.0 && gpu.sun[3] > 0.0);
        assert_eq!(std::mem::size_of::<GpuLensFlare>(), 64);
    }

    #[test]
    fn extraction_has_valid_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_lens_flare);
        system.initialize(&mut world);
    }
}
