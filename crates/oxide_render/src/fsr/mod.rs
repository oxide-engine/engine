//! FSR 3.1, AMD's temporal upscaling, as another choice beside ours
//! ([`temporal_upscale`](crate::temporal_upscale)): on every graphics card, with compute
//! shaders only and no library of AMD's. Without the generation of frames.
//!
//! It is AMD's algorithm in WESL (`NOTICE.txt`): nine small programs, six of them one after the
//! other where TSR would have been. They take what TSR takes: the picture before the tone
//! mapping, the depth, the motion vectors, the jitter. The camera, the two sizes of the
//! picture and what comes after are those of `temporal_upscale` and `view_resolution`, which
//! also says, frame by frame, whether FSR or TSR works ([`TemporalUpscale::fsr`]): TSR does
//! until the programs are compiled, and for good where they cannot run. The depth that the depth
//! of field and the motion blur read is made as large as the picture there, for both.
//!
//! Two things of a frame are worked out around it:
//!
//! - what is see-through has neither depth nor motion. The picture is copied before it is drawn
//!   ([`keep_opaque`]), and where it changed the history is believed less ([`find_reactive`]);
//! - the exposure. The picture is not yet as bright as it will be seen: the tone mapping
//!   multiplies it, by what the automatic exposure finds at the end of the frame. FSR gets that
//!   of the frame before ([`keep_exposure`]).

pub(crate) mod constants;

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::anti_alias::taa::temporal_anti_alias;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, TemporalJitter};
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_depth_2d, texture_storage_2d, uniform_buffer,
    uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderAdapter, RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};

use crate::temporal_upscale::{OutputTarget, TemporalUpscale, enlarge_target, temporal_upscale};
use constants::{GpuConstants, Sampled, buffer_bytes, device_to_view, groups, part};

/// The antialiasing of this camera is FSR (`AntiAliasing::Fsr`): it has what a camera with TSR
/// has, and this.
#[derive(Component, Clone, Copy, Debug, Default, ExtractComponent)]
#[extract_app(RenderApp)]
pub(crate) struct WantsFsr;

/// What the passes of the engine draw in the main pass, beside those of Bevy, for the mask of
/// what is see-through.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Picture {
    /// Before the see-through things, over the whole picture (the Unlit and Wireframe views).
    Opaque,
    /// Particles and splats, after the transparent pass.
    SeeThrough,
}

pub(crate) struct FsrPlugin;

impl Plugin for FsrPlugin {
    fn build(&self, app: &mut App) {
        bevy::shader::load_shader_library!(app, "common.wesl");
        embedded_asset!(app, "prepare_inputs.wesl");
        embedded_asset!(app, "pyramids.wesl");
        embedded_asset!(app, "shading_change.wesl");
        embedded_asset!(app, "prepare_reactivity.wesl");
        embedded_asset!(app, "luma_instability.wesl");
        embedded_asset!(app, "accumulate.wesl");
        embedded_asset!(app, "reactive_mask.wesl");
        embedded_asset!(app, "exposure.wesl");
        embedded_asset!(app, "show.wesl");
        app.add_plugins(ExtractComponentPlugin::<WantsFsr>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .init_resource::<ReactiveScale>()
            .init_resource::<FsrReady>()
            .add_systems(RenderStartup, init_fsr)
            .add_systems(bevy::render::ExtractSchedule, extract_reactive_scale)
            .add_systems(
                Render,
                (
                    follow_programs
                        .after(RenderSystems::ExtractCommands)
                        .before(crate::view_resolution::shrink)
                        .before(RenderSystems::PrepareAssets),
                    prepare_views.in_set(RenderSystems::PrepareResources),
                ),
            )
            .add_systems(
                Core3d,
                (
                    // The glass that bends what is behind it is drawn here already, and so are
                    // the sky and the clouds: `clouds` stands between the sky and that glass.
                    keep_opaque
                        .after(main_opaque_pass_3d)
                        .after(crate::facet::render::main_pass::<false>)
                        .after(bevy::pbr::main_transmissive_pass_3d)
                        .after(Picture::Opaque)
                        .after(crate::facet::render::wireframe_pass)
                        .before(main_transparent_pass_3d)
                        .in_set(Core3dSystems::MainPass),
                    // Before the fogs, which come after the set and cover everything.
                    find_reactive
                        .after(main_transparent_pass_3d)
                        .after(Picture::SeeThrough)
                        .in_set(Core3dSystems::MainPass),
                    upscale.after(temporal_anti_alias).before(temporal_upscale).in_set(Core3dSystems::EarlyPostProcess),
                    keep_exposure.after(tonemapping).in_set(Core3dSystems::PostProcess),
                ),
            );
    }
}

/// The programs, in the order they run in, and the two that run around them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Program {
    PrepareInputs,
    Pyramids,
    ShadingChange,
    PrepareReactivity,
    LumaInstability,
    Accumulate,
    ReactiveMask,
    Exposure,
}

const PROGRAMS: [Program; 8] = [
    Program::PrepareInputs,
    Program::Pyramids,
    Program::ShadingChange,
    Program::PrepareReactivity,
    Program::LumaInstability,
    Program::Accumulate,
    Program::ReactiveMask,
    Program::Exposure,
];

const R8: TextureFormat = TextureFormat::R8Unorm;
const R16: TextureFormat = TextureFormat::R16Float;
const R32: TextureFormat = TextureFormat::R32Float;
const RG16: TextureFormat = TextureFormat::Rg16Float;
const RGBA8: TextureFormat = TextureFormat::Rgba8Unorm;
const RGBA16: TextureFormat = TextureFormat::Rgba16Float;

impl Program {
    fn label(self) -> &'static str {
        match self {
            Self::PrepareInputs => "fsr_prepare_inputs",
            Self::Pyramids => "fsr_pyramids",
            Self::ShadingChange => "fsr_shading_change",
            Self::PrepareReactivity => "fsr_prepare_reactivity",
            Self::LumaInstability => "fsr_luma_instability",
            Self::Accumulate => "fsr_accumulate",
            Self::ReactiveMask => "fsr_reactive_mask",
            Self::Exposure => "fsr_exposure",
        }
    }

    fn shader(self, assets: &AssetServer) -> Handle<Shader> {
        match self {
            Self::PrepareInputs => load_embedded_asset!(assets, "prepare_inputs.wesl"),
            Self::Pyramids => load_embedded_asset!(assets, "pyramids.wesl"),
            Self::ShadingChange => load_embedded_asset!(assets, "shading_change.wesl"),
            Self::PrepareReactivity => load_embedded_asset!(assets, "prepare_reactivity.wesl"),
            Self::LumaInstability => load_embedded_asset!(assets, "luma_instability.wesl"),
            Self::Accumulate => load_embedded_asset!(assets, "accumulate.wesl"),
            Self::ReactiveMask => load_embedded_asset!(assets, "reactive_mask.wesl"),
            Self::Exposure => load_embedded_asset!(assets, "exposure.wesl"),
        }
    }

    /// The bindings, in the order of the shader.
    fn layout(self) -> BindGroupLayoutDescriptor {
        let read = || texture_2d(TextureSampleType::Float { filterable: false });
        let sampled = || texture_2d(TextureSampleType::Float { filterable: true });
        let write = |format| texture_storage_2d(format, StorageTextureAccess::WriteOnly);
        // The constants, the exposure and the sampler, of `common.wesl`.
        let (constants, exposure) = (uniform_buffer_sized(false, None), storage_buffer_read_only_sized(false, None));
        let linear = sampler(SamplerBindingType::Filtering);
        let compute = ShaderStages::COMPUTE;
        let words = || storage_buffer_sized(false, None);
        let entries = match self {
            Self::PrepareInputs => BindGroupLayoutEntries::sequential(
                compute,
                (constants, exposure, linear, read(), read(), texture_depth_2d(), write(RG16), write(R32), write(R16), write(R16), words()),
            )
            .to_vec(),
            Self::Pyramids => BindGroupLayoutEntries::sequential(
                compute,
                (constants, exposure, linear, read(), read(), read(), read(), write(RG16), write(RG16), write(RG16), write(R16)),
            )
            .to_vec(),
            Self::ShadingChange => BindGroupLayoutEntries::sequential(compute, (constants, exposure, linear, sampled(), write(R8))).to_vec(),
            Self::PrepareReactivity => BindGroupLayoutEntries::sequential(
                compute,
                (
                    constants,
                    exposure,
                    linear,
                    read(),
                    read(),
                    read(),
                    sampled(),
                    sampled(),
                    read(),
                    write(RGBA8),
                    write(R8),
                    storage_buffer_read_only_sized(false, None),
                    words(),
                ),
            )
            .to_vec(),
            Self::LumaInstability => BindGroupLayoutEntries::sequential(
                compute,
                (constants, exposure, linear, sampled(), read(), sampled(), sampled(), write(RGBA16), write(R16)),
            )
            .to_vec(),
            Self::Accumulate => BindGroupLayoutEntries::sequential(
                compute,
                (
                    constants,
                    exposure,
                    linear,
                    sampled(),
                    read(),
                    read(),
                    sampled(),
                    sampled(),
                    read(),
                    write(RGBA16),
                    storage_buffer_read_only_sized(false, None),
                ),
            )
            .to_vec(),
            Self::ReactiveMask => BindGroupLayoutEntries::sequential(compute, (constants, exposure, linear, read(), read(), write(R8))).to_vec(),
            Self::Exposure => BindGroupLayoutEntries::sequential(compute, (uniform_buffer::<ViewUniform>(true), words())).to_vec(),
        };
        BindGroupLayoutDescriptor::new(self.label(), &entries)
    }
}

/// The programs, and whether they can work.
#[derive(Resource)]
pub(crate) struct Fsr {
    layouts: [BindGroupLayoutDescriptor; PROGRAMS.len()],
    shaders: [Handle<Shader>; PROGRAMS.len()],
    show_layout: BindGroupLayoutDescriptor,
    show_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    linear: Sampler,
    /// What the graphics card has not, for the log.
    missing: Option<&'static str>,
    /// Asked for when the first camera wants them.
    programs: Option<[CachedComputePipelineId; PROGRAMS.len()]>,
    show: HashMap<TextureFormat, CachedRenderPipelineId>,
}

/// The formats of the picture that everything is compiled for in this frame.
#[derive(Resource, Default)]
pub(crate) struct FsrReady(HashSet<TextureFormat>);

impl FsrReady {
    pub(crate) fn has(&self, format: TextureFormat) -> bool {
        self.0.contains(&format)
    }

    #[cfg(test)]
    pub(crate) fn of(format: TextureFormat) -> Self {
        Self([format].into_iter().collect())
    }
}

/// What the graphics card needs and has not.
fn missing_on(adapter: &RenderAdapter, device: &RenderDevice) -> Option<&'static str> {
    let usages = TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING;
    let limits = device.limits();
    if !device.features().contains(WgpuFeatures::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        || [R8, R16, R32, RG16, RGBA8, RGBA16].iter().any(|format| !adapter.get_texture_format_features(*format).allowed_usages.contains(usages))
    {
        Some("compute shaders that write textures of one and two channels")
    } else if limits.max_storage_textures_per_shader_stage < 4 || limits.max_storage_buffers_per_shader_stage < 3 {
        Some("four textures and three buffers that a compute shader writes")
    } else {
        None
    }
}

fn init_fsr(
    mut commands: Commands,
    adapter: Res<RenderAdapter>,
    device: Res<RenderDevice>,
    fullscreen: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    commands.insert_resource(Fsr {
        layouts: PROGRAMS.map(Program::layout),
        shaders: PROGRAMS.map(|program| program.shader(&asset_server)),
        show_layout: BindGroupLayoutDescriptor::new(
            "fsr_show",
            &BindGroupLayoutEntries::single(ShaderStages::FRAGMENT, texture_2d(TextureSampleType::Float { filterable: false })),
        ),
        show_shader: load_embedded_asset!(asset_server.as_ref(), "show.wesl"),
        fullscreen: fullscreen.clone(),
        linear: device.create_sampler(&SamplerDescriptor {
            label: Some("fsr"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        missing: missing_on(&adapter, &device),
        programs: None,
        show: HashMap::default(),
    });
}

/// Asks for the programs when a camera wants them, and sees when they are there. In the list of
/// the shaders to prepare they get by themselves, as all that goes through the cache.
fn follow_programs(
    fsr: Option<ResMut<Fsr>>,
    mut ready: ResMut<FsrReady>,
    cache: Res<PipelineCache>,
    cameras: Query<&ExtractedView, With<WantsFsr>>,
) {
    // Asked again in every frame: a shader that is changed while the game runs is compiled anew.
    ready.0.clear();
    let Some(mut fsr) = fsr else { return };
    if cameras.is_empty() {
        return;
    }
    if let Some(missing) = fsr.missing {
        warn_once!("FSR 3.1 needs {missing}, which this graphics card has not: TSR takes its place");
        return;
    }
    let fsr = &mut *fsr;
    let programs = *fsr.programs.get_or_insert_with(|| {
        PROGRAMS.map(|program| {
            cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some(program.label().into()),
                layout: vec![fsr.layouts[program as usize].clone()],
                shader: fsr.shaders[program as usize].clone(),
                entry_point: Some("main".into()),
                ..default()
            })
        })
    });
    for view in &cameras {
        let format = view.target_format;
        let show = *fsr.show.entry(format).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("fsr_show".into()),
                layout: vec![fsr.show_layout.clone()],
                vertex: fsr.fullscreen.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: fsr.show_shader.clone(),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                ..default()
            })
        });
        if cache.get_render_pipeline(show).is_some() && programs.iter().all(|id| cache.get_compute_pipeline(*id).is_some()) {
            ready.0.insert(format);
        }
    }
}

/// `r.fsr.reactive_mask`, for the renderer.
#[derive(Resource, Default)]
pub(crate) struct ReactiveScale(f32);

fn extract_reactive_scale(
    scalability: bevy::render::Extract<Option<Res<crate::scalability::RenderScalability>>>,
    mut scale: ResMut<ReactiveScale>,
) {
    let wanted = scalability.as_ref().map(|scalability| scalability.fsr.clone()).unwrap_or_default();
    scale.0 = wanted.reactive_mask.clamp(0.0, 4.0);
}

/// What a frame leaves for the next one, in the pixels drawn.
struct Past {
    size: UVec2,
    accumulation: TextureView,
    luma: TextureView,
    lumas: TextureView,
}

/// What is used within a frame, in the pixels drawn.
struct Scratch {
    size: UVec2,
    dilated_motion: TextureView,
    dilated_depth: TextureView,
    dilated_reactive: TextureView,
    /// The far depth first, and the instability of the light once nothing reads that any more.
    farthest_then_instability: TextureView,
    farthest_half: TextureView,
    shading_change: TextureView,
    /// Three levels: together, and each by itself.
    changes: TextureView,
    change_levels: [TextureView; 3],
    reconstructed_depth: Buffer,
}

/// The picture before the see-through things, and where they changed it.
struct Mask {
    size: UVec2,
    opaque: Texture,
    opaque_view: TextureView,
    reactive: TextureView,
}

/// How far the mask of this frame is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MaskStep {
    None,
    Copied,
    Made,
}

/// The memory of FSR for a camera.
#[derive(Component)]
pub(crate) struct FsrView {
    output: UVec2,
    /// The picture so far, and that of the frame before, by turns.
    history: [TextureView; 2],
    past: [Past; 2],
    /// Which of the two this frame writes.
    turn: usize,
    locks: Buffer,
    scratch: Scratch,
    mask: Option<Mask>,
    mask_step: MaskStep,
    exposure: Buffer,
    /// The last frame that was put together, and how it was drawn.
    before: Option<(u32, Sampled)>,
}

fn texture(device: &RenderDevice, label: &'static str, size: UVec2, format: TextureFormat, levels: u32) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    })
}

fn image(device: &RenderDevice, label: &'static str, size: UVec2, format: TextureFormat) -> TextureView {
    texture(device, label, size, format, 1).create_view(&TextureViewDescriptor::default())
}

fn buffer(device: &RenderDevice, label: &'static str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Past {
    fn new(device: &RenderDevice, size: UVec2) -> Self {
        Self {
            size,
            accumulation: image(device, "fsr_accumulation", size, R8),
            luma: image(device, "fsr_luma", size, R16),
            lumas: image(device, "fsr_lumas", size, RGBA16),
        }
    }
}

impl Scratch {
    fn new(device: &RenderDevice, size: UVec2, output: UVec2) -> Self {
        let changes = texture(device, "fsr_changes", part(size, 2), RG16, 3);
        let level = |level| changes.create_view(&TextureViewDescriptor { base_mip_level: level, mip_level_count: Some(1), ..default() });
        Self {
            size,
            dilated_motion: image(device, "fsr_dilated_motion", size, RG16),
            dilated_depth: image(device, "fsr_dilated_depth", size, R32),
            dilated_reactive: image(device, "fsr_dilated_reactive", size, RGBA8),
            farthest_then_instability: image(device, "fsr_farthest_then_instability", size, R16),
            farthest_half: image(device, "fsr_farthest_half", part(size, 2), R16),
            shading_change: image(device, "fsr_shading_change", part(size, 2), R8),
            changes: changes.create_view(&TextureViewDescriptor::default()),
            change_levels: [level(0), level(1), level(2)],
            reconstructed_depth: buffer(device, "fsr_reconstructed_depth", buffer_bytes(size, output)[0]),
        }
    }
}

impl FsrView {
    fn new(device: &RenderDevice, render: UVec2, output: UVec2) -> Self {
        let history = || image(device, "fsr_history", output, RGBA16);
        Self {
            output,
            history: [history(), history()],
            past: [Past::new(device, render), Past::new(device, render)],
            turn: 0,
            locks: buffer(device, "fsr_locks", buffer_bytes(render, output)[1]),
            scratch: Scratch::new(device, render, output),
            mask: None,
            mask_step: MaskStep::None,
            exposure: buffer(device, "fsr_tone_exposure", 4),
            before: None,
        }
    }

    /// For a frame drawn in this many pixels, which can change at every frame: what the frame
    /// before left keeps its size, and is read in it.
    fn fit(&mut self, device: &RenderDevice, render: UVec2) {
        self.mask_step = MaskStep::None;
        if self.scratch.size != render {
            self.scratch = Scratch::new(device, render, self.output);
            self.mask = None;
        }
        let past = &mut self.past[self.turn];
        if past.size != render {
            *past = Past::new(device, render);
        }
    }

    fn constants(
        &self,
        upscale: &TemporalUpscale,
        camera: &ExtractedCamera,
        view: &ExtractedView,
        jitter: Option<&TemporalJitter>,
        reactive_scale: f32,
    ) -> (GpuConstants, Sampled) {
        let now = Sampled { render: self.scratch.size, offset: jitter.map_or(Vec2::ZERO, |jitter| jitter.offset), exposure: camera.exposure };
        let before = self.before.filter(|(frame, _)| !upscale.reset && frame.wrapping_add(1) == upscale.frame).map(|(_, before)| before);
        let to_view = device_to_view(&view.clip_from_view).unwrap_or(Vec2::new(-f32::EPSILON, 0.1));
        (GpuConstants::new(now, before, self.output, to_view, reactive_scale), now)
    }
}

fn prepare_views(
    mut commands: Commands,
    device: Res<RenderDevice>,
    mut cameras: Query<(Entity, &ExtractedCamera, Option<&TemporalUpscale>, Option<&mut FsrView>)>,
) {
    for (entity, camera, upscale, view) in &mut cameras {
        let wanted = upscale.filter(|upscale| upscale.fsr).zip(camera.physical_target_size);
        match (wanted, view) {
            (Some((upscale, render)), Some(mut view)) if view.output == upscale.output => view.fit(&device, render),
            (Some((upscale, render)), _) => {
                commands.entity(entity).insert(FsrView::new(&device, render, upscale.output));
            }
            (None, Some(_)) => {
                commands.entity(entity).remove::<FsrView>();
            }
            (None, None) => {}
        }
    }
}

fn uniform(device: &RenderDevice, constants: &GpuConstants) -> Buffer {
    device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("fsr_constants"),
        contents: bytemuck::bytes_of(constants),
        usage: BufferUsages::UNIFORM,
    })
}

/// Copies the picture before the see-through things are drawn on it.
fn keep_opaque(view: ViewQuery<(&ViewTarget, &mut FsrView)>, scale: Res<ReactiveScale>, mut ctx: RenderContext) {
    let (target, mut view) = view.into_inner();
    let picture = target.main_texture();
    let size = view.scratch.size;
    if scale.0 == 0.0
        || picture.sample_count() != 1
        || !picture.usage().contains(TextureUsages::COPY_SRC)
        || UVec2::new(picture.width(), picture.height()) != size
    {
        return;
    }
    let format = picture.format();
    let device = ctx.render_device().clone();
    if view.mask.as_ref().is_none_or(|mask| mask.size != size || mask.opaque.format() != format) {
        let opaque = device.create_texture(&TextureDescriptor {
            label: Some("fsr_opaque"),
            size: picture.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let opaque_view = opaque.create_view(&TextureViewDescriptor::default());
        view.mask = Some(Mask { size, opaque, opaque_view, reactive: image(&device, "fsr_reactive", size, R8) });
    }
    if let Some(mask) = &view.mask {
        ctx.command_encoder().copy_texture_to_texture(picture.as_image_copy(), mask.opaque.as_image_copy(), picture.size());
        view.mask_step = MaskStep::Copied;
    }
}

/// Where they changed the picture.
fn find_reactive(
    view: ViewQuery<(&ViewTarget, &mut FsrView, &TemporalUpscale, &ExtractedCamera, &ExtractedView)>,
    fsr: Option<Res<Fsr>>,
    scale: Res<ReactiveScale>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (target, mut view, upscale, camera, extracted) = view.into_inner();
    let Some(fsr) = fsr else { return };
    if view.mask_step != MaskStep::Copied {
        return;
    }
    let (Some(mask), Some(program)) = (&view.mask, fsr.program(&cache, Program::ReactiveMask)) else { return };
    let device = ctx.render_device().clone();
    let constants = uniform(&device, &view.constants(upscale, camera, extracted, None, scale.0).0);
    let bind_group = device.create_bind_group(
        "fsr_reactive_mask",
        &cache.get_bind_group_layout(&fsr.layouts[Program::ReactiveMask as usize]),
        &BindGroupEntries::sequential((
            constants.as_entire_binding(),
            view.exposure.as_entire_binding(),
            &fsr.linear,
            &mask.opaque_view,
            target.main_texture_view(),
            &mask.reactive,
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let descriptor = ComputePassDescriptor { label: Some("fsr_reactive_mask"), timestamp_writes: None };
    let mut pass = ctx.command_encoder().begin_compute_pass(&descriptor);
    let span = diagnostics.pass_span(&mut pass, "fsr_reactive_mask");
    pass.set_pipeline(program);
    pass.set_bind_group(0, &bind_group, &[]);
    let groups = groups(mask.size, 8);
    pass.dispatch_workgroups(groups.x, groups.y, 1);
    span.end(&mut pass);
    drop(pass);
    view.mask_step = MaskStep::Made;
}

impl Fsr {
    fn program<'a>(&self, cache: &'a PipelineCache, program: Program) -> Option<&'a ComputePipeline> {
        cache.get_compute_pipeline(self.programs?[program as usize])
    }
}

/// The picture of the window from the one drawn and from those before it.
pub(crate) fn upscale(
    view: ViewQuery<(
        &mut ViewTarget,
        &mut ExtractedView,
        Option<&OutputTarget>,
        &mut FsrView,
        &TemporalUpscale,
        &ExtractedCamera,
        &ViewPrepassTextures,
        Option<&TemporalJitter>,
    )>,
    fsr: Option<Res<Fsr>>,
    scale: Res<ReactiveScale>,
    cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (mut target, mut extracted, output, mut view, upscale, camera, prepass, jitter) = view.into_inner();
    let (Some(fsr), Some(motion), Some(depth)) = (fsr, &prepass.motion_vectors, &prepass.depth) else { return };
    let show = fsr.show.get(&target.main_texture_format()).and_then(|id| cache.get_render_pipeline(*id));
    let (Some(show), Some(ids)) = (show, fsr.programs) else { return };
    let mut programs = Vec::with_capacity(6);
    for program in &PROGRAMS[..6] {
        let Some(pipeline) = cache.get_compute_pipeline(ids[*program as usize]) else { return };
        programs.push(pipeline);
    }

    let small = enlarge_target(&mut target, &mut extracted, output, upscale.output);
    let post = target.post_process_write();
    let drawn = small.as_ref().unwrap_or(post.source);

    let device = ctx.render_device().clone();
    let view = &mut *view;
    let masked = view.mask.as_ref().filter(|_| view.mask_step == MaskStep::Made);
    let (constants, now) = view.constants(upscale, camera, &extracted, jitter, if masked.is_some() { scale.0 } else { 0.0 });
    let constants = uniform(&device, &constants);
    let (constants, exposure, linear) = (constants.as_entire_binding(), view.exposure.as_entire_binding(), &fsr.linear);
    let (scratch, past, before) = (&view.scratch, &view.past[view.turn], &view.past[1 - view.turn]);
    let (history, history_before) = (&view.history[view.turn], &view.history[1 - view.turn]);
    let (depths, locks) = (view.scratch.reconstructed_depth.as_entire_binding(), view.locks.as_entire_binding());
    let layout = |program: Program| cache.get_bind_group_layout(&fsr.layouts[program as usize]);
    let prepare_inputs = device.create_bind_group(
        "fsr_prepare_inputs",
        &layout(Program::PrepareInputs),
        &BindGroupEntries::sequential((
            constants.clone(),
            exposure.clone(),
            linear,
            drawn,
            &motion.texture.default_view,
            &depth.texture.default_view,
            &scratch.dilated_motion,
            &scratch.dilated_depth,
            &scratch.farthest_then_instability,
            &past.luma,
            depths.clone(),
        )),
    );
    let pyramids = device.create_bind_group(
        "fsr_pyramids",
        &layout(Program::Pyramids),
        &BindGroupEntries::sequential((
            constants.clone(),
            exposure.clone(),
            linear,
            &past.luma,
            &before.luma,
            &scratch.dilated_motion,
            &scratch.farthest_then_instability,
            &scratch.change_levels[0],
            &scratch.change_levels[1],
            &scratch.change_levels[2],
            &scratch.farthest_half,
        )),
    );
    let shading_change = device.create_bind_group(
        "fsr_shading_change",
        &layout(Program::ShadingChange),
        &BindGroupEntries::sequential((constants.clone(), exposure.clone(), linear, &scratch.changes, &scratch.shading_change)),
    );
    let prepare_reactivity = device.create_bind_group(
        "fsr_prepare_reactivity",
        &layout(Program::PrepareReactivity),
        &BindGroupEntries::sequential((
            constants.clone(),
            exposure.clone(),
            linear,
            &scratch.dilated_motion,
            &scratch.dilated_depth,
            // Without a mask the shader does not look at what is here.
            masked.map_or(&past.luma, |mask| &mask.reactive),
            &before.accumulation,
            &scratch.shading_change,
            &past.luma,
            &scratch.dilated_reactive,
            &past.accumulation,
            depths,
            locks.clone(),
        )),
    );
    let luma_instability = device.create_bind_group(
        "fsr_luma_instability",
        &layout(Program::LumaInstability),
        &BindGroupEntries::sequential((
            constants.clone(),
            exposure.clone(),
            linear,
            &scratch.dilated_reactive,
            &scratch.dilated_motion,
            &before.lumas,
            &past.luma,
            &past.lumas,
            &scratch.farthest_then_instability,
        )),
    );
    let accumulate = device.create_bind_group(
        "fsr_accumulate",
        &layout(Program::Accumulate),
        &BindGroupEntries::sequential((
            constants,
            exposure,
            linear,
            &scratch.dilated_reactive,
            &scratch.dilated_motion,
            history_before,
            &scratch.farthest_half,
            &scratch.farthest_then_instability,
            drawn,
            history,
            locks,
        )),
    );
    let shown = device.create_bind_group("fsr_show", &cache.get_bind_group_layout(&fsr.show_layout), &BindGroupEntries::single(history));

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let (render, output) = (scratch.size, view.output);
    let encoder = ctx.command_encoder();
    // The farthest depth is 0, and no lock.
    encoder.clear_buffer(&scratch.reconstructed_depth, 0, None);
    encoder.clear_buffer(&view.locks, 0, None);
    let steps = [
        (&prepare_inputs, groups(render, 8)),
        (&pyramids, groups(render, 16)),
        (&shading_change, groups(part(render, 2), 8)),
        (&prepare_reactivity, groups(render, 8)),
        (&luma_instability, groups(render, 8)),
        (&accumulate, groups(output, 8)),
    ];
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("fsr"), timestamp_writes: None });
        let span = diagnostics.pass_span(&mut pass, "fsr");
        for ((bind_group, groups), program) in steps.into_iter().zip(programs) {
            pass.set_pipeline(program);
            pass.set_bind_group(0, bind_group, &[]);
            pass.dispatch_workgroups(groups.x, groups.y, 1);
        }
        span.end(&mut pass);
    }
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("fsr_show"),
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
    let span = diagnostics.pass_span(&mut pass, "fsr_show");
    pass.set_render_pipeline(show);
    pass.set_bind_group(0, &shown, &[]);
    pass.draw(0..3, 0..1);
    span.end(&mut pass);
    drop(pass);

    view.before = Some((upscale.frame, now));
    view.turn = 1 - view.turn;
}

/// What the tone mapping multiplied this frame by: the next frame writes the view anew. A
/// camera without HDR draws what is seen already: its exposure stays nothing, which counts as 1.
fn keep_exposure(
    view: ViewQuery<(&FsrView, &ViewUniformOffset, &ExtractedCamera)>,
    fsr: Option<Res<Fsr>>,
    cache: Res<PipelineCache>,
    uniforms: Res<ViewUniforms>,
    mut ctx: RenderContext,
) {
    let (view, offset, camera) = view.into_inner();
    if !camera.hdr {
        return;
    }
    let (Some(fsr), Some(uniforms)) = (fsr, uniforms.uniforms.binding()) else { return };
    let Some(program) = fsr.program(&cache, Program::Exposure) else { return };
    let bind_group = ctx.render_device().create_bind_group(
        "fsr_exposure",
        &cache.get_bind_group_layout(&fsr.layouts[Program::Exposure as usize]),
        &BindGroupEntries::sequential((uniforms, view.exposure.as_entire_binding())),
    );
    let descriptor = ComputePassDescriptor { label: Some("fsr_exposure"), timestamp_writes: None };
    let mut pass = ctx.command_encoder().begin_compute_pass(&descriptor);
    pass.set_pipeline(program);
    pass.set_bind_group(0, &bind_group, &[offset.offset]);
    pass.dispatch_workgroups(1, 1, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMON: &str = include_str!("common.wesl");

    fn source(program: Program) -> &'static str {
        match program {
            Program::PrepareInputs => include_str!("prepare_inputs.wesl"),
            Program::Pyramids => include_str!("pyramids.wesl"),
            Program::ShadingChange => include_str!("shading_change.wesl"),
            Program::PrepareReactivity => include_str!("prepare_reactivity.wesl"),
            Program::LumaInstability => include_str!("luma_instability.wesl"),
            Program::Accumulate => include_str!("accumulate.wesl"),
            Program::ReactiveMask => include_str!("reactive_mask.wesl"),
            Program::Exposure => include_str!("exposure.wesl"),
        }
    }

    /// A program with what it imports, as one WGSL.
    fn whole(program: Program) -> String {
        let source = source(program);
        wgsl_parse::parse_str(source).unwrap_or_else(|error| panic!("{program:?}: {error}"));
        let (mut body, mut importing) = (String::new(), false);
        for line in source.lines() {
            importing |= line.starts_with("import ");
            if !importing {
                body.push_str(line);
            }
            body.push('\n');
            importing &= !line.ends_with(';');
        }
        let imported = match program {
            Program::Exposure => "struct ColorGrading { exposure: f32 }\nstruct View { color_grading: ColorGrading }\n",
            _ => COMMON,
        };
        format!("{imported}\n{body}")
    }

    fn validate(source: &str) -> naga::Module {
        let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        // Nothing beyond what every card has: no 16 bit numbers among them.
        let mut validator = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty());
        validator.validate(&module).unwrap_or_else(|error| panic!("{}", error.emit_to_string(source)));
        module
    }

    #[test]
    fn the_programs_are_valid() {
        wgsl_parse::parse_str(COMMON).unwrap_or_else(|error| panic!("{error}"));
        for program in PROGRAMS {
            validate(&whole(program));
        }
        validate(include_str!("show.wesl"));
    }

    /// Put together as the game does it, by the paths of the files: an import that leads nowhere
    /// stops the shader only when a camera wants it.
    #[test]
    fn the_programs_find_what_they_import() {
        use bevy::shader::{ShaderCache, ShaderCacheSource};
        let mut cache = ShaderCache::<String, ()>::new((), |_, source, _| match source {
            ShaderCacheSource::Wgsl(source) => Ok(source),
            _ => panic!("not WGSL"),
        });
        let id = |number: usize| AssetId::Uuid { uuid: bevy::asset::uuid::Uuid::from_u128(number as u128 + 1) };
        let view = "struct ColorGrading { exposure: f32 }\nstruct View { color_grading: ColorGrading }\n";
        cache.set_shader(id(100), Shader::from_wesl(COMMON, "embedded://oxide_render/fsr/common.wesl"));
        cache.set_shader(id(101), Shader::from_wesl(view, "embedded://bevy_render/view.wesl"));
        for (number, program) in PROGRAMS.into_iter().enumerate() {
            let path = format!("embedded://oxide_render/fsr/{}.wesl", program.label().trim_start_matches("fsr_"));
            cache.set_shader(id(number), Shader::from_wesl(source(program), path));
            let composed = cache.get(number, id(number), &[]).unwrap_or_else(|error| panic!("{program:?}: {error}"));
            validate(&composed);
        }
    }

    /// The lists of what is imported name all that is used, and nothing else.
    #[test]
    fn the_programs_import_what_they_use() {
        for program in PROGRAMS {
            let source = source(program);
            let Some(list) = source.split("import package::fsr::common::{").nth(1).and_then(|rest| rest.split("};").next()) else { continue };
            let imported: HashSet<&str> = list.split(',').map(str::trim).filter(|name| !name.is_empty()).collect();
            let body = source.split("};").nth(1).unwrap();
            let code: String = body.lines().map(|line| line.split("//").next().unwrap()).collect::<Vec<_>>().join("\n");
            let words: HashSet<&str> = code.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
            for line in COMMON.lines() {
                let after = ["fn ", "const ", "struct "].iter().find_map(|kind| line.strip_prefix(kind));
                let name = after.or_else(|| line.strip_prefix("@group(0) @binding(").and_then(|rest| rest.split("> ").nth(1).or(rest.split("var ").nth(1))));
                let Some(name) = name.and_then(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_').next()) else { continue };
                // The fields of the constants are not names of their own.
                let used = words.contains(name) && (name != "exposure" || code.contains("exposure()"));
                assert_eq!(used, imported.contains(name), "{program:?}: {name}");
            }
        }
    }

    /// The layouts say what the shaders say: number, kind and format of each binding.
    #[test]
    fn the_layouts_are_those_of_the_shaders() {
        for program in PROGRAMS {
            let module = validate(&whole(program));
            let layout = program.layout();
            let mut bindings: Vec<_> = module.global_variables.iter().filter_map(|(_, it)| Some((it.binding.as_ref()?.binding, it))).collect();
            bindings.sort_by_key(|(number, _)| *number);
            assert_eq!(bindings.len(), layout.entries.len(), "{program:?}");
            for ((number, variable), entry) in bindings.into_iter().zip(&layout.entries) {
                assert_eq!(number, entry.binding, "{program:?}");
                let inner = &module.types[variable.ty].inner;
                let same = match (&entry.ty, variable.space) {
                    (BindingType::Buffer { ty: BufferBindingType::Uniform, .. }, naga::AddressSpace::Uniform) => true,
                    (BindingType::Buffer { ty: BufferBindingType::Storage { read_only }, .. }, naga::AddressSpace::Storage { access }) => {
                        *read_only != access.contains(naga::StorageAccess::STORE)
                    }
                    (BindingType::Sampler(_), naga::AddressSpace::Handle) => matches!(inner, naga::TypeInner::Sampler { .. }),
                    (BindingType::StorageTexture { format, .. }, naga::AddressSpace::Handle) => {
                        let wanted = match *format {
                            R8 => naga::StorageFormat::R8Unorm,
                            R16 => naga::StorageFormat::R16Float,
                            R32 => naga::StorageFormat::R32Float,
                            RG16 => naga::StorageFormat::Rg16Float,
                            RGBA8 => naga::StorageFormat::Rgba8Unorm,
                            _ => naga::StorageFormat::Rgba16Float,
                        };
                        matches!(inner, naga::TypeInner::Image { class: naga::ImageClass::Storage { format, .. }, .. } if *format == wanted)
                    }
                    (BindingType::Texture { sample_type: TextureSampleType::Depth, .. }, naga::AddressSpace::Handle) => {
                        matches!(inner, naga::TypeInner::Image { class: naga::ImageClass::Depth { .. }, .. })
                    }
                    (BindingType::Texture { .. }, naga::AddressSpace::Handle) => {
                        matches!(inner, naga::TypeInner::Image { class: naga::ImageClass::Sampled { .. }, .. })
                    }
                    _ => false,
                };
                assert!(same, "{program:?}, binding {number}: {inner:?} is not {:?}", entry.ty);
            }
        }
    }

    /// The constants are in the order and of the size that the shader reads.
    #[test]
    fn the_constants_are_those_of_the_shader() {
        let module = validate(&whole(Program::Accumulate));
        let (_, constants) = module.types.iter().find(|(_, it)| it.name.as_deref() == Some("FsrConstants")).unwrap();
        let naga::TypeInner::Struct { span, members } = &constants.inner else { panic!() };
        assert_eq!(*span as usize, size_of::<GpuConstants>());
        let offsets: Vec<u32> = members.iter().map(|member| member.offset).collect();
        assert_eq!(offsets, [0, 8, 16, 24, 32, 40, 48, 56, 64, 68, 72, 76]);
        assert_eq!(members[7].name.as_deref(), Some("downscale"));
    }

    #[test]
    fn the_systems_start() {
        let mut world = World::new();
        IntoSystem::into_system(init_fsr).initialize(&mut world);
        IntoSystem::into_system(follow_programs).initialize(&mut world);
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_reactive_scale).initialize(&mut world);
        IntoSystem::into_system(prepare_views).initialize(&mut world);
        IntoSystem::into_system(keep_opaque).initialize(&mut world);
        IntoSystem::into_system(find_reactive).initialize(&mut world);
        IntoSystem::into_system(upscale).initialize(&mut world);
        IntoSystem::into_system(keep_exposure).initialize(&mut world);
    }
}
