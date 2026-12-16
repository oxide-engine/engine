//! Indirect light volume for translucents and fog (F8, ch. 09 §4).
//!
//! A grid of froxels per view (32 pixels, 26 exponential slices up to
//! 80 m). In each froxel 9 rays gather light from the global SDF, from the
//! opaque radiance cache and from the sky, with a reprojected temporal accumulation.
//! The consumer is the volumetric fog: on cameras with Bevy's `VolumetricFog`
//! an additive pass scatters that light into the `FogVolume`s. The volume is
//! computed only when needed (fog present or visualizer
//! `patina.translucency_volume`).
//!
//! Bevy's translucent materials do not read it yet: it would require touching
//! their shaders (see `docs/patina.md`).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::light::{FogVolume, VolumetricFog};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{
    sampler, texture_3d, texture_depth_2d, texture_storage_3d, uniform_buffer, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};
use oxide_protocol::visualization::Visualization;

use super::lighting::PatinaLights;
use super::radiance_cache::{RadianceCache, RadianceCachePipelines};
use super::sdf_gpu::{SdfCullGrid, SdfGpu};
use super::settings::{Patina, PatinaSettings};
use crate::visualize::ActiveVisualization;

/// Pixels per froxel in XY (`gi.TranslucencyVolume.GridPixelSize`).
const GRID_PIXELS: u32 = 32;
/// Distribution in Z (S, O, Z) with S in 1/m: the (0.01 / cm, 1, 4) of the specification.
const DISTRIBUTION: [f32; 4] = [1.0, 1.0, 4.0, 0.0];
/// End of the volume, in metres (8000 units of the specification).
const END_DISTANCE: f32 = 80.0;
const HISTORY_WEIGHT: f32 = 0.9;
const MAX_FOG_VOLUMES: usize = 8;

fn slice_count() -> u32 {
    ((END_DISTANCE * DISTRIBUTION[0] + DISTRIBUTION[1]).log2() * DISTRIBUTION[2]).ceil() as u32
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuVolumeParams {
    previous_clip_from_world: [f32; 16],
    info: [u32; 4],
    values: [f32; 4],
    distribution: [f32; 4],
    sky: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuFogVolume {
    local_from_world: [f32; 16],
    coefficients: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuFogParams {
    info: [u32; 4],
    volumes: [GpuFogVolume; MAX_FOG_VOLUMES],
}

/// The volume of a view: two pairs (ambient, directional) in turns.
#[derive(Component)]
pub struct TranslucencyVolume {
    size: UVec3,
    pairs: [[TextureView; 2]; 2],
    frame: AtomicU32,
    /// `clip_from_world` of the previous frame, for the reprojection.
    previous: Mutex<Option<Mat4>>,
    /// Frame of the last update (0 = never).
    updated: AtomicU32,
}

impl TranslucencyVolume {
    /// The mean radiance of the frame (rgb), after the update.
    pub fn ambient_view(&self) -> &TextureView {
        &self.pairs[(self.frame.load(Ordering::Relaxed) % 2) as usize][0]
    }

    pub fn is_updated(&self) -> bool {
        self.updated.load(Ordering::Relaxed) != 0
    }
}

#[derive(Resource)]
struct TranslucencyPipelines {
    trace_layout: BindGroupLayoutDescriptor,
    trace: CachedComputePipelineId,
    fog_layout: BindGroupLayoutDescriptor,
    fog_shader: Handle<Shader>,
    fullscreen: FullscreenShader,
    sampler: Sampler,
}

#[derive(Resource, Default)]
struct FogPipelines(bevy::platform::collections::HashMap<TextureFormat, CachedRenderPipelineId>);

pub(super) fn build(app: &mut App) {
    bevy::shader::load_shader_library!(app, "shaders/translucency_common.wesl");
    embedded_asset!(app, "shaders/translucency_volume.wesl");
    embedded_asset!(app, "shaders/fog_inscatter.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<FogPipelines>()
        .add_systems(
            RenderStartup,
            init_translucency.after(super::sdf_gpu::init_sdf_gpu).after(super::radiance_cache::init_radiance_cache),
        )
        .add_systems(Render, prepare_translucency_volume.in_set(RenderSystems::PrepareResources))
        .add_systems(
            Core3d,
            (
                patina_translucency_volume.after(super::gather::patina_gather).before(Core3dSystems::MainPass),
                patina_fog_inscatter.after(Core3dSystems::MainPass).before(Core3dSystems::EarlyPostProcess),
            ),
        );
}

fn init_translucency(
    mut commands: Commands,
    device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
    fullscreen: Res<FullscreenShader>,
    sdf: Res<SdfGpu>,
    radiance_cache: Res<RadianceCachePipelines>,
) {
    let filterable_3d = || texture_3d(TextureSampleType::Float { filterable: true });
    let trace_layout = BindGroupLayoutDescriptor::new(
        "patina_translucency_volume",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_depth_2d(),
                filterable_3d(),
                filterable_3d(),
                sampler(SamplerBindingType::Filtering),
                texture_storage_3d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                texture_storage_3d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let trace = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("patina_translucency_volume".into()),
        layout: vec![
            trace_layout.clone(),
            sdf.scene_layout.clone(),
            sdf.global_layout.clone(),
            sdf.cull_layout.clone(),
            radiance_cache.lookup_layout.clone(),
        ],
        shader: load_embedded_asset!(asset_server.as_ref(), "shaders/translucency_volume.wesl"),
        entry_point: Some("trace".into()),
        ..default()
    });
    let fog_layout = BindGroupLayoutDescriptor::new(
        "patina_fog_inscatter",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<ViewUniform>(true),
                uniform_buffer_sized(false, None),
                texture_depth_2d(),
                filterable_3d(),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("patina_translucency_sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        ..default()
    });
    commands.insert_resource(TranslucencyPipelines {
        trace_layout,
        trace,
        fog_layout,
        fog_shader: load_embedded_asset!(asset_server.as_ref(), "shaders/fog_inscatter.wesl"),
        fullscreen: fullscreen.clone(),
        sampler,
    });
}

fn volume_texture(device: &RenderDevice, label: &'static str, size: UVec3) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: size.z },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
        .create_view(&TextureViewDescriptor::default())
}

fn prepare_translucency_volume(
    mut commands: Commands,
    device: Res<RenderDevice>,
    views: Query<(Entity, &ExtractedCamera, Option<&TranslucencyVolume>), With<Patina>>,
) {
    for (entity, camera, existing) in &views {
        let Some(size) = camera.physical_viewport_size else { continue };
        let grid = UVec3::new(size.x.div_ceil(GRID_PIXELS), size.y.div_ceil(GRID_PIXELS), slice_count());
        if existing.is_some_and(|v| v.size == grid) {
            continue;
        }
        let texture = |label| volume_texture(&device, label, grid);
        commands.entity(entity).insert(TranslucencyVolume {
            size: grid,
            pairs: [
                [texture("patina_translucency_ambient_a"), texture("patina_translucency_directional_a")],
                [texture("patina_translucency_ambient_b"), texture("patina_translucency_directional_b")],
            ],
            frame: AtomicU32::new(0),
            previous: Mutex::new(None),
            updated: AtomicU32::new(0),
        });
    }
}

fn volume_params(
    settings: Option<&PatinaSettings>,
    lights: Option<&PatinaLights>,
    patina: &Patina,
    frame: u32,
    previous: Option<Mat4>,
    slices: u32,
) -> GpuVolumeParams {
    let pre_exposure = settings.map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let trace_scale = settings.map(|s| s.trace_distance_scale).unwrap_or(1.0);
    GpuVolumeParams {
        previous_clip_from_world: previous.unwrap_or(Mat4::IDENTITY).to_cols_array(),
        info: [frame, previous.is_some() as u32, slices, 0],
        values: [pre_exposure, patina.max_trace_distance.min(100.0) * trace_scale, HISTORY_WEIGHT, END_DISTANCE],
        distribution: DISTRIBUTION,
        sky: lights.map(|l| l.sky).unwrap_or_default(),
    }
}

/// The volume is needed: volumetric fog on the camera with at least one volume, or the visualizer.
fn wanted(has_fog: bool, fog_volumes: usize, active: Option<Visualization>) -> bool {
    (has_fog && fog_volumes > 0) || active == Some(Visualization::TranslucencyVolume)
}

#[allow(clippy::too_many_arguments)]
fn patina_translucency_volume(
    view: ViewQuery<(
        &ExtractedView,
        &ViewPrepassTextures,
        &ViewUniformOffset,
        &TranslucencyVolume,
        &SdfCullGrid,
        Option<&RadianceCache>,
        &Patina,
        Has<VolumetricFog>,
    )>,
    fog_volumes: Query<(), With<FogVolume>>,
    pipelines: Option<Res<TranslucencyPipelines>>,
    radiance_cache: Option<ResMut<RadianceCachePipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    sdf: Res<SdfGpu>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    active: Res<ActiveVisualization>,
    mut ctx: RenderContext,
) {
    let (extracted, prepass, view_offset, volume, cull, cache, patina, has_fog) = view.into_inner();
    if !wanted(has_fog, fog_volumes.iter().count(), active.0) {
        // The history is no longer valid after a pause.
        *volume.previous.lock().unwrap() = None;
        return;
    }
    let (Some(pipelines), Some(mut radiance_cache)) = (pipelines, radiance_cache) else { return };
    let Some(trace) = pipeline_cache.get_compute_pipeline(pipelines.trace) else { return };
    let (Some(view_binding), Some(depth)) = (view_uniforms.uniforms.binding(), prepass.depth_only_view()) else {
        return;
    };
    let (Some(scene), Some(global)) = (&sdf.scene_bind_group, &sdf.global_bind_group) else { return };
    let device = ctx.render_device().clone();
    let lookup = match cache {
        Some(cache) => radiance_cache.lookup_bind_group(&device, &pipeline_cache, cache),
        None => radiance_cache.dummy_lookup(&device, &pipeline_cache).clone(),
    };
    let frame = volume.frame.fetch_add(1, Ordering::Relaxed) + 1;
    let clip_from_world = extracted.clip_from_view * extracted.world_from_view.to_matrix().inverse();
    let previous = volume.previous.lock().unwrap().replace(clip_from_world);
    let params = volume_params(settings.as_deref(), lights.as_deref(), patina, frame, previous, volume.size.z);
    let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_translucency_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    // Writes to the pair (frame % 2), reads the other.
    let (write, read) = (&volume.pairs[(frame % 2) as usize], &volume.pairs[((frame + 1) % 2) as usize]);
    let bind_group = device.create_bind_group(
        "patina_translucency_volume",
        &pipeline_cache.get_bind_group_layout(&pipelines.trace_layout),
        &BindGroupEntries::sequential((
            view_binding,
            params_buffer.as_entire_binding(),
            depth,
            &read[0],
            &read[1],
            &pipelines.sampler,
            &write[0],
            &write[1],
        )),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_translucency_volume"), timestamp_writes: None });
    use bevy::render::diagnostic::RecordDiagnostics;
    let span = diagnostics.pass_span(&mut pass, "patina_translucency_volume");
    pass.set_pipeline(trace);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
    pass.set_bind_group(1, scene, &[]);
    pass.set_bind_group(2, global, &[]);
    pass.set_bind_group(3, &cull.bind_group, &[]);
    pass.set_bind_group(4, &lookup, &[]);
    pass.dispatch_workgroups(volume.size.x.div_ceil(4), volume.size.y.div_ceil(4), volume.size.z.div_ceil(4));
    span.end(&mut pass);
    volume.updated.store(frame, Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
fn patina_fog_inscatter(
    view: ViewQuery<(&ViewTarget, &ViewPrepassTextures, &ViewUniformOffset, &TranslucencyVolume, &Patina, Has<VolumetricFog>)>,
    fog_volumes: Query<(&FogVolume, &GlobalTransform)>,
    pipelines: Option<Res<TranslucencyPipelines>>,
    mut fog_pipelines: ResMut<FogPipelines>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    mut ctx: RenderContext,
) {
    let (target, prepass, view_offset, volume, patina, has_fog) = view.into_inner();
    if !has_fog || fog_volumes.is_empty() || !volume.is_updated() {
        return;
    }
    let Some(pipelines) = pipelines else { return };
    let format = target.main_texture_format();
    let id = *fog_pipelines.0.entry(format).or_insert_with(|| {
        pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("patina_fog_inscatter".into()),
            layout: vec![pipelines.fog_layout.clone()],
            vertex: pipelines.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: pipelines.fog_shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format,
                    // Additive: the indirect light scattered by the fog.
                    blend: Some(BlendState {
                        color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        })
    });
    let Some(render_pipeline) = pipeline_cache.get_render_pipeline(id) else { return };
    let (Some(view_binding), Some(depth)) = (view_uniforms.uniforms.binding(), prepass.depth_only_view()) else {
        return;
    };
    let mut fog = GpuFogParams::zeroed();
    for (index, (volume, transform)) in fog_volumes.iter().take(MAX_FOG_VOLUMES).enumerate() {
        let color = volume.fog_color.to_linear();
        fog.volumes[index] = GpuFogVolume {
            local_from_world: transform.to_matrix().inverse().to_cols_array(),
            coefficients: [
                volume.density_factor * volume.scattering,
                volume.density_factor * (volume.scattering + volume.absorption),
                0.0,
                0.0,
            ],
            color: [color.red, color.green, color.blue, 1.0],
        };
        fog.info[0] = index as u32 + 1;
    }
    let params = volume_params(settings.as_deref(), lights.as_deref(), patina, 0, None, volume.size.z);
    let device = ctx.render_device().clone();
    let buffer = |label: &'static str, bytes: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents: bytes, usage: BufferUsages::UNIFORM })
    };
    let params_buffer = buffer("patina_fog_volume_params", bytemuck::bytes_of(&params));
    let fog_buffer = buffer("patina_fog_volumes", bytemuck::bytes_of(&fog));
    let bind_group = device.create_bind_group(
        "patina_fog_inscatter",
        &pipeline_cache.get_bind_group_layout(&pipelines.fog_layout),
        &BindGroupEntries::sequential((
            view_binding,
            params_buffer.as_entire_binding(),
            depth,
            volume.ambient_view(),
            &pipelines.sampler,
            fog_buffer.as_entire_binding(),
        )),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("patina_fog_inscatter"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[view_offset.offset]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_follow_the_spec_distribution() {
        // log2(80 + 1) · 4 ≈ 25.4: 26 slices, like the 26 of the specification at 8000 units.
        assert_eq!(slice_count(), 26);
    }

    #[test]
    fn the_volume_runs_only_when_something_reads_it() {
        assert!(!wanted(false, 3, None));
        assert!(!wanted(true, 0, None));
        assert!(wanted(true, 1, None));
        assert!(wanted(false, 0, Some(Visualization::TranslucencyVolume)));
    }
}
