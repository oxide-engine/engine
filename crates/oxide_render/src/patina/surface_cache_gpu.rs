//! Surface cache in the render world: the atlases (albedo, normal, emissive,
//! depth) and the copy of the G-buffer of the capture cameras.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::deferred::{AlphaMask3dDeferred, Opaque3dDeferred};
use bevy::core_pipeline::prepass::{AlphaMask3dPrepass, Opaque3dPrepass, OpaqueNoLightmap3dBatchSetKey, ViewPrepassTextures};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::ecs::schedule::ScheduleLabel;
use bevy::ecs::system::SystemParam;
use bevy::pbr::PreprocessPipelines;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_phase::{BinnedPhaseItem, ViewBinnedRenderPhases};
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, texture_2d, texture_depth_2d, texture_storage_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{CurrentView, RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::view::{ExtractedView, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::settings::PatinaSettings;
use super::surface_cache::{ATLAS_SIZE, CaptureJob, CaptureReports, CardCaptureCamera};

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
    axis_x: [f32; 4],
    axis_y: [f32; 4],
    /// x: from the emissive of the G-buffer to the cache.
    emissive: [f32; 4],
}

/// A card taken from the picture.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct GpuCapturedCard {
    rect: [u32; 4],
    /// Corner and size in the picture.
    place: [f32; 4],
    /// Factor and addend of the depth, and how far out of its box a surface can be.
    depth: [f32; 4],
}

/// Metres out of the box of a card within which a surface is still that of the card.
const CARD_TOLERANCE: f32 = 0.05;

/// The cards of a job, and the 8×8 tiles to write: card in the high half, then row and column.
fn captured_cards(job: &CaptureJob, depth: f32) -> (Vec<GpuCapturedCard>, Vec<u32>) {
    let cards = job.cards.iter().map(|taken| {
        let place = taken.place;
        GpuCapturedCard {
            rect: [taken.rect.x, taken.rect.y, taken.rect.w, taken.rect.h],
            place: [place.corner[0], place.corner[1], place.size[0], place.size[1]],
            // The factor is how many times the card fits in the depth of the view.
            depth: [place.depth[0], place.depth[1], CARD_TOLERANCE * place.depth[0] / depth.max(1e-4), 0.0],
        }
    });
    let tiles = job.cards.iter().enumerate().flat_map(|(index, taken)| {
        let columns = taken.rect.w.div_ceil(8);
        (0..taken.rect.h.div_ceil(8)).flat_map(move |y| (0..columns).map(move |x| (index as u32) << 16 | y << 8 | x))
    });
    (cards.collect(), tiles.collect())
}

pub(super) fn build(app: &mut App) {
    embedded_asset!(app, "shaders/card_capture.wesl");
    let reports = CaptureReports::default();
    app.insert_resource(reports.clone());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .insert_resource(reports)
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
        if !capture.job.as_ref().is_some_and(|job| job.ready) {
            camera.schedule = CaptureWaits.intern();
        }
    }
}

/// What the cameras have to draw, and whether its shaders are there.
#[derive(SystemParam)]
struct Drawn<'w> {
    opaque: Option<Res<'w, ViewBinnedRenderPhases<Opaque3dPrepass>>>,
    masked: Option<Res<'w, ViewBinnedRenderPhases<AlphaMask3dPrepass>>>,
    opaque_deferred: Option<Res<'w, ViewBinnedRenderPhases<Opaque3dDeferred>>>,
    masked_deferred: Option<Res<'w, ViewBinnedRenderPhases<AlphaMask3dDeferred>>>,
    culling: Option<Res<'w, PreprocessPipelines>>,
    pipelines: Res<'w, PipelineCache>,
}

impl Drawn<'_> {
    /// Whether the picture of `view` is whole. Bevy leaves out what cannot be drawn: an
    /// object without its material (the textures still load) is in no phase, and one
    /// whose shader still compiles is skipped.
    fn whole(&self, view: &RetainedViewEntity) -> bool {
        let mut shaders = Vec::new();
        pipelines_of(self.opaque.as_deref(), view, &mut shaders);
        pipelines_of(self.masked.as_deref(), view, &mut shaders);
        pipelines_of(self.opaque_deferred.as_deref(), view, &mut shaders);
        pipelines_of(self.masked_deferred.as_deref(), view, &mut shaders);
        // Without its culling a view draws nothing at all.
        let culling = self.culling.as_deref().is_none_or(|culling| {
            [
                culling.direct_preprocess.pipeline_id,
                culling.gpu_frustum_culling_preprocess.pipeline_id,
                culling.gpu_frustum_culling_build_indexed_indirect_params.pipeline_id,
                culling.gpu_frustum_culling_build_non_indexed_indirect_params.pipeline_id,
            ]
            .into_iter()
            .flatten()
            .all(|id| self.pipelines.get_compute_pipeline(id).is_some())
        });
        culling && !shaders.is_empty() && shaders.into_iter().all(|id| self.pipelines.get_render_pipeline(id).is_some())
    }
}

/// The shaders of all that a phase draws in `view`.
fn pipelines_of<I: BinnedPhaseItem<BatchSetKey = OpaqueNoLightmap3dBatchSetKey>>(
    phases: Option<&ViewBinnedRenderPhases<I>>,
    view: &RetainedViewEntity,
    out: &mut Vec<CachedRenderPipelineId>,
) {
    let Some(phase) = phases.and_then(|phases| phases.get(view)) else { return };
    out.extend(phase.multidrawable_meshes.keys().map(|key| key.pipeline));
    out.extend(phase.batchable_meshes.keys().chain(phase.unbatchable_meshes.keys()).map(|(key, _)| key.pipeline));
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
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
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

/// Copy of the G-buffer of a capture camera into the rectangles of its cards. When
/// something in it could not be drawn yet the atlas keeps what it has.
fn capture_cards(
    view: ViewQuery<(&CardCaptureCamera, &ExtractedView, &ViewPrepassTextures)>,
    drawn: Drawn,
    reports: Res<CaptureReports>,
    gpu: Option<ResMut<SurfaceCacheGpu>>,
    settings: Option<Res<PatinaSettings>>,
    lights: Option<Res<super::lighting::PatinaLights>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (capture, view, prepass) = view.into_inner();
    let (Some(job), Some(mut gpu)) = (capture.job.as_ref(), gpu) else { return };
    if !job.ready {
        return;
    }
    let copy = pipeline_cache.get_compute_pipeline(gpu.capture_pipeline).filter(|_| drawn.whole(&view.retained_view_entity));
    reports.write(capture.index, copy.is_some());
    let Some(pipeline) = copy else { return };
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
        axis_x: [axes[0].x, axes[0].y, axes[0].z, 0.0],
        axis_y: [axes[1].x, axes[1].y, axes[1].z, 0.0],
        emissive: [emissive_scale, 0.0, 0.0, 0.0],
    };
    let (cards, tiles) = captured_cards(job, job.depth);
    let storage = |label, contents: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents, usage: BufferUsages::STORAGE })
    };
    let cards = storage("patina_captured_cards", bytemuck::cast_slice(&cards));
    let tile_count = tiles.len() as u32;
    let tiles = storage("patina_captured_tiles", bytemuck::cast_slice(&tiles));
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
            cards.as_entire_binding(),
            tiles.as_entire_binding(),
        )),
    );
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("patina_card_capture"), timestamp_writes: None });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    pass.dispatch_workgroups(tile_count, 1, 1);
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

    const CAPTURE: &str = include_str!("shaders/card_capture.wesl");

    /// `ROUGH_METAL` of the shader.
    fn rough_metal() -> f32 {
        let value = CAPTURE.split_once("const ROUGH_METAL: f32 = ").unwrap().1;
        value.split_once(';').unwrap().0.parse().unwrap()
    }

    /// `cached_albedo` of the shader, for one channel.
    fn cached_albedo(base_color: f32, metallic: f32) -> f32 {
        assert!(CAPTURE.contains("return base_color * (1.0 - metallic) + base_color * (metallic * ROUGH_METAL);"));
        base_color * (1.0 - metallic) + base_color * (metallic * rough_metal())
    }

    #[test]
    fn the_capture_is_a_shader() {
        wgsl_parse::parse_str(CAPTURE).unwrap_or_else(|error| panic!("{error}"));
        // It imports nothing: naga reads it as it is.
        let module = naga::front::wgsl::parse_str(CAPTURE).unwrap_or_else(|error| panic!("{}", error.emit_to_string(CAPTURE)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all()).validate(&module).unwrap();
    }

    /// The GGX lobe of roughness 1, added up over the directions of the light and of the view.
    #[test]
    fn a_rough_metal_sends_back_what_its_lobe_says() {
        const STEPS: usize = 64;
        let middle = |i: usize| (i as f64 + 0.5) / STEPS as f64;
        let alpha2 = 1.0f64;
        let (mut sum, mut weights) = (0.0, 0.0);
        for (i, j, k) in (0..STEPS).flat_map(|i| (0..STEPS).flat_map(move |j| (0..STEPS).map(move |k| (i, j, k)))) {
            let (n_dot_v, n_dot_l, phi) = (middle(i), middle(j), middle(k) * std::f64::consts::TAU);
            let (sin_v, sin_l) = ((1.0 - n_dot_v * n_dot_v).sqrt(), (1.0 - n_dot_l * n_dot_l).sqrt());
            let half = bevy::math::DVec3::new(sin_v + sin_l * phi.cos(), sin_l * phi.sin(), n_dot_v + n_dot_l).normalize();
            let d = half.z * half.z * (alpha2 - 1.0) + 1.0;
            let distribution = alpha2 / (std::f64::consts::PI * d * d);
            let smith = |a: f64, b: f64| a * (b * b * (1.0 - alpha2) + alpha2).sqrt();
            let visibility = 0.5 / (smith(n_dot_l, n_dot_v) + smith(n_dot_v, n_dot_l));
            sum += distribution * visibility * n_dot_l * std::f64::consts::TAU * n_dot_v;
            weights += n_dot_v;
        }
        let average = sum / weights;
        assert!((average - f64::from(rough_metal())).abs() < 1e-3, "{average}");
        assert!((4.0 / 3.0 * (1.0 - std::f32::consts::LN_2) - rough_metal()).abs() < 1e-6);
    }

    #[test]
    fn a_metal_has_a_colour_in_the_cache_and_the_rest_keeps_its_own() {
        // Gold, as `card_capture.wesl` reads it from the G-buffer.
        let gold = [1.0, 0.77, 0.34].map(|base| cached_albedo(base, 1.0));
        assert!(gold.iter().all(|albedo| *albedo > 0.1), "{gold:?}");
        assert!(gold[0] > gold[1] && gold[1] > gold[2], "{gold:?}");
        for base in (0..=255).map(|base| (base as f32 / 255.0).powf(2.2)) {
            // What is no metal is as before, to the bit.
            assert_eq!(cached_albedo(base, 0.0).to_bits(), (base * (1.0 - 0.0)).to_bits());
            // Metal only takes away: nothing sends back more than a nonmetal of its colour.
            for metallic in (1..=255).map(|metallic| metallic as f32 / 255.0) {
                assert!(cached_albedo(base, metallic) <= base);
            }
            assert!(cached_albedo(base, 1.0) < 0.5);
        }
    }
}
