//! Lens flare and sun glare (`RenderSettings::lens_flare`), like the Lens
//! Flares of another engine.
//!
//! - **Ghosts and halo** come from the picture itself: whatever is brighter
//!   than `threshold` (a lamp, an emissive panel, the sun, a glint) is kept,
//!   shrunk to an eighth of the screen and blurred, then sampled again along
//!   the line through the screen centre (the reflections between the lens
//!   elements) and on a ring (the halo).
//! - **Glare**: a starburst around the sun, the brightest directional light.
//!   Its strength is the scene's brightness around the sun on screen, so a sun
//!   hidden behind geometry or clouds has none and the exposure is already in.
//!
//! Three passes in HDR after bloom and before tonemapping: bright parts to a
//! quarter of the screen, a quarter to an eighth, then the flare added to the
//! picture.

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
use bevy::render::texture::TextureCache;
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
    /// The sun on screen (uv), how much of it counts (0 with no sun, or
    /// behind the camera; fading out near the screen edges), the aspect ratio.
    sun: [f32; 4],
    /// Intensity, glare, glare size, ghosts.
    strength: [f32; 4],
    /// Ghost count, halo, threshold, one free.
    extra: [f32; 4],
    /// Tint of ghosts and halo, w free.
    tint: [f32; 4],
}

impl GpuLensFlare {
    fn new(s: &LensFlareSettings, sun: Option<(Vec2, f32)>, aspect: f32) -> Self {
        let tint = s.tint.to_linear();
        let (sun_uv, weight) = sun.unwrap_or((Vec2::splat(0.5), 0.0));
        Self {
            sun: [sun_uv.x, sun_uv.y, weight.clamp(0.0, 1.0), aspect.max(0.01)],
            strength: [s.intensity.max(0.0), s.glare.max(0.0), s.glare_size.clamp(0.01, 2.0), s.ghosts.max(0.0)],
            extra: [s.ghost_count.min(8) as f32, s.halo.max(0.0), s.threshold.max(0.0), 0.0],
            tint: [tint.red, tint.green, tint.blue, 0.0],
        }
    }
}

/// Where the sun (direction `to_sun`) falls on the screen of a camera, as uv,
/// and how much the glare counts: 0 behind the camera, fading out a little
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

/// The size of the flare textures for a screen of `size`: a quarter (bright
/// parts) and an eighth (blurred, what ghosts and halo sample).
fn flare_sizes(size: UVec2) -> (UVec2, UVec2) {
    let quarter = (size / 4).max(UVec2::ONE);
    (quarter, (quarter / 2).max(UVec2::ONE))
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
        let Some(settings) = settings else {
            entity.remove::<ViewLensFlare>();
            continue;
        };
        let viewport = camera.logical_viewport_size().unwrap_or(Vec2::ONE);
        let on_screen = sun.and_then(|to_sun| sun_on_screen(camera.clip_from_view() * transform.to_matrix().inverse(), to_sun));
        entity.insert(ViewLensFlare(GpuLensFlare::new(&settings.lens_flare, on_screen, viewport.x / viewport.y.max(1.0))));
    }
}

/// HDR, filterable, half the size of `Rgba32Float`.
const FLARE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

#[derive(Resource)]
struct LensFlareShader {
    /// Picture, sampler, values: the two passes that shrink the picture.
    shrink_layout: BindGroupLayoutDescriptor,
    /// The same and the blurred bright parts: the pass that adds the flare.
    compose_layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    sampler: Sampler,
}

#[derive(Resource, Default)]
struct LensFlarePipelines {
    bright: Option<CachedRenderPipelineId>,
    blur: Option<CachedRenderPipelineId>,
    compose: HashMap<TextureFormat, CachedRenderPipelineId>,
}

fn init_lens_flare(mut commands: Commands, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>, device: Res<RenderDevice>) {
    let float = || texture_2d(TextureSampleType::Float { filterable: true });
    commands.insert_resource(LensFlareShader {
        shrink_layout: BindGroupLayoutDescriptor::new(
            "lens_flare_shrink",
            &BindGroupLayoutEntries::sequential(ShaderStages::FRAGMENT, (float(), sampler(SamplerBindingType::Filtering), uniform_buffer_sized(false, None))),
        ),
        compose_layout: BindGroupLayoutDescriptor::new(
            "lens_flare",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (float(), sampler(SamplerBindingType::Filtering), uniform_buffer_sized(false, None), float()),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "lens_flare.wesl"),
        fullscreen: fullscreen.clone(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("lens_flare"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            ..default()
        }),
    });
}

impl LensFlareShader {
    fn pipeline(&self, label: &'static str, layout: &BindGroupLayoutDescriptor, entry: &'static str, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        }
    }
}

/// One fullscreen triangle into `destination`.
fn draw(ctx: &mut RenderContext, label: &'static str, pipeline: &RenderPipeline, bind_group: &BindGroup, destination: &TextureView) {
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: destination,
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
    pass.set_bind_group(0, bind_group, &[]);
    pass.draw(0..3, 0..1);
}

fn lens_flare(
    view: ViewQuery<(&ViewTarget, &ViewLensFlare)>,
    shader: Option<Res<LensFlareShader>>,
    mut pipelines: ResMut<LensFlarePipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut textures: ResMut<TextureCache>,
    mut ctx: RenderContext,
) {
    let (target, flare) = view.into_inner();
    let Some(shader) = shader else { return };
    let format = target.main_texture_format();
    let bright = *pipelines
        .bright
        .get_or_insert_with(|| pipeline_cache.queue_render_pipeline(shader.pipeline("lens_flare_bright", &shader.shrink_layout, "bright", FLARE_FORMAT)));
    let blur = *pipelines
        .blur
        .get_or_insert_with(|| pipeline_cache.queue_render_pipeline(shader.pipeline("lens_flare_blur", &shader.shrink_layout, "blur", FLARE_FORMAT)));
    let compose = *pipelines
        .compose
        .entry(format)
        .or_insert_with(|| pipeline_cache.queue_render_pipeline(shader.pipeline("lens_flare", &shader.compose_layout, "fragment", format)));
    let (Some(bright), Some(blur), Some(compose)) =
        (pipeline_cache.get_render_pipeline(bright), pipeline_cache.get_render_pipeline(blur), pipeline_cache.get_render_pipeline(compose))
    else {
        return;
    };

    let device = ctx.render_device().clone();
    let size = target.main_texture().size();
    let (quarter, eighth) = flare_sizes(UVec2::new(size.width, size.height));
    let mut flare_texture = |label: &'static str, size: UVec2| {
        textures.get(
            &device,
            TextureDescriptor {
                label: Some(label),
                size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: FLARE_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        )
    };
    let bright_texture = flare_texture("lens_flare_bright", quarter);
    let blur_texture = flare_texture("lens_flare_blur", eighth);
    let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("lens_flare_params"),
        contents: bytemuck::bytes_of(&flare.0),
        usage: BufferUsages::UNIFORM,
    });
    let shrink_layout = pipeline_cache.get_bind_group_layout(&shader.shrink_layout);

    // The bright parts of the picture, a quarter of its size.
    let group = device.create_bind_group(
        "lens_flare_bright",
        &shrink_layout,
        &BindGroupEntries::sequential((target.main_texture_view(), &shader.sampler, buffer.as_entire_binding())),
    );
    draw(&mut ctx, "lens_flare_bright", bright, &group, &bright_texture.default_view);
    // Blurred to an eighth.
    let group = device.create_bind_group(
        "lens_flare_blur",
        &shrink_layout,
        &BindGroupEntries::sequential((&bright_texture.default_view, &shader.sampler, buffer.as_entire_binding())),
    );
    draw(&mut ctx, "lens_flare_blur", blur, &group, &blur_texture.default_view);
    // Ghosts, halo and glare over the picture.
    let post = target.post_process_write();
    let group = device.create_bind_group(
        "lens_flare",
        &pipeline_cache.get_bind_group_layout(&shader.compose_layout),
        &BindGroupEntries::sequential((post.source, &shader.sampler, buffer.as_entire_binding(), &blur_texture.default_view)),
    );
    draw(&mut ctx, "lens_flare", compose, &group, post.destination);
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
        let settings = LensFlareSettings { ghost_count: 40, glare_size: 0.0, intensity: -1.0, threshold: -3.0, ..default() };
        let gpu = GpuLensFlare::new(&settings, Some((Vec2::ZERO, 2.0)), 0.0);
        assert_eq!(gpu.extra[0], 8.0);
        assert_eq!(gpu.extra[2], 0.0);
        assert_eq!(gpu.strength[0], 0.0);
        assert!(gpu.strength[2] > 0.0 && gpu.sun[2] == 1.0 && gpu.sun[3] > 0.0);
        assert_eq!(std::mem::size_of::<GpuLensFlare>(), 64);
    }

    #[test]
    fn without_the_sun_only_the_glare_goes() {
        // Ghosts and halo come from the picture: the flare stays, the sun's weight is 0.
        let gpu = GpuLensFlare::new(&LensFlareSettings::default(), None, 1.5);
        assert_eq!(gpu.sun[2], 0.0);
        assert!(gpu.strength[3] > 0.0 && gpu.extra[0] > 0.0);
    }

    #[test]
    fn flare_textures_shrink_and_never_vanish() {
        assert_eq!(flare_sizes(UVec2::new(1920, 1080)), (UVec2::new(480, 270), UVec2::new(240, 135)));
        assert_eq!(flare_sizes(UVec2::new(3, 1)), (UVec2::ONE, UVec2::ONE));
    }

    #[test]
    fn extraction_has_valid_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        let mut system = IntoSystem::into_system(extract_lens_flare);
        system.initialize(&mut world);
    }
}
