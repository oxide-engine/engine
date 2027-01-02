//! Render world of the Gaussian splats.
//!
//! - [`GpuSplatCloud`]: the splats and SH coefficients of an `.oxsplat` in two
//!   storage buffers (a `RenderAsset`: the main world keeps only the header).
//! - Extraction: every visible [`GaussianSplat`] with its transform, uniforms
//!   and render layers.
//! - Per view ([`ViewSplats`]): the clouds it sees (layers, frustum), their
//!   parameters, a list of projected splats, keys, the sorted order, the
//!   histogram and the indirect arguments, all sized to the splats it sees.
//! - Pass, after the transparent pass of each 3D view: `splat_project`
//!   (one dispatch per cloud), `splat_sort` (scan + scatter), `splat_draw` (one
//!   indirect draw for every cloud of the view, so clouds that intersect blend
//!   in the right order).

use bevy::asset::{AssetId, embedded_asset, load_embedded_asset};
use bevy::camera::visibility::RenderLayers;
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::ecs::system::SystemParamItem;
use bevy::ecs::system::lifetimeless::SRes;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::asset::RenderAssetUsages;
use bevy::render::render_asset::{AssetExtractionError, PrepareAssetError, RenderAsset, RenderAssetPlugin, RenderAssets};
use bevy::render::render_resource::binding_types::{storage_buffer_read_only_sized, storage_buffer_sized, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Extract, Render, RenderApp, RenderStartup, RenderSystems};

use super::core::{HEADER_BYTES, SPLAT_BYTES, sh_words};
use super::{GaussianSplat, SplatAsset, SplatHandles};
use crate::patina::radiance_cache::{RadianceCache, RadianceCachePipelines};

/// Depth keys of the counting sort (`KEYS` in `splat.wesl`).
const KEYS: u64 = 65536;
/// `Projected` in `splat.wesl`.
const PROJECTED_BYTES: u64 = 32;
/// Workgroups per row of a 2D dispatch (`SCATTER_GROUPS_X` in `splat.wesl`).
const GROUPS_X: u32 = 32768;
/// `u32` words of the state buffer: visible count (0), then unused.
const STATE_WORDS: u64 = 4;
/// `u32` words of the indirect arguments: draw (0..4), dispatch (4..7).
const ARGS_WORDS: u64 = 8;
/// Byte offset of the scatter dispatch arguments.
const DISPATCH_ARGS_OFFSET: u64 = 16;

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "splat.wesl");
    app.add_plugins(RenderAssetPlugin::<GpuSplatCloud>::default());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedClouds>()
        .init_resource::<ViewSplats>()
        .add_systems(RenderStartup, init_pipelines.after(crate::patina::radiance_cache::init_radiance_cache))
        .add_systems(ExtractSchedule, extract_clouds)
        .add_systems(Render, prepare_views.in_set(RenderSystems::PrepareBindGroups))
        .add_systems(Core3d, splat_pass.after(main_transparent_pass_3d).after(crate::shader_complexity::CostCopy).in_set(crate::fsr::Picture::SeeThrough).in_set(Core3dSystems::MainPass));
}

// ---------------------------------------------------------------------------
// GPU asset.

/// The splats of an `.oxsplat` on the GPU.
pub struct GpuSplatCloud {
    splats: Buffer,
    /// At least one word, so the binding is never empty.
    sh: Buffer,
    count: u32,
    /// SH bands in the buffer (0 when the file had none or they did not fit).
    sh_degree: u32,
    min: Vec3,
    max: Vec3,
    /// Group 1 of the projection, made on first use.
    group: std::sync::OnceLock<BindGroup>,
}

impl RenderAsset for GpuSplatCloud {
    type SourceAsset = SplatAsset;
    type Param = SRes<RenderDevice>;

    fn asset_usage(_: &SplatAsset) -> RenderAssetUsages {
        RenderAssetUsages::RENDER_WORLD
    }

    fn byte_len(source: &SplatAsset) -> Option<usize> {
        Some(source.data.len())
    }

    fn take_gpu_data(source: &mut SplatAsset, _: Option<&Self>) -> Result<SplatAsset, AssetExtractionError> {
        if source.data.is_empty() && source.header.count > 0 {
            return Err(AssetExtractionError::AlreadyExtracted);
        }
        Ok(SplatAsset { header: source.header, data: std::mem::take(&mut source.data) })
    }

    fn prepare_asset(
        source: SplatAsset,
        _: AssetId<SplatAsset>,
        device: &mut SystemParamItem<Self::Param>,
        _: Option<&Self>,
    ) -> Result<Self, PrepareAssetError<SplatAsset>> {
        let header = source.header;
        let limit = device.limits().max_storage_buffer_binding_size as usize;
        let mut count = header.count as usize;
        if count * SPLAT_BYTES > limit {
            let fits = limit / SPLAT_BYTES;
            error!("Gaussian splat: {count} splats do not fit in a GPU buffer, drawing the first {fits}");
            count = fits;
        }
        let splat_bytes = &source.data[..count * SPLAT_BYTES];
        let mut sh_degree = header.sh_degree;
        let sh_start = header.count as usize * SPLAT_BYTES;
        let sh_len = header.count as usize * sh_words(sh_degree) * 4;
        if sh_len > limit {
            warn!("Gaussian splat: the spherical harmonics ({} MiB) do not fit in a GPU buffer, view-dependent colour is off", sh_len >> 20);
            sh_degree = 0;
        }
        let sh_bytes: &[u8] = if sh_degree > 0 { &source.data[sh_start..sh_start + sh_len] } else { &[0; 4] };
        let splats = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("splats"),
            contents: if splat_bytes.is_empty() { &[0; SPLAT_BYTES] } else { splat_bytes },
            usage: BufferUsages::STORAGE,
        });
        let sh = device.create_buffer_with_data(&BufferInitDescriptor { label: Some("splat_sh"), contents: sh_bytes, usage: BufferUsages::STORAGE });
        Ok(Self {
            splats,
            sh,
            count: count as u32,
            sh_degree,
            min: Vec3::from_array(header.min),
            max: Vec3::from_array(header.max),
            group: std::sync::OnceLock::new(),
        })
    }
}

const _: () = assert!(HEADER_BYTES % 4 == 0);

// ---------------------------------------------------------------------------
// Extraction.

struct ExtractedCloud {
    asset: AssetId<SplatAsset>,
    world_from_local: Mat4,
    splat: GaussianSplat,
    layers: RenderLayers,
}

#[derive(Resource, Default)]
struct ExtractedClouds {
    clouds: Vec<ExtractedCloud>,
    time: f32,
}

fn extract_clouds(
    splats: Extract<Query<(Entity, &GaussianSplat, &GlobalTransform, &InheritedVisibility, Option<&RenderLayers>)>>,
    handles: Extract<Res<SplatHandles>>,
    time: Extract<Res<Time<Real>>>,
    mut extracted: ResMut<ExtractedClouds>,
) {
    extracted.clouds.clear();
    // Real time, like the particles: the deformations move in the editor too.
    extracted.time = time.elapsed_secs_wrapped();
    for (entity, splat, transform, visibility, layers) in &splats {
        if !visibility.get() {
            continue;
        }
        let Some((_, handle)) = handles.0.get(&entity) else { continue };
        extracted.clouds.push(ExtractedCloud {
            asset: handle.id(),
            world_from_local: transform.to_matrix(),
            splat: splat.clone(),
            layers: layers.cloned().unwrap_or_default(),
        });
    }
}

// ---------------------------------------------------------------------------
// Pipelines.

/// `Cloud` in `splat.wesl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuCloud {
    world_from_local: [[f32; 4]; 4],
    local_from_world: [[f32; 4]; 4],
    center: [f32; 4],
    tint: [f32; 4],
    shape: [f32; 4],
    deform: [f32; 4],
    twist: [f32; 4],
    info: [u32; 4],
}

#[derive(Resource)]
struct SplatPipelines {
    empty_layout: BindGroupLayoutDescriptor,
    view_layout: BindGroupLayoutDescriptor,
    cloud_layout: BindGroupLayoutDescriptor,
    work_layout: BindGroupLayoutDescriptor,
    args_layout: BindGroupLayoutDescriptor,
    draw_layout: BindGroupLayoutDescriptor,
    project: CachedComputePipelineId,
    scan: CachedComputePipelineId,
    scatter: CachedComputePipelineId,
    draw: HashMap<(TextureFormat, u32), CachedRenderPipelineId>,
    shader: Handle<Shader>,
    empty_group: Option<BindGroup>,
}

fn init_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
    radiance: Option<Res<RadianceCachePipelines>>,
) {
    let Some(radiance) = radiance else {
        warn!("Gaussian splats need Patina's radiance cache bindings: splats are off");
        return;
    };
    let shader = load_embedded_asset!(asset_server.as_ref(), "splat.wesl");
    let empty_layout = BindGroupLayoutDescriptor::new("splat_empty_layout", &[]);
    let view_layout = BindGroupLayoutDescriptor::new(
        "splat_view_layout",
        &BindGroupLayoutEntries::single(ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE, uniform_buffer::<ViewUniform>(true)),
    );
    let cloud_layout = BindGroupLayoutDescriptor::new(
        "splat_cloud_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (storage_buffer_read_only_sized(false, None), storage_buffer_read_only_sized(false, None)),
        ),
    );
    let work_layout = BindGroupLayoutDescriptor::new(
        "splat_work_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                storage_buffer_read_only_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let args_layout = BindGroupLayoutDescriptor::new(
        "splat_args_layout",
        &BindGroupLayoutEntries::single(ShaderStages::COMPUTE, storage_buffer_sized(false, None)),
    );
    let draw_layout = BindGroupLayoutDescriptor::new(
        "splat_draw_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX,
            ((2, storage_buffer_read_only_sized(false, None)), (3, storage_buffer_read_only_sized(false, None))),
        ),
    );
    let compute = |label: &'static str, layout: Vec<BindGroupLayoutDescriptor>, immediate_size: u32| ComputePipelineDescriptor {
        label: Some(label.into()),
        layout,
        immediate_size,
        shader: shader.clone(),
        entry_point: Some(label.trim_start_matches("splat_").into()),
        ..default()
    };
    let project = pipeline_cache.queue_compute_pipeline(compute(
        "splat_project",
        vec![view_layout.clone(), cloud_layout.clone(), work_layout.clone(), empty_layout.clone(), radiance.lookup_layout.clone()],
        16,
    ));
    let scan = pipeline_cache.queue_compute_pipeline(compute(
        "splat_scan",
        vec![empty_layout.clone(), empty_layout.clone(), work_layout.clone(), args_layout.clone()],
        0,
    ));
    let scatter =
        pipeline_cache.queue_compute_pipeline(compute("splat_scatter", vec![empty_layout.clone(), empty_layout.clone(), work_layout.clone()], 0));
    commands.insert_resource(SplatPipelines {
        empty_layout,
        view_layout,
        cloud_layout,
        work_layout,
        args_layout,
        draw_layout,
        project,
        scan,
        scatter,
        draw: HashMap::default(),
        shader,
        empty_group: None,
    });
}

impl SplatPipelines {
    fn draw_pipeline(&mut self, cache: &PipelineCache, format: TextureFormat, samples: u32) -> CachedRenderPipelineId {
        let (view_layout, draw_layout, shader) = (self.view_layout.clone(), self.draw_layout.clone(), self.shader.clone());
        *self.draw.entry((format, samples)).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("splat_draw".into()),
                layout: vec![view_layout, draw_layout],
                vertex: VertexState { shader: shader.clone(), entry_point: Some("splat_vertex".into()), ..default() },
                primitive: PrimitiveState { topology: PrimitiveTopology::TriangleStrip, ..default() },
                fragment: Some(FragmentState {
                    shader,
                    entry_point: Some("splat_fragment".into()),
                    targets: vec![Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                    ..default()
                }),
                // The scene's depth (Bevy and Facet) hides the splats; they do
                // not write it.
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                multisample: MultisampleState { count: samples, ..default() },
                ..default()
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Per view.

struct ViewCloud {
    group: BindGroup,
    count: u32,
}

/// Buffers of a view, reused while they are large enough.
struct ViewBuffers {
    capacity: u64,
    clouds_capacity: u64,
    clouds: Buffer,
    projected: Buffer,
    keys: Buffer,
    sorted: Buffer,
    histogram: Buffer,
    state: Buffer,
    args: Buffer,
}

struct ViewData {
    buffers: ViewBuffers,
    clouds: Vec<ViewCloud>,
    work_group: BindGroup,
    args_group: BindGroup,
    draw_group: BindGroup,
    patina_group: BindGroup,
}

#[derive(Resource, Default)]
struct ViewSplats(HashMap<Entity, ViewData>);

impl ViewBuffers {
    fn new(device: &RenderDevice, capacity: u64, clouds_capacity: u64) -> Self {
        let storage = |label: &'static str, size: u64, extra: BufferUsages| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size: size.max(16),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | extra,
                mapped_at_creation: false,
            })
        };
        Self {
            capacity,
            clouds_capacity,
            clouds: storage("splat_clouds", clouds_capacity * size_of::<GpuCloud>() as u64, BufferUsages::empty()),
            projected: storage("splat_projected", capacity * PROJECTED_BYTES, BufferUsages::empty()),
            keys: storage("splat_keys", capacity * 4, BufferUsages::empty()),
            sorted: storage("splat_sorted", capacity * 4, BufferUsages::empty()),
            histogram: storage("splat_histogram", KEYS * 4, BufferUsages::empty()),
            state: storage("splat_state", STATE_WORDS * 4, BufferUsages::empty()),
            args: storage("splat_args", ARGS_WORDS * 4, BufferUsages::INDIRECT),
        }
    }
}

/// The world-space corners of a cloud's bounds, grown by `margin`, are all
/// outside one plane of the view's clip space.
fn outside_view(clip_from_world: Mat4, world_from_local: Mat4, min: Vec3, max: Vec3, margin: f32) -> bool {
    let (min, max) = (min - margin, max + margin);
    let corners: Vec<Vec4> = (0..8)
        .map(|i| {
            let local = Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            );
            clip_from_world * world_from_local * local.extend(1.0)
        })
        .collect();
    let all = |test: &dyn Fn(Vec4) -> bool| corners.iter().all(|c| test(*c));
    all(&|c| c.x < -c.w) || all(&|c| c.x > c.w) || all(&|c| c.y < -c.w) || all(&|c| c.y > c.w) || all(&|c| c.w <= 0.0)
}

#[allow(clippy::too_many_arguments)]
fn prepare_views(
    pipelines: Option<ResMut<SplatPipelines>>,
    radiance: Option<ResMut<RadianceCachePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    extracted: Res<ExtractedClouds>,
    clouds: Res<RenderAssets<GpuSplatCloud>>,
    views: Query<(Entity, &ExtractedView, &ViewTarget, Option<&Msaa>, Option<&RenderLayers>, Option<&RadianceCache>)>,
    mut view_splats: ResMut<ViewSplats>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let (Some(mut pipelines), Some(mut radiance)) = (pipelines, radiance) else { return };
    if extracted.clouds.is_empty() {
        view_splats.0.clear();
        return;
    }
    if pipelines.empty_group.is_none() {
        pipelines.empty_group =
            Some(device.create_bind_group("splat_empty", &pipeline_cache.get_bind_group_layout(&pipelines.empty_layout), &[]));
    }
    let cloud_layout = pipeline_cache.get_bind_group_layout(&pipelines.cloud_layout);
    let mut seen = Vec::new();
    for (view_entity, view, target, msaa, layers, cache) in &views {
        let layers = layers.cloned().unwrap_or_default();
        let clip_from_world = view.clip_from_world.unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let mut params = Vec::new();
        let mut view_clouds = Vec::new();
        for e in &extracted.clouds {
            if !e.layers.intersects(&layers) {
                continue;
            }
            let Some(gpu) = clouds.get(e.asset) else { continue };
            if gpu.count == 0 {
                continue;
            }
            let s = &e.splat;
            let d = &s.deform;
            // Splats reach past their centres by a few standard deviations;
            // deformations move them further.
            let extent = (gpu.max - gpu.min).length();
            let margin = extent * 0.1 * s.size.max(1.0) + d.explode.abs() + d.noise.abs() + 0.5;
            if d.twist == 0.0 && outside_view(clip_from_world, e.world_from_local, gpu.min, gpu.max, margin) {
                continue;
            }
            let tint = s.tint.to_linear();
            let intensity = s.intensity.max(0.0);
            let degree = s.sh_degree.min(gpu.sh_degree);
            params.push(GpuCloud {
                world_from_local: e.world_from_local.to_cols_array_2d(),
                local_from_world: e.world_from_local.inverse().to_cols_array_2d(),
                center: ((gpu.min + gpu.max) * 0.5).extend(extracted.time).to_array(),
                tint: [tint.red * intensity, tint.green * intensity, tint.blue * intensity, s.opacity.max(0.0) * tint.alpha],
                shape: [s.size.max(0.0), s.lighting.clamp(0.0, 1.0), d.dissolve.clamp(0.0, 1.0), 0.0],
                deform: [d.noise, d.noise_frequency, d.noise_speed, d.explode],
                twist: [d.twist, 0.0, 0.0, 0.0],
                info: [degree, sh_words(gpu.sh_degree) as u32, gpu.count, 0],
            });
            let group = gpu
                .group
                .get_or_init(|| {
                    device.create_bind_group(
                        "splat_cloud",
                        &cloud_layout,
                        &BindGroupEntries::sequential((gpu.splats.as_entire_binding(), gpu.sh.as_entire_binding())),
                    )
                })
                .clone();
            view_clouds.push(ViewCloud { group, count: gpu.count });
        }
        if view_clouds.is_empty() {
            continue;
        }
        seen.push(view_entity);
        let samples = msaa.map_or(1, |m| m.samples());
        pipelines.draw_pipeline(&pipeline_cache, target.main_texture_format(), samples);

        let total: u64 = view_clouds.iter().map(|c| c.count as u64).sum();
        let rebuild = view_splats
            .0
            .get(&view_entity)
            .is_none_or(|v| v.buffers.capacity < total || v.buffers.clouds_capacity < params.len() as u64);
        let buffers = if rebuild {
            // Some room to grow, so a cloud that appears does not reallocate at once.
            ViewBuffers::new(&device, total + total / 4, (params.len() as u64).next_power_of_two())
        } else {
            view_splats.0.remove(&view_entity).expect("checked").buffers
        };
        queue.write_buffer(&buffers.clouds, 0, bytemuck::cast_slice(&params));
        let work_group = device.create_bind_group(
            "splat_work",
            &pipeline_cache.get_bind_group_layout(&pipelines.work_layout),
            &BindGroupEntries::sequential((
                buffers.clouds.as_entire_binding(),
                buffers.projected.as_entire_binding(),
                buffers.keys.as_entire_binding(),
                buffers.sorted.as_entire_binding(),
                buffers.histogram.as_entire_binding(),
                buffers.state.as_entire_binding(),
            )),
        );
        let args_group = device.create_bind_group(
            "splat_args",
            &pipeline_cache.get_bind_group_layout(&pipelines.args_layout),
            &BindGroupEntries::single(buffers.args.as_entire_binding()),
        );
        let draw_group = device.create_bind_group(
            "splat_draw",
            &pipeline_cache.get_bind_group_layout(&pipelines.draw_layout),
            &BindGroupEntries::with_indices(((2, buffers.projected.as_entire_binding()), (3, buffers.sorted.as_entire_binding()))),
        );
        let patina_group = match cache {
            Some(cache) => radiance.lookup_bind_group(&device, &pipeline_cache, cache),
            None => radiance.dummy_lookup(&device, &pipeline_cache).clone(),
        };
        view_splats.0.insert(view_entity, ViewData { buffers, clouds: view_clouds, work_group, args_group, draw_group, patina_group });
    }
    view_splats.0.retain(|entity, _| seen.contains(entity));
}

// ---------------------------------------------------------------------------
// Pass.

fn splat_pass(
    view: ViewQuery<(&ExtractedCamera, &ViewTarget, &ViewDepthStencilTexture, &ViewUniformOffset, Option<&Msaa>)>,
    pipelines: Option<Res<SplatPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_splats: Res<ViewSplats>,
    view_uniforms: Res<ViewUniforms>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();
    let (camera, target, depth, view_offset, msaa) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(data) = view_splats.0.get(&view_entity) else { return };
    let Some(view_binding) = view_uniforms.uniforms.binding() else { return };
    let Some(empty) = pipelines.empty_group.as_ref() else { return };
    let samples = msaa.map_or(1, |m| m.samples());
    let (Some(project), Some(scan), Some(scatter), Some(draw)) = (
        pipeline_cache.get_compute_pipeline(pipelines.project),
        pipeline_cache.get_compute_pipeline(pipelines.scan),
        pipeline_cache.get_compute_pipeline(pipelines.scatter),
        pipelines.draw.get(&(target.main_texture_format(), samples)).and_then(|id| pipeline_cache.get_render_pipeline(*id)),
    ) else {
        return;
    };
    let view_group = device.create_bind_group(
        "splat_view",
        &pipeline_cache.get_bind_group_layout(&pipelines.view_layout),
        &BindGroupEntries::single(view_binding),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let b = &data.buffers;

    let encoder = ctx.command_encoder();
    encoder.clear_buffer(&b.histogram, 0, None);
    encoder.clear_buffer(&b.state, 0, None);
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("splat_project"), timestamp_writes: None });
        let span = diagnostics.pass_span(&mut pass, "splat_project");
        pass.set_pipeline(project);
        pass.set_bind_group(0, &view_group, &[view_offset.offset]);
        pass.set_bind_group(2, &data.work_group, &[]);
        pass.set_bind_group(3, empty, &[]);
        pass.set_bind_group(4, &data.patina_group, &[]);
        for (index, cloud) in data.clouds.iter().enumerate() {
            let groups = cloud.count.div_ceil(256);
            let x = groups.min(GROUPS_X);
            let y = groups.div_ceil(x);
            pass.set_bind_group(1, &cloud.group, &[]);
            pass.set_immediates(0, bytemuck::bytes_of(&[index as u32, cloud.count, x, 0]));
            pass.dispatch_workgroups(x, y, 1);
        }
        span.end(&mut pass);
    }
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("splat_sort"), timestamp_writes: None });
        let span = diagnostics.pass_span(&mut pass, "splat_sort");
        pass.set_bind_group(0, empty, &[]);
        pass.set_bind_group(1, empty, &[]);
        pass.set_bind_group(2, &data.work_group, &[]);
        pass.set_bind_group(3, &data.args_group, &[]);
        pass.set_pipeline(scan);
        pass.dispatch_workgroups(1, 1, 1);
        // The scatter does not bind the arguments it is dispatched with.
        pass.set_pipeline(scatter);
        pass.dispatch_workgroups_indirect(&b.args, DISPATCH_ARGS_OFFSET);
        span.end(&mut pass);
    }

    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("splat_draw"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let span = diagnostics.pass_span(&mut pass, "splat_draw");
    if let Some(viewport) = camera.viewport.as_ref() {
        pass.set_camera_viewport(viewport);
    }
    pass.set_render_pipeline(draw);
    pass.set_bind_group(0, &view_group, &[view_offset.offset]);
    pass.set_bind_group(1, &data.draw_group, &[]);
    pass.draw_indirect(&b.args, 0);
    span.end(&mut pass);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_initialize() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_clouds).initialize(&mut world);
        IntoSystem::into_system(prepare_views).initialize(&mut World::new());
        IntoSystem::into_system(init_pipelines).initialize(&mut World::new());
        IntoSystem::into_system(splat_pass).initialize(&mut World::new());
    }

    #[test]
    fn gpu_cloud_matches_the_shader() {
        // `Cloud` in splat.wesl: two mat4, five vec4<f32>, one vec4<u32>.
        assert_eq!(size_of::<GpuCloud>(), 2 * 64 + 6 * 16);
    }

    #[test]
    fn clouds_behind_or_beside_the_camera_are_culled() {
        // A camera at the origin looking down -Z: the view is the identity.
        let projection = PerspectiveProjection { fov: 1.0, aspect_ratio: 1.0, near: 0.1, ..default() };
        let clip_from_world = bevy::camera::CameraProjection::get_clip_from_view(&projection);
        let at = |p: Vec3| Mat4::from_translation(p);
        let (min, max) = (Vec3::splat(-1.0), Vec3::splat(1.0));
        assert!(!outside_view(clip_from_world, at(Vec3::new(0.0, 0.0, -10.0)), min, max, 0.0));
        assert!(outside_view(clip_from_world, at(Vec3::new(0.0, 0.0, 10.0)), min, max, 0.0));
        assert!(outside_view(clip_from_world, at(Vec3::new(100.0, 0.0, -10.0)), min, max, 0.0));
        assert!(!outside_view(clip_from_world, at(Vec3::new(0.0, 0.0, 0.0)), min, max, 0.0));
    }
}
