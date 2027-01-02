//! Temporal antialiasing and upscaling: the frames that were drawn before smooth the edges
//! of this one and, with a [`ViewResolution`](crate::view_resolution::ViewResolution) on the
//! same camera, fill in the pixels that it leaves out.
//!
//! It takes the place of Bevy's `taa`, which lets woods in the wind flicker. When it
//! upscales, up to there the camera draws in few pixels; from
//! there on (bloom, tone mapping, sharpening, grain, the interface of the game) it works on
//! a picture as large as the window. Bevy prepares one picture per camera, as large as the
//! camera: [`prepare_output`] has it prepare a second one, of the size of the window, and
//! [`temporal_upscale`] puts it in the place of the first halfway through the frame.
//!
//! It needs the camera to be alone on its target and to fill it. Otherwise Bevy's `taa`
//! stays, and the picture is drawn in few pixels up to its end and enlarged
//! (`view_resolution`).

use bevy::anti_alias::taa::temporal_anti_alias;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::diagnostic::FrameCount;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, TemporalJitter};
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::prepare_assets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, GpuImage, TextureCache};
use bevy::render::view::{ExtractedView, ViewTarget, prepare_view_attachments, prepare_view_targets};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

pub struct TemporalUpscalePlugin;

impl Plugin for TemporalUpscalePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "temporal_upscale.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<UpscalePipelines>()
            .add_systems(RenderStartup, init_shader)
            .add_systems(bevy::render::ExtractSchedule, extract_falloff)
            .add_systems(
                Render,
                (
                    prepare_output
                        .in_set(RenderSystems::PrepareViews)
                        .after(prepare_view_attachments)
                        .after(prepare_assets::<GpuImage>)
                        .before(prepare_view_targets),
                    prepare_history.in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(Core3d, temporal_upscale.after(temporal_anti_alias).in_set(Core3dSystems::EarlyPostProcess));
    }
}

/// On the renderer's copy of a camera whose frames add up over time.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct TemporalUpscale {
    /// The size of the window.
    pub output: UVec2,
    /// The last frame it was drawn in: after a pause there is no history.
    pub frame: u32,
    /// The frames before are of something else.
    pub reset: bool,
    /// FSR puts the frames together ([`crate::fsr`]), and not the pass of this file.
    pub fsr: bool,
    pub stand: Stand,
}

/// Where a camera was in the last frame, to know a cut that nobody told of: a player put
/// somewhere else, a camera of the editor sent to another place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Stand {
    at: Vec3,
    /// How far it goes in a frame, in metres. It is forgotten over some frames: a camera that
    /// moves only at the steps of the physics stands still between them. So a second cut in the
    /// five frames after one is taken for a run.
    pace: f32,
}

impl Stand {
    /// A step shorter than this is never a cut, in metres: most of what is seen stays in sight.
    const CUT: f32 = 5.0;
    /// Nor is one that is less than this many times as long as those before it: something fast
    /// goes on, or the frame was a slow one.
    const TIMES: f32 = 8.0;
    /// What is left of the pace after a frame.
    const KEPT: f32 = 0.7;

    pub fn new(at: Vec3) -> Self {
        Self { at, pace: 0.0 }
    }

    /// The stand of this frame, and whether the camera was cut to it. A turn is not looked at:
    /// what comes into the picture has no history to read, and the rest is followed exactly.
    pub fn step(self, at: Vec3) -> (Self, bool) {
        let step = self.at.distance(at);
        let cut = step > Self::CUT && step > self.pace * Self::TIMES;
        (Self { at, pace: step.max(self.pace * Self::KEPT) }, cut)
    }
}

/// The picture as large as the window.
#[derive(Component)]
pub(crate) struct OutputTarget(ViewTarget);

#[derive(Component)]
pub(crate) struct UpscaleHistory {
    write: CachedTexture,
    read: CachedTexture,
    /// Where something thinner than a pixel was seen (`held` in the shader).
    held_write: CachedTexture,
    held_read: CachedTexture,
}

/// Where in its pixel the scene is sampled in a frame, from -0.5 to 0.5: the sequence of
/// Halton, so that few frames already cover the pixel. The fewer the pixels drawn, the
/// longer it takes to pass over each pixel of the window.
pub(crate) fn jitter(frame: u32, scale: f32) -> Vec2 {
    let length = (8.0 / (scale * scale)).ceil().clamp(8.0, 64.0) as u32;
    halton(frame % length + 1) - 0.5
}

/// A point of the sequence of Halton in bases 2 and 3, from 1 on.
pub(crate) fn halton(index: u32) -> Vec2 {
    let of = |base: u32| {
        let (mut index, mut fraction, mut value) = (index, 1.0, 0.0);
        while index > 0 {
            fraction /= base as f32;
            value += fraction * (index % base) as f32;
            index /= base;
        }
        value
    };
    Vec2::new(of(2), of(3))
}

/// Puts the picture as large as the window in the place of the one the scene was drawn in, and
/// gives that one back: who comes after works on the large one. Drawn as large as the window,
/// there is only one.
pub(crate) fn enlarge_target(
    target: &mut ViewTarget,
    extracted: &mut ExtractedView,
    output: Option<&OutputTarget>,
    size: UVec2,
) -> Option<TextureView> {
    output.map(|output| {
        let drawn = target.main_texture_view().clone();
        *target = output.0.clone();
        // Who comes after measures the picture with this (automatic exposure).
        extracted.viewport = UVec4::from((UVec2::ZERO, size));
        drawn
    })
}

/// Has Bevy make the pictures of the upscaled cameras in the size of the window, before it
/// makes those they are drawn in.
fn prepare_output(world: &mut World, mut cameras: Local<Option<QueryState<(Entity, &'static mut ExtractedCamera, Option<&'static TemporalUpscale>)>>>) {
    let cameras = cameras.get_or_insert_with(|| world.query());
    // Drawn as large as the window, one picture is enough.
    let enlarged = |camera: &ExtractedCamera, upscale: Option<&TemporalUpscale>| {
        upscale.map(|upscale| upscale.output).filter(|output| camera.physical_target_size != Some(*output))
    };
    if !cameras.iter(world).any(|(_, camera, upscale)| enlarged(camera, upscale).is_some()) {
        return;
    }
    // Without a size a camera is skipped.
    let sizes: Vec<(Entity, Option<UVec2>, bool)> = cameras
        .iter_mut(world)
        .map(|(entity, mut camera, upscale)| {
            let output = enlarged(&camera, upscale);
            (entity, std::mem::replace(&mut camera.physical_target_size, output), output.is_some())
        })
        .collect();
    if let Err(error) = world.run_system_cached(prepare_view_targets) {
        error_once!("temporal upscaling: {error}");
    }
    for (entity, size, upscaled) in sizes {
        let mut entity = world.entity_mut(entity);
        if upscaled && let Some(target) = entity.take::<ViewTarget>() {
            entity.insert(OutputTarget(target));
        }
        if let Some(mut camera) = entity.get_mut::<ExtractedCamera>() {
            camera.physical_target_size = size;
        }
    }
}

fn prepare_history(
    mut commands: Commands,
    mut cache: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    frame: Res<FrameCount>,
    cameras: Query<(Entity, &TemporalUpscale)>,
) {
    for (entity, upscale) in &cameras {
        if upscale.fsr {
            // It has a history of its own; without this one the pass here does nothing.
            commands.entity(entity).remove::<UpscaleHistory>();
            continue;
        }
        let mut texture = |label, format| {
            cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: upscale.output.x, height: upscale.output.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
            )
        };
        let (a, b) = (texture("temporal_upscale_history_1", HISTORY_FORMAT), texture("temporal_upscale_history_2", HISTORY_FORMAT));
        let (c, d) = (texture("temporal_upscale_held_1", HELD_FORMAT), texture("temporal_upscale_held_2", HELD_FORMAT));
        let even = frame.0.is_multiple_of(2);
        let (write, read) = if even { (a, b) } else { (b, a) };
        let (held_write, held_read) = if even { (c, d) } else { (d, c) };
        commands.entity(entity).insert(UpscaleHistory { write, read, held_write, held_read });
    }
}

const HISTORY_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const HELD_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// `Params` in `temporal_upscale.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuParams {
    jitter: Vec2,
    reset: u32,
    hdr: u32,
    falloff: f32,
    _pad: [f32; 3],
}

/// How fast the weight of a sample falls with its distance from the pixel, in pixels of the
/// window: `exp(-falloff * distance²)`. With the 2.29 of the papers (a Gaussian in the place
/// of Blackman-Harris) a sample counts for the pixels around its own almost as much, and
/// what is a pixel wide keeps a third of its contrast: the leaves of a wood measured a fifth
/// to a tenth of the fine contrast they have without anti-aliasing. With 6 they have twice
/// as much as with 2.29, and the picture is as steady from one frame to the next.
const FALLOFF: f32 = 6.0;

/// `r.temporal_sharpness`, for the renderer.
#[derive(Resource)]
pub(crate) struct Falloff(f32);

fn extract_falloff(scalability: bevy::render::Extract<Option<Res<crate::scalability::RenderScalability>>>, mut commands: Commands) {
    commands.insert_resource(Falloff(scalability.as_ref().map_or(FALLOFF, |s| s.temporal_sharpness)));
}

#[derive(Resource)]
pub(crate) struct UpscaleShader {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
pub(crate) struct UpscalePipelines(HashMap<TextureFormat, CachedRenderPipelineId>);

fn init_shader(mut commands: Commands, device: Res<RenderDevice>, fullscreen: Res<FullscreenShader>, asset_server: Res<AssetServer>) {
    commands.insert_resource(UpscaleShader {
        layout: BindGroupLayoutDescriptor::new(
            "temporal_upscale",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    texture_2d(TextureSampleType::Float { filterable: false }),
                    texture_depth_2d(),
                    sampler(SamplerBindingType::Filtering),
                    uniform_buffer_sized(false, None),
                    texture_2d(TextureSampleType::Float { filterable: true }),
                ),
            ),
        ),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("temporal_upscale"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        shader: load_embedded_asset!(asset_server.as_ref(), "temporal_upscale.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

pub(crate) fn temporal_upscale(
    view: ViewQuery<(
        &mut ViewTarget,
        &mut ExtractedView,
        Option<&OutputTarget>,
        &UpscaleHistory,
        &TemporalUpscale,
        &ExtractedCamera,
        &ViewPrepassTextures,
        Option<&TemporalJitter>,
    )>,
    shader: Option<Res<UpscaleShader>>,
    falloff: Option<Res<Falloff>>,
    mut pipelines: ResMut<UpscalePipelines>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (mut target, mut extracted, output, history, upscale, camera, prepass, jitter) = view.into_inner();
    let (Some(shader), Some(motion), Some(depth)) = (shader, &prepass.motion_vectors, &prepass.depth) else { return };
    let format = target.main_texture_format();
    let id = *pipelines.0.entry(format).or_insert_with(|| {
        let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("temporal_upscale".into()),
            layout: vec![shader.layout.clone()],
            vertex: shader.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.shader.clone(),
                targets: vec![target(format), target(HISTORY_FORMAT), target(HELD_FORMAT)],
                ..default()
            }),
            ..default()
        })
    });
    // Until the shader is ready the picture stays small, and is enlarged at the end.
    let Some(pipeline) = cache.get_render_pipeline(id) else { return };

    let small = enlarge_target(&mut target, &mut extracted, output, upscale.output);
    let post = target.post_process_write();
    let drawn = small.as_ref().unwrap_or(post.source);

    let device = ctx.render_device().clone();
    let params = GpuParams {
        jitter: jitter.map_or(Vec2::ZERO, |jitter| jitter.offset),
        reset: upscale.reset as u32,
        hdr: camera.hdr as u32,
        falloff: falloff.map_or(FALLOFF, |falloff| falloff.0),
        _pad: [0.0; 3],
    };
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("temporal_upscale_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "temporal_upscale",
        &cache.get_bind_group_layout(&shader.layout),
        &BindGroupEntries::sequential((
            drawn,
            &history.read.default_view,
            &motion.texture.default_view,
            &depth.texture.default_view,
            &shader.sampler,
            params.as_entire_binding(),
            &history.held_read.default_view,
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let attachment = |view| Some(RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: Operations::default() });
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("temporal_upscale"),
        color_attachments: &[attachment(post.destination), attachment(&history.write.default_view), attachment(&history.held_write.default_view)],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "temporal_upscale");
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::IntoSystem;

    #[test]
    fn upscale_systems_have_no_access_conflicts() {
        let mut world = World::new();
        IntoSystem::into_system(prepare_output).initialize(&mut world);
        IntoSystem::into_system(prepare_history).initialize(&mut world);
        IntoSystem::into_system(temporal_upscale).initialize(&mut world);
    }

    #[test]
    fn the_samples_cover_the_whole_pixel() {
        for scale in [1.0, 0.67, 0.5] {
            let length = (8.0f32 / (scale * scale)).ceil() as u32;
            let samples: Vec<Vec2> = (0..length).map(|frame| jitter(frame, scale)).collect();
            assert!(samples.iter().all(|at| at.abs().max_element() <= 0.5), "{samples:?}");
            let mean = samples.iter().sum::<Vec2>() / length as f32;
            assert!(mean.length() < 0.1, "at {scale} the picture would be off by {mean}");
            // Every quarter of the pixel gets some.
            for quarter in [Vec2::ONE, Vec2::NEG_ONE, Vec2::new(1.0, -1.0), Vec2::new(-1.0, 1.0)] {
                assert!(samples.iter().any(|at| (*at * quarter).cmpgt(Vec2::ZERO).all()));
            }
            assert_eq!(jitter(length, scale), samples[0], "then it starts again");
        }
    }

    #[test]
    fn the_shader_is_valid_wesl_without_imports() {
        let source = include_str!("temporal_upscale.wesl");
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }
}
