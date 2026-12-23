//! Surface cache in the render world: the atlases (albedo, normal, emissive,
//! depth) and the copy of the G-buffer of the capture cameras.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::ecs::schedule::ScheduleLabel;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{
    texture_2d, texture_depth_2d, texture_storage_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{CurrentView, RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::settings::PatinaSettings;
use super::surface_cache::{ATLAS_SIZE, CardCaptureCamera};

pub const ALBEDO_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
pub const NORMAL_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
pub const EMISSIVE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub const DEPTH_FORMAT: TextureFormat = TextureFormat::R32Float;
/// Direct light (pre-exposed irradiance).
pub const DIRECT_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Indirect light (pre-exposed irradiance, rgb9e5 in a u32: it is read and
/// written in the same pass for the temporal accumulation).
pub const INDIRECT_FORMAT: TextureFormat = TextureFormat::R32Uint;
/// Final light (pre-exposed radiance): what the rays read.
pub const FINAL_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// 8×8 texel tiles of the atlas.
pub const TILES_PER_SIDE: u32 = ATLAS_SIZE / 8;

/// Which light atlases are bound to the scene group: whoever writes an atlas
/// cannot also read it in the same pass.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LightingBinding {
    /// Visualizer and consumers: everything.
    All,
    /// Direct light pass and composition: no light atlas.
    None,
    /// Radiosity: reads only the final light (at the ray hits).
    FinalOnly,
}

#[derive(Resource)]
pub struct SurfaceCacheGpu {
    /// Albedo, normal, emissive, depth, direct, indirect, final:
    /// created at the first capture.
    atlases: Option<[(Texture, TextureView); 7]>,
    /// Radiosity frames accumulated per tile (R04-20).
    pub radiosity_frames: Option<Buffer>,
    dummy: TextureView,
    dummy_u32: TextureView,
    capture_layout: BindGroupLayoutDescriptor,
    capture_pipeline: CachedComputePipelineId,
}

impl SurfaceCacheGpu {
    /// The views to sample (or 1×1 placeholders before the atlases exist):
    /// albedo, normal, emissive, depth, direct, indirect, final.
    pub fn views(&self, lighting: LightingBinding) -> [&TextureView; 7] {
        let Some(a) = &self.atlases else {
            let d = &self.dummy;
            return [d, d, d, d, d, &self.dummy_u32, d];
        };
        let (direct, indirect, final_) = match lighting {
            LightingBinding::All => (&a[4].1, &a[5].1, &a[6].1),
            LightingBinding::None => (&self.dummy, &self.dummy_u32, &self.dummy),
            LightingBinding::FinalOnly => (&self.dummy, &self.dummy_u32, &a[6].1),
        };
        [&a[0].1, &a[1].1, &a[2].1, &a[3].1, direct, indirect, final_]
    }

    /// The light atlases for the passes that write them: direct, indirect, final.
    pub fn lighting_views(&self) -> Option<[&TextureView; 3]> {
        self.atlases.as_ref().map(|a| [&a[4].1, &a[5].1, &a[6].1])
    }

    pub fn has_atlases(&self) -> bool {
        self.atlases.is_some()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCaptureParams {
    rect: [u32; 4],
    axis_x: [f32; 4],
    axis_y: [f32; 4],
    axis_z: [f32; 4],
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/card_capture.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(RenderStartup, init_surface_cache_gpu)
        .add_systems(Core3d, capture_cards.after(Core3dSystems::Prepass).before(Core3dSystems::MainPass))
        // A capture camera costs the CPU as much as any view, and most of it for nothing.
        .init_schedule(CaptureWaits)
        .add_systems(Render, rest_until_ready.in_set(RenderSystems::PrepareViews))
        .configure_sets(
            Core3d,
            (Core3dSystems::MainPass, Core3dSystems::EarlyPostProcess, Core3dSystems::PostProcess)
                .distributive_run_if(view_is_seen),
        );
}

/// What a capture camera draws while its job is not ready: nothing. Its view is prepared
/// all the same, which is what the job waits for.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct CaptureWaits;

fn rest_until_ready(mut cameras: Query<(&CardCaptureCamera, &mut ExtractedCamera)>) {
    for (capture, mut camera) in &mut cameras {
        if !capture.job.is_some_and(|job| job.ready) {
            camera.schedule = CaptureWaits.intern();
        }
    }
}

/// A capture takes the G-buffer: nobody looks at the light on it, nor at what comes after.
fn view_is_seen(view: Option<Res<CurrentView>>, captures: Query<(), With<CardCaptureCamera>>) -> bool {
    !view.is_some_and(|view| captures.contains(view.0))
}

pub(super) fn init_surface_cache_gpu(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let capture_layout = BindGroupLayoutDescriptor::new(
        "patina_card_capture_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Uint),
                texture_depth_2d(),
                texture_storage_2d(ALBEDO_FORMAT, StorageTextureAccess::WriteOnly),
                texture_storage_2d(NORMAL_FORMAT, StorageTextureAccess::WriteOnly),
                texture_storage_2d(EMISSIVE_FORMAT, StorageTextureAccess::WriteOnly),
                texture_storage_2d(DEPTH_FORMAT, StorageTextureAccess::WriteOnly),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    let capture_pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("patina_card_capture".into()),
        layout: vec![capture_layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "shaders/card_capture.wesl"),
        ..default()
    });
    let dummy = device
        .create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("patina_surface_cache_dummy"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            TextureDataOrder::default(),
            &1.0f32.to_le_bytes(),
        )
        .create_view(&TextureViewDescriptor::default());
    let dummy_u32 = device
        .create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("patina_surface_cache_dummy_u32"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Uint,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            TextureDataOrder::default(),
            &0u32.to_le_bytes(),
        )
        .create_view(&TextureViewDescriptor::default());
    commands.insert_resource(SurfaceCacheGpu {
        atlases: None,
        radiosity_frames: None,
        dummy,
        dummy_u32,
        capture_layout,
        capture_pipeline,
    });
}

fn create_atlases(device: &RenderDevice) -> [(Texture, TextureView); 7] {
    [
        ("patina_surface_cache_albedo", ALBEDO_FORMAT),
        ("patina_surface_cache_normal", NORMAL_FORMAT),
        ("patina_surface_cache_emissive", EMISSIVE_FORMAT),
        ("patina_surface_cache_depth", DEPTH_FORMAT),
        ("patina_surface_cache_direct", DIRECT_FORMAT),
        ("patina_surface_cache_indirect", INDIRECT_FORMAT),
        ("patina_surface_cache_final", FINAL_FORMAT),
    ]
    .map(|(label, format)| {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d { width: ATLAS_SIZE, height: ATLAS_SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        (texture, view)
    })
}

/// Copy of the G-buffer of a capture camera into the rectangle of its card.
fn capture_cards(
    view: ViewQuery<(&CardCaptureCamera, &ViewPrepassTextures)>,
    gpu: Option<ResMut<SurfaceCacheGpu>>,
    settings: Option<Res<PatinaSettings>>,
    lights: Option<Res<super::lighting::PatinaLights>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (capture, prepass) = view.into_inner();
    let (Some(job), Some(mut gpu)) = (capture.job, gpu) else { return };
    if !job.ready {
        return;
    }
    let Some(pipeline) = pipeline_cache.get_compute_pipeline(gpu.capture_pipeline) else { return };
    let (Some(gbuffer), Some(depth)) = (prepass.deferred_view(), prepass.depth_only_view()) else { return };
    let device = ctx.render_device().clone();
    if gpu.atlases.is_none() {
        gpu.atlases = Some(create_atlases(&device));
        gpu.radiosity_frames = Some(device.create_buffer(&BufferDescriptor {
            label: Some("patina_radiosity_frames"),
            size: (TILES_PER_SIDE * TILES_PER_SIDE * 4) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    let pre_exposure = settings.map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let emissive_scale = lights.map(|lights| lights.emissive_to_cache(pre_exposure)).unwrap_or_else(|| super::lighting::PatinaLights::default().emissive_to_cache(pre_exposure));
    let axes = job.axes;
    let params = GpuCaptureParams {
        rect: [job.rect.x, job.rect.y, job.rect.w, job.rect.h],
        axis_x: [axes[0].x, axes[0].y, axes[0].z, 0.0],
        axis_y: [axes[1].x, axes[1].y, axes[1].z, 0.0],
        axis_z: [axes[2].x, axes[2].y, axes[2].z, emissive_scale],
    };
    let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("patina_card_capture_params"),
        contents: bytemuck::bytes_of(&params),
        usage: BufferUsages::UNIFORM,
    });
    let atlases = gpu.atlases.as_ref().expect("created above");
    let bind_group = device.create_bind_group(
        "patina_card_capture",
        &pipeline_cache.get_bind_group_layout(&gpu.capture_layout),
        &BindGroupEntries::sequential((
            gbuffer,
            depth,
            &atlases[0].1,
            &atlases[1].1,
            &atlases[2].1,
            &atlases[3].1,
            buffer.as_entire_binding(),
        )),
    );
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_card_capture"), timestamp_writes: None });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.dispatch_workgroups(job.rect.w.div_ceil(8), job.rect.h.div_ceil(8), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_capture_that_is_ready_is_drawn_and_nobody_lights_it() {
        let mut world = World::new();
        IntoSystem::into_system(rest_until_ready).initialize(&mut world);
        let capture = world.spawn(CardCaptureCamera { index: 0, job: None }).id();
        let camera = world.spawn_empty().id();
        let mut seen = |view: Option<Entity>| {
            match view {
                Some(view) => world.insert_resource(CurrentView(view)),
                None => drop(world.remove_resource::<CurrentView>()),
            }
            world.run_system_cached(view_is_seen).unwrap()
        };
        assert!(seen(None) && seen(Some(camera)));
        assert!(!seen(Some(capture)));
    }
}
