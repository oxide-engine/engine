//! Whether the camera is under a roof: how much of what is above it is open sky.
//!
//! The precipitation map (`depth_map`) knows what stands between the sky and the
//! ground, for Bevy and Facet meshes alike and without colliders. After each refresh a
//! small compute pass looks at a few metres around the camera and the fraction in the
//! open comes back to the CPU ([`WeatherCover`]): the rain sounds from inside a house,
//! the drops on the lens stop. Without precipitation there is no map and everything is
//! open.

use bevy::asset::{RenderAssetUsages, uuid_handle};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{storage_buffer_sized, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, ViewQuery};
use bevy::render::storage::{GpuShaderBuffer, ShaderBuffer};
use bevy::render::{RenderApp, RenderStartup};

use super::WeatherSystems;
use super::depth_map::{PrecipitationCapture, PrecipitationMapGpu, PrecipitationMapState, copy_depth};

const SHADER: Handle<Shader> = uuid_handle!("b8a6a0f2-0c55-4c0f-a2a5-91d7f2f6c3e8");
/// How far around the camera to look for a roof, metres.
const RADIUS: f32 = 2.5;
/// Seconds to go from the open to under a roof (a doorway is not a switch).
const SETTLE: f32 = 0.6;

/// How open the sky above the main camera is.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct WeatherCover {
    /// 1 outdoors, 0 under a roof; it moves softly from one to the other.
    pub open: f32,
    /// The last measure.
    measured: f32,
}

impl Default for WeatherCover {
    fn default() -> Self {
        Self { open: 1.0, measured: 1.0 }
    }
}

/// Where the measure is written.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
struct CoverBuffer(Handle<ShaderBuffer>);

#[derive(Resource)]
struct CoverPipeline {
    layout: BindGroupLayoutDescriptor,
    pipeline: CachedComputePipelineId,
}

fn source() -> String {
    format!("{}\n{}", crate::weather_shader::TYPES, include_str!("cover.wgsl"))
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<WeatherCover>().add_systems(PostUpdate, settle.after(WeatherSystems::Resolve));
    // Without a renderer (a headless game) everything is open.
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let _ = shaders.insert(&SHADER, Shader::from_wgsl(source(), "oxide_render/weather/cover.wgsl"));
    }
    app.add_plugins(ExtractResourcePlugin::<CoverBuffer>::default()).add_systems(PostUpdate, spawn_readback.after(WeatherSystems::Resolve));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Core3d, measure_cover.after(copy_depth).before(Core3dSystems::MainPass));
}

/// The entity that brings the measure back, from the first rain on.
#[derive(Component)]
struct CoverReadback;

fn spawn_readback(
    mut commands: Commands,
    map: Res<PrecipitationMapState>,
    present: Query<(), With<CoverReadback>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    if !map.enabled || !present.is_empty() {
        return;
    }
    let mut buffer = ShaderBuffer::new(vec![1.0f32], RenderAssetUsages::RENDER_WORLD);
    buffer.buffer_usage |= BufferUsages::STORAGE | BufferUsages::COPY_SRC;
    let buffer = buffers.add(buffer);
    commands.spawn((Name::new("Weather Cover"), crate::settings::RenderInternal, CoverReadback, Readback::buffer(buffer.clone()))).observe(
        |read: On<ReadbackComplete>, mut cover: ResMut<WeatherCover>| {
            let Some(bytes) = read.data.first_chunk::<4>() else { return };
            let measured = f32::from_le_bytes(*bytes);
            if measured.is_finite() && cover.measured != measured {
                cover.measured = measured.clamp(0.0, 1.0);
            }
        },
    );
    commands.insert_resource(CoverBuffer(buffer));
}

/// Moves [`WeatherCover::open`] towards the last measure.
fn settle(map: Res<PrecipitationMapState>, time: Res<Time<Real>>, mut cover: ResMut<WeatherCover>) {
    let target = if map.enabled { cover.measured } else { 1.0 };
    if cover.open != target {
        let step = time.delta_secs() / SETTLE;
        let open = cover.open + (target - cover.open).clamp(-step, step);
        cover.open = open;
    }
}

fn init_pipeline(mut commands: Commands, pipeline_cache: Res<PipelineCache>) {
    let layout = BindGroupLayoutDescriptor::new(
        "weather_cover",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                uniform_buffer_sized(false, None),
                uniform_buffer_sized(false, None),
                storage_buffer_sized(false, None),
            ),
        ),
    );
    let pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("weather_cover".into()),
        layout: vec![layout.clone()],
        shader: SHADER,
        entry_point: Some("measure_cover".into()),
        ..default()
    });
    commands.insert_resource(CoverPipeline { layout, pipeline });
}

fn measure_cover(
    _view: ViewQuery<&PrecipitationCapture>,
    state: Option<Res<PrecipitationMapState>>,
    map: Option<Res<PrecipitationMapGpu>>,
    pipeline: Option<Res<CoverPipeline>>,
    target: Option<Res<CoverBuffer>>,
    buffers: Res<RenderAssets<GpuShaderBuffer>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (Some(state), Some(map), Some(pipeline), Some(target)) = (state, map, pipeline, target) else { return };
    let (Some(compute), Some(buffer)) = (pipeline_cache.get_compute_pipeline(pipeline.pipeline), buffers.get(&target.0)) else { return };
    let device = ctx.render_device().clone();
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("weather_cover_params"),
        contents: bytemuck::bytes_of(&state.viewer.extend(RADIUS).to_array()),
        usage: BufferUsages::UNIFORM,
    });
    let group = device.create_bind_group(
        "weather_cover",
        &pipeline_cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((&map.view, map.uniform.as_entire_binding(), params.as_entire_binding(), buffer.buffer.as_entire_binding())),
    );
    let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("weather_cover"), timestamp_writes: None });
    pass.set_pipeline(compute);
    pass.set_bind_group(0, &group, &[]);
    pass.dispatch_workgroups(1, 1, 1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(settle).initialize(&mut World::new());
        IntoSystem::into_system(spawn_readback).initialize(&mut World::new());
        IntoSystem::into_system(init_pipeline).initialize(&mut World::new());
        IntoSystem::into_system(measure_cover).initialize(&mut World::new());
    }

    #[test]
    fn the_shader_passes_naga() {
        let source = source();
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    #[test]
    fn the_cover_settles_and_opens_again_when_the_rain_stops() {
        let mut world = World::new();
        let mut time = Time::<Real>::default();
        let start = time.startup();
        time.update_with_instant(start + std::time::Duration::from_millis(10));
        time.update_with_instant(start + std::time::Duration::from_millis(310));
        world.insert_resource(time);
        world.insert_resource(PrecipitationMapState { enabled: true, ..default() });
        world.insert_resource(WeatherCover { open: 1.0, measured: 0.0 });
        world.run_system_once(settle).unwrap();
        assert!((world.resource::<WeatherCover>().open - 0.5).abs() < 1e-3);
        world.run_system_once(settle).unwrap();
        world.run_system_once(settle).unwrap();
        assert_eq!(world.resource::<WeatherCover>().open, 0.0);
        world.resource_mut::<PrecipitationMapState>().enabled = false;
        world.run_system_once(settle).unwrap();
        assert!(world.resource::<WeatherCover>().open > 0.4);
    }
}
