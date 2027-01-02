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
//! An effect that comes after and reads the depth pixel by pixel would look in the wrong place,
//! and one that draws in a texture of its own next to the picture would have it too small:
//! with the picture, both are replaced too ([`enlarge_reads`]). So the effects of Bevy stay as
//! they are, and measure in pixels of the picture they work on.
//!
//! [`fsr`](crate::fsr) puts the frames together in the place of [`temporal_upscale`] on the
//! cameras that want it. All the rest of this file is for both.
//!
//! It needs the camera to fill its target and to be the only one that draws the world there.
//! The 2D cameras over it (an interface, a menu) do not count: they draw in all the pixels of
//! the window ([`DrawsOnTop`]). Otherwise Bevy's `taa` stays, and the picture is drawn in few
//! pixels up to its end and enlarged (`view_resolution`).

use bevy::anti_alias::taa::temporal_anti_alias;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::diagnostic::FrameCount;
use bevy::ecs::system::SystemParam;
use bevy::platform::collections::HashMap;
use bevy::post_process::dof::{AuxiliaryDepthOfFieldTexture, DepthOfField, DepthOfFieldMode};
use bevy::post_process::motion_blur::MotionBlurUniform;
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, TemporalJitter};
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_asset::prepare_assets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, GpuImage, TextureCache};
use bevy::render::view::{ExtractedView, ViewDepthStencilTexture, ViewTarget, prepare_view_attachments, prepare_view_targets};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use crate::fsr::FsrReady;

pub struct TemporalUpscalePlugin;

impl Plugin for TemporalUpscalePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "temporal_upscale.wesl");
        embedded_asset!(app, "temporal_upscale_depth.wesl");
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
                    put_on_top.in_set(RenderSystems::PrepareViews).after(prepare_view_targets),
                    (prepare_history, prepare_reads).in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(
                Core3d,
                // FSR runs before `temporal_upscale`: who made the picture larger has done so here.
                (temporal_upscale.after(temporal_anti_alias), enlarge_reads).chain().in_set(Core3dSystems::EarlyPostProcess),
            );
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

/// On the renderer's copy of a 2D camera over one that is upscaled. By the time it draws the
/// picture under it is as large as the window, and Bevy has them share the same one: so it
/// gets the large one from the start, and is never shrunk.
#[derive(Component)]
pub(crate) struct DrawsOnTop {
    /// The size of the window.
    size: UVec2,
    /// From [`prepare_output`] to [`put_on_top`].
    target: Option<ViewTarget>,
}

impl DrawsOnTop {
    pub fn new(size: UVec2) -> Self {
        Self { size, target: None }
    }
}

/// What the effects after the upscaling use next to the picture, in the size of the picture.
#[derive(Component)]
struct OutputReads {
    /// Read pixel by pixel by the depth of field and by the motion blur.
    depth: CachedTexture,
    /// The second picture the depth of field draws in with Bokeh, together with the first.
    blurred: Option<CachedTexture>,
}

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

type Sized = (Entity, &'static mut ExtractedCamera, Option<&'static TemporalUpscale>, Option<&'static DrawsOnTop>);

/// What a camera is for [`prepare_output`].
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Upscaled,
    OnTop,
    Other,
}

/// Has Bevy make the pictures of the upscaled cameras in the size of the window, before it
/// makes those they are drawn in. Those who draw on top share them, as Bevy does between
/// cameras of one window.
fn prepare_output(world: &mut World, mut cameras: Local<Option<QueryState<Sized>>>) {
    let cameras = cameras.get_or_insert_with(|| world.query());
    // Drawn as large as the window, one picture is enough.
    let enlarged = |camera: &ExtractedCamera, upscale: Option<&TemporalUpscale>| {
        upscale.map(|upscale| upscale.output).filter(|output| camera.physical_target_size != Some(*output))
    };
    if !cameras.iter(world).any(|(_, camera, upscale, _)| enlarged(camera, upscale).is_some()) {
        return;
    }
    // Without a size a camera is skipped.
    let sizes: Vec<(Entity, Option<UVec2>, Kind)> = cameras
        .iter_mut(world)
        .map(|(entity, mut camera, upscale, on_top)| {
            let output = enlarged(&camera, upscale);
            let (wanted, kind) = match (output, on_top) {
                (Some(output), _) => (Some(output), Kind::Upscaled),
                (None, Some(on_top)) => (Some(on_top.size), Kind::OnTop),
                (None, None) => (None, Kind::Other),
            };
            (entity, std::mem::replace(&mut camera.physical_target_size, wanted), kind)
        })
        .collect();
    if let Err(error) = world.run_system_cached(prepare_view_targets) {
        error_once!("temporal upscaling: {error}");
    }
    for (entity, size, kind) in sizes {
        let mut entity = world.entity_mut(entity);
        let made = (kind != Kind::Other).then(|| entity.take::<ViewTarget>()).flatten();
        let mut size = size;
        match (kind, made) {
            (Kind::Upscaled, Some(target)) => {
                entity.insert(OutputTarget(target));
            }
            (Kind::OnTop, Some(target)) => {
                if let Some(mut on_top) = entity.get_mut::<DrawsOnTop>() {
                    on_top.target = Some(target);
                    // Bevy is not to make it another, until [`put_on_top`].
                    size = None;
                }
            }
            _ => {}
        }
        if let Some(mut camera) = entity.get_mut::<ExtractedCamera>() {
            camera.physical_target_size = size;
        }
    }
}

fn put_on_top(mut commands: Commands, mut cameras: Query<(Entity, &mut ExtractedCamera, &mut DrawsOnTop)>) {
    for (entity, mut camera, mut on_top) in &mut cameras {
        if let Some(target) = on_top.target.take() {
            camera.physical_target_size = Some(on_top.size);
            commands.entity(entity).insert(target);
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

type Reading<'w, 's> = Query<
    'w,
    's,
    (Entity, Option<&'static OutputTarget>, Option<&'static DepthOfField>, Has<MotionBlurUniform>, Has<OutputReads>),
    Or<(With<TemporalUpscale>, With<OutputReads>)>,
>;

fn prepare_reads(mut commands: Commands, mut cache: ResMut<TextureCache>, device: Res<RenderDevice>, cameras: Reading) {
    for (entity, output, depth_of_field, motion_blur, had) in &cameras {
        // A picture that keeps its size keeps all the rest too.
        let Some(output) = output.filter(|_| depth_of_field.is_some() || motion_blur) else {
            if had {
                commands.entity(entity).remove::<OutputReads>();
            }
            continue;
        };
        let mut texture = |label, format| {
            cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: output.0.main_texture().size(),
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
            )
        };
        let depth = texture("temporal_upscale_depth", CORE_3D_DEPTH_FORMAT);
        let bokeh = depth_of_field.is_some_and(|effect| effect.mode == DepthOfFieldMode::Bokeh);
        let blurred = bokeh.then(|| texture("temporal_upscale_depth_of_field", output.0.main_texture_format()));
        commands.entity(entity).insert(OutputReads { depth, blurred });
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
    depth_layout: BindGroupLayoutDescriptor,
    depth_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
}

#[derive(Resource, Default)]
pub(crate) struct UpscalePipelines {
    picture: HashMap<TextureFormat, CachedRenderPipelineId>,
    depth: Option<CachedRenderPipelineId>,
}

impl UpscalePipelines {
    /// That of TSR, for a picture of this format.
    fn picture(&mut self, shader: &UpscaleShader, cache: &PipelineCache, format: TextureFormat) -> CachedRenderPipelineId {
        *self.picture.entry(format).or_insert_with(|| cache.queue_render_pipeline(picture_pipeline(shader, format)))
    }

    /// That of the depth, which TSR and FSR share ([`enlarge_reads`]). Nobody makes the picture
    /// larger before it is there, so an effect turned on later does not wait for it.
    fn depth(&mut self, shader: &UpscaleShader, cache: &PipelineCache) -> CachedRenderPipelineId {
        *self.depth.get_or_insert_with(|| cache.queue_render_pipeline(depth_pipeline(shader)))
    }
}

/// Whether what makes the picture of a camera larger can run in this frame.
#[derive(SystemParam)]
pub(crate) struct UpscaleReady<'w> {
    shader: Option<Res<'w, UpscaleShader>>,
    pipelines: Option<ResMut<'w, UpscalePipelines>>,
    cache: Option<Res<'w, PipelineCache>>,
    fsr: Option<Res<'w, FsrReady>>,
}

impl UpscaleReady<'_> {
    /// The pass of this file, and that of the depth.
    pub fn tsr(&mut self, format: TextureFormat) -> bool {
        // Both are asked for at once.
        let depth = self.depth();
        self.compiled(|pipelines, shader, cache| pipelines.picture(shader, cache, format)) && depth
    }

    /// The programs of FSR, and the pass of the depth.
    pub fn fsr(&mut self, format: TextureFormat) -> bool {
        self.fsr.as_ref().is_some_and(|fsr| fsr.has(format)) && self.depth()
    }

    fn depth(&mut self) -> bool {
        self.compiled(UpscalePipelines::depth)
    }

    fn compiled(&mut self, pipeline: impl FnOnce(&mut UpscalePipelines, &UpscaleShader, &PipelineCache) -> CachedRenderPipelineId) -> bool {
        // Nothing to wait for where nothing is drawn.
        let Some(cache) = &self.cache else { return true };
        let (Some(shader), Some(pipelines)) = (&self.shader, &mut self.pipelines) else { return false };
        cache.get_render_pipeline(pipeline(pipelines, shader, cache)).is_some()
    }
}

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
        depth_layout: BindGroupLayoutDescriptor::new(
            "temporal_upscale_depth",
            &BindGroupLayoutEntries::sequential(ShaderStages::FRAGMENT, (texture_depth_2d(), uniform_buffer_sized(false, None))),
        ),
        depth_shader: load_embedded_asset!(asset_server.as_ref(), "temporal_upscale_depth.wesl"),
        fullscreen: fullscreen.clone(),
    });
}

fn picture_pipeline(shader: &UpscaleShader, format: TextureFormat) -> RenderPipelineDescriptor {
    let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
    RenderPipelineDescriptor {
        label: Some("temporal_upscale".into()),
        layout: vec![shader.layout.clone()],
        vertex: shader.fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: shader.shader.clone(),
            targets: vec![target(format), target(HISTORY_FORMAT), target(HELD_FORMAT)],
            ..default()
        }),
        ..default()
    }
}

/// The depth of what was drawn, as large as the picture.
fn depth_pipeline(shader: &UpscaleShader) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some("temporal_upscale_depth".into()),
        layout: vec![shader.depth_layout.clone()],
        vertex: shader.fullscreen.to_vertex_state(),
        fragment: Some(FragmentState { shader: shader.depth_shader.clone(), ..default() }),
        depth_stencil: Some(DepthStencilState {
            format: CORE_3D_DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: default(),
            bias: default(),
        }),
        ..default()
    }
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
    let ids = [pipelines.picture(&shader, &cache, target.main_texture_format()), pipelines.depth(&shader, &cache)];
    // Until the shaders are ready the picture stays small, and is enlarged at the end.
    let [Some(pipeline), Some(_)] = ids.map(|id| cache.get_render_pipeline(id)) else { return };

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

/// Once the picture is the large one, whoever made it so (TSR here, FSR in [`crate::fsr`]), the
/// depth and the second picture of the depth of field are as large as it, for the effects that
/// want them.
#[allow(clippy::type_complexity)]
fn enlarge_reads(
    view: ViewQuery<(
        &ViewTarget,
        &OutputReads,
        &ViewPrepassTextures,
        Option<&TemporalJitter>,
        &mut ViewDepthStencilTexture,
        Option<&mut AuxiliaryDepthOfFieldTexture>,
    )>,
    shader: Option<Res<UpscaleShader>>,
    mut pipelines: ResMut<UpscalePipelines>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, reads, prepass, jitter, mut drawn_depth, second_picture) = view.into_inner();
    // The picture stayed small, and so does the rest.
    if target.main_texture().size() != reads.depth.texture.size() {
        return;
    }
    let (Some(shader), Some(depth)) = (shader, &prepass.depth) else { return };
    let Some(pipeline) = cache.get_render_pipeline(pipelines.depth(&shader, &cache)) else { return };
    let of_the_view = drawn_depth.attachment.depth_stencil_views().depth_only_view();
    let source = match of_the_view {
        Some(view) if drawn_depth.texture().usage().contains(TextureUsages::TEXTURE_BINDING) => view,
        _ => &depth.texture.default_view,
    };
    let device = ctx.render_device().clone();
    let jitter = jitter.map_or(Vec2::ZERO, |jitter| jitter.offset);
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("temporal_upscale_depth_params"),
        contents: bytemuck::bytes_of(&jitter.extend(0.0).extend(0.0)),
        usage: BufferUsages::UNIFORM,
    });
    let bind_group = device.create_bind_group(
        "temporal_upscale_depth",
        &cache.get_bind_group_layout(&shader.depth_layout),
        &BindGroupEntries::sequential((source, params.as_entire_binding())),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("temporal_upscale_depth"),
        color_attachments: &[],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &reads.depth.default_view,
            depth_ops: Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Store }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "temporal_upscale_depth");
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
    drop(pass);
    // Bevy makes them again in every frame, in the size of the camera.
    *drawn_depth = ViewDepthStencilTexture::new(reads.depth.clone(), None, None);
    if let (Some(mut second), Some(blurred)) = (second_picture, &reads.blurred) {
        **second = blurred.clone();
    }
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
        IntoSystem::into_system(prepare_reads).initialize(&mut world);
        IntoSystem::into_system(put_on_top).initialize(&mut world);
        IntoSystem::into_system(temporal_upscale).initialize(&mut world);
        IntoSystem::into_system(enlarge_reads).initialize(&mut world);
    }

    /// Depth of field and motion blur find the depth as large as the picture with FSR as with
    /// TSR: between either of them and the effects there is the pass that enlarges it.
    #[test]
    fn the_depth_is_enlarged_after_both_upscalers_and_before_the_effects() {
        use bevy::ecs::schedule::{InternedSystemSet, IntoSystemSet};
        use bevy::post_process::bloom::{BloomPlugin, bloom};
        use bevy::post_process::motion_blur::{MotionBlurPlugin, motion_blur};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Shader>();
        let mut render_app = SubApp::new();
        render_app.add_schedule(Core3d::base_schedule());
        app.insert_sub_app(RenderApp, render_app);
        app.add_plugins((BloomPlugin, MotionBlurPlugin, TemporalUpscalePlugin, crate::fsr::FsrPlugin));

        let world = app.sub_app_mut(RenderApp).world_mut();
        let mut schedule = world.resource_mut::<Schedules>().remove(Core3d).unwrap();
        schedule.initialize(world).unwrap();
        let order: Vec<Vec<InternedSystemSet>> = schedule.systems().unwrap().map(|(_, system)| system.default_system_sets()).collect();
        let place = |system: InternedSystemSet| order.iter().position(|sets| sets.contains(&system)).unwrap();
        let fsr = place(crate::fsr::upscale.into_system_set().intern());
        let tsr = place(temporal_upscale.into_system_set().intern());
        let depth = place(enlarge_reads.into_system_set().intern());
        assert!(fsr < tsr && tsr < depth);
        // Bevy has the depth of field after the bloom.
        assert!(depth < place(motion_blur.into_system_set().intern()) && depth < place(bloom.into_system_set().intern()));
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
    fn the_shaders_are_valid_wesl_without_imports() {
        for source in [include_str!("temporal_upscale.wesl"), include_str!("temporal_upscale_depth.wesl")] {
            let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
            naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
        }
    }
}
