//! Shallow-water Flow solver on the GPU (`flow.wesl`, `docs/water.md`).
//!
//! Large Live Flow domains attach [`GpuFlow`] so the shallow-water equations
//! step directly on the GPU compute queue every frame, writing into the same
//! `Rgba32Float` state texture and `R16Float` foam texture the water material
//! reads — with zero CPU simulation cost and zero texture uploads per frame.

use bevy::asset::{RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{texture_2d, texture_storage_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

/// Maximum number of modifiers evaluated in one GPU compute pass.
pub const MAX_GPU_MODIFIERS: usize = 16;

/// A Flow modifier packed for `flow.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Pod, Zeroable)]
pub struct GpuFlowModifier {
    /// center x, center y, radius, kind (0 Source, 1 Drain, 2 Level, 3 Force, 4 Obstacle).
    pub a: [f32; 4],
    /// vx/ax, vy/ay/level, rate/head/seconds, extra.
    pub b: [f32; 4],
}

/// GPU shallow-water simulation parameters attached to a large Live Flow domain.
#[derive(Component, Clone, Debug)]
pub struct GpuFlow {
    /// Bed height texture (`R32Float`, static).
    pub bed: Handle<Image>,
    /// Output surface state (`Rgba32Float`: surface, depth, vx, vy) shared with
    /// the domain's `WaterMaterial`.
    pub state: Handle<Image>,
    /// Output foam (`R16Float`) shared with the domain's `WaterMaterial`.
    pub foam: Handle<Image>,
    pub width: u32,
    pub height: u32,
    pub origin: Vec2,
    pub cell: f32,
    /// Packed borders: back | (front << 2) | (left << 4) | (right << 6).
    /// 0 = Closed, 1 = Open, 2 = Joined.
    pub borders: u32,
    pub roughness: f32,
    pub max_speed: f32,
    pub foam_rate: f32,
    pub foam_decay: f32,
    /// Frame delta seconds (0 while paused).
    pub dt: f32,
    pub substeps: u32,
    /// Increment whenever CPU re-uploads initial/reset state so GPU copies it in.
    pub reset_version: u64,
    pub modifiers: Vec<GpuFlowModifier>,
}

impl GpuFlow {
    /// Creates an `R32Float` bed texture for GPU simulation.
    pub fn bed_image(width: u32, height: u32, bed: &[f32]) -> Image {
        let mut bytes = Vec::with_capacity((width * height) as usize * 4);
        for &v in bed.iter().take((width * height) as usize) {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.resize((width * height) as usize * 4, 0);
        let mut img = Image::new(
            Extent3d { width, height, depth_or_array_layers: 1 },
            TextureDimension::D2,
            bytes,
            TextureFormat::R32Float,
            RenderAssetUsages::RENDER_WORLD,
        );
        img.sampler = bevy::image::ImageSampler::nearest();
        img
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, PartialEq)]
struct GpuFlowParams {
    dims: [u32; 4],
    grid: [f32; 4],
    settings: [f32; 4],
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "flow.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<ExtractedFlows>()
        .init_resource::<FlowWork>()
        .add_systems(RenderStartup, init_flow_gpu)
        .add_systems(ExtractSchedule, extract_flows)
        .add_systems(Render, run_flow_gpu.in_set(RenderSystems::PrepareBindGroups));
}

#[derive(Resource, Default)]
struct ExtractedFlows(Vec<(Entity, GpuFlow)>);

fn extract_flows(mut extracted: ResMut<ExtractedFlows>, flows: Extract<Query<(Entity, &GpuFlow, &InheritedVisibility)>>) {
    extracted.0.clear();
    extracted.0.extend(flows.iter().filter(|(_, _, vis)| vis.get()).map(|(e, f, _)| (e, f.clone())));
}

#[derive(Resource)]
struct FlowPipelines {
    layout: BindGroupLayoutDescriptor,
    velocity: CachedComputePipelineId,
    depth: CachedComputePipelineId,
}

fn init_flow_gpu(mut commands: Commands, pipeline_cache: Res<PipelineCache>, asset_server: Res<AssetServer>) {
    let shader: Handle<Shader> = load_embedded_asset!(asset_server.as_ref(), "flow.wesl");
    let layout = BindGroupLayoutDescriptor::new(
        "water_flow_gpu",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                uniform_buffer_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_storage_2d(TextureFormat::Rgba32Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let queue = |label: &'static str, entry: &'static str, def: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            shader: shader.clone(),
            shader_defs: vec![def.into()],
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    commands.insert_resource(FlowPipelines {
        velocity: queue("water_flow_velocity", "step_velocity", "VELOCITY"),
        depth: queue("water_flow_depth", "step_depth", "DEPTH"),
        layout,
    });
}

struct Scratch {
    width: u32,
    height: u32,
    state_view: TextureView,
    foam_view: TextureView,
    state_storage: TextureView,
    foam_storage: TextureView,
    version: u64,
}

#[derive(Resource, Default)]
struct FlowWork(HashMap<Entity, Scratch>);

fn make_scratch(device: &RenderDevice, width: u32, height: u32, version: u64) -> Scratch {
    let tex = |label: &'static str, format: TextureFormat| {
        device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
    };
    let s = tex("water_flow_scratch_state", TextureFormat::Rgba32Float);
    let f = tex("water_flow_scratch_foam", TextureFormat::R16Float);
    Scratch {
        width,
        height,
        state_view: s.create_view(&TextureViewDescriptor::default()),
        foam_view: f.create_view(&TextureViewDescriptor::default()),
        state_storage: s.create_view(&TextureViewDescriptor::default()),
        foam_storage: f.create_view(&TextureViewDescriptor::default()),
        version,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_flow_gpu(
    extracted: Res<ExtractedFlows>,
    pipelines: Option<Res<FlowPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut work: ResMut<FlowWork>,
) {
    let Some(pipelines) = pipelines else { return };
    work.0.retain(|e, _| extracted.0.iter().any(|(x, _)| x == e));
    if extracted.0.is_empty() {
        return;
    }
    let (Some(vel_pipe), Some(depth_pipe)) = (
        pipeline_cache.get_compute_pipeline(pipelines.velocity),
        pipeline_cache.get_compute_pipeline(pipelines.depth),
    ) else {
        return;
    };
    let layout = pipeline_cache.get_bind_group_layout(&pipelines.layout);
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("water_flow_gpu") });
    let mut any = false;

    for (entity, flow) in &extracted.0 {
        if flow.dt <= 0.0 || flow.width < 2 || flow.height < 2 {
            continue;
        }
        let (Some(bed), Some(state), Some(foam)) = (images.get(&flow.bed), images.get(&flow.state), images.get(&flow.foam)) else {
            continue;
        };
        let scratch = work.0.entry(*entity).or_insert_with(|| make_scratch(&device, flow.width, flow.height, flow.reset_version));
        if scratch.width != flow.width || scratch.height != flow.height {
            *scratch = make_scratch(&device, flow.width, flow.height, flow.reset_version);
        }
        scratch.version = flow.reset_version;

        let substeps = flow.substeps.clamp(1, 8);
        let sub_dt = (flow.dt / substeps as f32).min(0.25 * flow.cell / flow.max_speed.max(1.0));
        let mod_count = flow.modifiers.len().min(MAX_GPU_MODIFIERS);
        let mut mods = [GpuFlowModifier::default(); MAX_GPU_MODIFIERS];
        mods[..mod_count].copy_from_slice(&flow.modifiers[..mod_count]);

        let params = GpuFlowParams {
            dims: [flow.width, flow.height, mod_count as u32, flow.borders],
            grid: [flow.origin.x, flow.origin.y, flow.cell.max(0.05), sub_dt],
            settings: [flow.roughness.max(0.0), flow.max_speed.max(0.5), flow.foam_rate.max(0.0), flow.foam_decay.max(0.2)],
        };
        let params_buf = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("water_flow_params"),
            contents: bytemuck::bytes_of(&params),
            usage: BufferUsages::UNIFORM,
        });
        let mods_buf = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("water_flow_mods"),
            contents: bytemuck::cast_slice(&mods),
            usage: BufferUsages::UNIFORM,
        });

        let bg_vel = device.create_bind_group(
            "water_flow_vel_bg",
            &layout,
            &BindGroupEntries::sequential((
                params_buf.as_entire_binding(),
                mods_buf.as_entire_binding(),
                &bed.texture_view,
                &state.texture_view,
                &foam.texture_view,
                &scratch.state_storage,
                &scratch.foam_storage,
            )),
        );
        let bg_depth = device.create_bind_group(
            "water_flow_depth_bg",
            &layout,
            &BindGroupEntries::sequential((
                params_buf.as_entire_binding(),
                mods_buf.as_entire_binding(),
                &bed.texture_view,
                &scratch.state_view,
                &scratch.foam_view,
                &state.texture_view,
                &foam.texture_view,
            )),
        );

        let gx = flow.width.div_ceil(8);
        let gy = flow.height.div_ceil(8);
        for _ in 0..substeps {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("water_flow_step"), timestamp_writes: None });
            pass.set_pipeline(vel_pipe);
            pass.set_bind_group(0, &bg_vel, &[]);
            pass.dispatch_workgroups(gx, gy, 1);
            pass.set_pipeline(depth_pipe);
            pass.set_bind_group(0, &bg_depth, &[]);
            pass.dispatch_workgroups(gx, gy, 1);
        }
        any = true;
    }

    if any {
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_flow_structs_match_shader_layout() {
        assert_eq!(size_of::<GpuFlowParams>(), 48);
        assert_eq!(size_of::<GpuFlowModifier>(), 32);
    }

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_flows).initialize(&mut world);
        IntoSystem::into_system(run_flow_gpu).initialize(&mut World::new());
    }
}
