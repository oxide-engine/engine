//! Radiance cache (ch. 06 §2), opaque instance of the screen probes.
//!
//! Directional probes in 4 clipmaps around the camera. The screen probes mark
//! the eight probes they will read; the GPU allocates, chooses by priority which ones to
//! trace within a budget, traces the global SDF, filters with the neighbours and
//! accumulates over time. The final gather traces only up to two cells and reads the
//! rest from the cache (§2.4). Shaders: `radiance_cache*.wesl`.
//!
//! All the work is on the GPU; the CPU only computes the clipmaps and decides when
//! the cache is not persistent (first frame, global light change, R06-16).

use std::hash::{Hash, Hasher};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_storage_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::core::units;
use super::hardware_rt::HardwareRtStatus;
use super::lighting::PatinaLights;
use crate::visualize::ActiveVisualization;
use bevy::solari::scene::RaytracingSceneBindings;
use super::sdf_gpu::SdfGpu;
use super::settings::{Patina, PatinaSettings};

/// Probe clipmaps.
pub const CLIPMAPS: usize = 4;
/// Cells per side of each clipmap (opaque: 48).
pub const GRID: u32 = 48;
/// Rays per side of a probe. The specification uses 32; 16 fits in the 4 ms budget
/// with 8192 probes (see `docs/patina.md`).
pub const RES: u32 = 16;
/// Final probe with one border texel per side (a single mip).
pub const FINAL_RES: u32 = RES + 2;
const ATLAS_PROBES_X: u32 = 128;
pub const MAX_PROBES: u32 = 8192;
const TEMP_PROBES_X: u32 = 32;
const MAX_TRACES: u32 = 1024;
/// Probes traced per frame, at update speed 1.
const TRACE_BUDGET: f32 = 256.0;
/// Weight of the new frame in the accumulation (`MaxFramesAccumulated` = 4).
const TEMPORAL_WEIGHT: f32 = 0.25;
/// Angle threshold of the spatial filter, in radians (§2.3.10: 0.2).
const MAX_HIT_ANGLE: f32 = 0.2;

const FLAG_RESET: u32 = 1;
const FLAG_ENABLED: u32 = 2;
/// Probes are traced with ray queries (F7).
const FLAG_HARDWARE: u32 = 4;
/// Irradiance field instance (Low quality): TMin 0 and irradiance SH.
const FLAG_IRRADIANCE: u32 = 8;
/// vec4 per probe in the SH buffer (r, g, b, validity).
const SH_STRIDE: u64 = 4;

const TEXELS: u32 = GRID * GRID * GRID * CLIPMAPS as u32;

/// Side of the cell of clipmap `level`, in metres: `2 · extent / N · 2^L`.
pub fn cell_size(level: usize) -> f32 {
    2.0 * units::GLOBAL_SDF_CLIPMAP_EXTENT / GRID as f32 * (1u32 << level) as f32
}

/// Corner of the clipmap snapped to the grid of its cell (§2.2): the probes
/// sit on multiples of the cell and those of different levels coincide.
pub fn clipmap_corner(origin: Vec3, level: usize) -> Vec3 {
    let cell = cell_size(level);
    let snapped = (origin / cell).floor() * cell;
    snapped - Vec3::splat(0.5 * cell + 0.5 * GRID as f32 * cell)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuCacheParams {
    clipmaps: [[f32; 4]; CLIPMAPS],
    previous: [[f32; 4]; CLIPMAPS],
    info: [u32; 4],
    values: [f32; 4],
    sky: [f32; 4],
}

/// Cache resources of a view.
#[derive(Component)]
pub struct RadianceCache {
    params: Buffer,
    indirection: Buffer,
    state: Buffer,
    free_list: Buffer,
    records: Buffer,
    trace_list: Buffer,
    /// Irradiance SH and validity per probe (irradiance field gather).
    probe_sh: Buffer,
    trace_atlas: TextureView,
    depth_atlas: TextureView,
    final_atlas: TextureView,
    temp_atlas: TextureView,
    previous: Option<[Vec4; CLIPMAPS]>,
    frame: u32,
    lighting_key: u64,
    enabled: bool,
    reset: bool,
    /// Irradiance field instance (Low quality).
    field: bool,
    /// The update of the frame did not start (pipelines not ready, gather skipped):
    /// the next frame the cache restarts from zero, because the clipmaps of the
    /// previous frame are not the ones the GPU worked with.
    skipped: std::sync::atomic::AtomicBool,
}

#[derive(Resource)]
pub struct RadianceCachePipelines {
    /// The lookup for the consumers (group 4).
    pub lookup_layout: BindGroupLayoutDescriptor,
    update_layout: BindGroupLayoutDescriptor,
    trace_layout: BindGroupLayoutDescriptor,
    filter_layout: BindGroupLayoutDescriptor,
    border_layout: BindGroupLayoutDescriptor,
    irradiance_layout: BindGroupLayoutDescriptor,
    irradiance: CachedComputePipelineId,
    clear: CachedComputePipelineId,
    reset: CachedComputePipelineId,
    mark: CachedComputePipelineId,
    carry: CachedComputePipelineId,
    allocate: CachedComputePipelineId,
    select: CachedComputePipelineId,
    emit: CachedComputePipelineId,
    finalize: CachedComputePipelineId,
    trace: CachedComputePipelineId,
    /// Variant with ray queries (F7).
    trace_hw: Option<CachedComputePipelineId>,
    filter: CachedComputePipelineId,
    border: CachedComputePipelineId,
    sampler: Sampler,
    /// Empty lookup (cache off) for the views without a cache.
    dummy: Option<BindGroup>,
    dummy_resources: (Buffer, Buffer, Buffer, TextureView, Buffer),
}

impl RadianceCachePipelines {
    pub fn dummy_lookup(&mut self, device: &RenderDevice, pipeline_cache: &PipelineCache) -> &BindGroup {
        if self.dummy.is_none() {
            let (params, indirection, records, atlas, sh) = &self.dummy_resources;
            self.dummy = Some(device.create_bind_group(
                "patina_radiance_cache_lookup_dummy",
                &pipeline_cache.get_bind_group_layout(&self.lookup_layout),
                &BindGroupEntries::sequential((
                    params.as_entire_binding(),
                    indirection.as_entire_binding(),
                    records.as_entire_binding(),
                    atlas,
                    &self.sampler,
                    sh.as_entire_binding(),
                )),
            ));
        }
        self.dummy.as_ref().expect("just created")
    }

    pub fn lookup_bind_group(&self, device: &RenderDevice, pipeline_cache: &PipelineCache, cache: &RadianceCache) -> BindGroup {
        device.create_bind_group(
            "patina_radiance_cache_lookup",
            &pipeline_cache.get_bind_group_layout(&self.lookup_layout),
            &BindGroupEntries::sequential((
                cache.params.as_entire_binding(),
                cache.indirection.as_entire_binding(),
                cache.records.as_entire_binding(),
                &cache.final_atlas,
                &self.sampler,
                cache.probe_sh.as_entire_binding(),
            )),
        )
    }
}

pub(super) fn build(app: &mut App) {
    bevy::shader::load_shader_library!(app, "shaders/radiance_cache_common.wesl");
    bevy::shader::load_shader_library!(app, "shaders/radiance_cache_lookup.wesl");
    embedded_asset!(app, "shaders/radiance_cache.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(Render, prepare_radiance_cache.in_set(RenderSystems::PrepareResources));
    add_start_up(render_app);
}

/// The pipelines, those with hardware rays included.
pub(super) fn add_start_up(render_app: &mut SubApp) {
    let init = init_radiance_cache.after(super::sdf_gpu::init_sdf_gpu);
    render_app.add_systems(RenderStartup, super::hardware_rt::after_the_scene(init));
}

pub(crate) fn init_radiance_cache(
    mut commands: Commands,
    device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
    sdf: Res<SdfGpu>,
    raytracing: Option<Res<RaytracingSceneBindings>>,
) {
    let storage = || storage_buffer_sized(false, None);
    let read = || storage_buffer_read_only_sized(false, None);
    let unfilterable = || texture_2d(TextureSampleType::Float { filterable: false });
    let lookup_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_lookup",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE | ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, None),
                read(),
                read(),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                read(),
            ),
        ),
    );
    let update_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_update",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (uniform_buffer_sized(false, None), storage(), storage(), storage(), storage(), storage(), read()),
        ),
    );
    let trace_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_trace",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                read(),
                read(),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
                texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let filter_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_filter",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                read(),
                read(),
                read(),
                unfilterable(),
                unfilterable(),
                unfilterable(),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let border_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_border",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                uniform_buffer_sized(false, None),
                read(),
                unfilterable(),
                texture_storage_2d(TextureFormat::Rgba16Float, StorageTextureAccess::WriteOnly),
            ),
        ),
    );
    let irradiance_layout = BindGroupLayoutDescriptor::new(
        "patina_radiance_cache_irradiance",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (uniform_buffer_sized(false, None), read(), unfilterable(), unfilterable(), read(), storage()),
        ),
    );
    let shader = load_embedded_asset!(asset_server.as_ref(), "shaders/radiance_cache.wesl");
    let pipeline_with = |layout: Vec<BindGroupLayoutDescriptor>, entry: &'static str, defs: Vec<&'static str>| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("patina_radiance_cache_{entry}").into()),
            layout,
            shader: shader.clone(),
            shader_defs: defs.into_iter().map(Into::into).collect(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let pipeline = |layout: Vec<BindGroupLayoutDescriptor>, entry: &'static str, def: &'static str| {
        pipeline_with(layout, entry, vec![def])
    };
    let update = |entry| pipeline(vec![update_layout.clone()], entry, "PASS_UPDATE");
    let trace = pipeline(
        vec![trace_layout.clone(), sdf.scene_layout.clone(), sdf.global_layout.clone()],
        "trace",
        "PASS_TRACE",
    );
    let trace_hw = raytracing.as_ref().map(|raytracing| {
        pipeline_with(
            vec![
                trace_layout.clone(),
                sdf.scene_layout.clone(),
                sdf.global_layout.clone(),
                sdf.cull_layout.clone(),
                lookup_layout.clone(),
                raytracing.bind_group_layout.clone(),
            ],
            "trace",
            vec!["PASS_TRACE", "HARDWARE_RT"],
        )
    });
    let filter = pipeline(vec![filter_layout.clone()], "filter_probe", "PASS_FILTER");
    let border = pipeline(vec![border_layout.clone()], "border", "PASS_BORDER");
    let irradiance = pipeline(vec![irradiance_layout.clone()], "irradiance", "PASS_IRRADIANCE");

    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("patina_radiance_cache_sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    let dummy_buffer = |label: &'static str, usage: BufferUsages, data: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor { label: Some(label), contents: data, usage })
    };
    let dummy_resources = (
        dummy_buffer(
            "patina_radiance_cache_dummy_params",
            BufferUsages::UNIFORM,
            bytemuck::bytes_of(&GpuCacheParams::default()),
        ),
        dummy_buffer("patina_radiance_cache_dummy_indirection", BufferUsages::STORAGE, &[0xFF; 16]),
        dummy_buffer("patina_radiance_cache_dummy_records", BufferUsages::STORAGE, &[0; 16]),
        atlas(&device, "patina_radiance_cache_dummy_atlas", UVec2::ONE, TextureFormat::Rgba16Float),
        dummy_buffer("patina_radiance_cache_dummy_sh", BufferUsages::STORAGE, &[0; 64]),
    );
    commands.insert_resource(RadianceCachePipelines {
        lookup_layout,
        clear: update("clear"),
        reset: update("reset"),
        mark: update("mark"),
        carry: update("carry"),
        allocate: update("allocate"),
        select: update("select_buckets"),
        emit: update("emit"),
        finalize: update("finalize"),
        update_layout,
        trace_layout,
        filter_layout,
        border_layout,
        irradiance_layout,
        irradiance,
        trace,
        trace_hw,
        filter,
        border,
        sampler,
        dummy: None,
        dummy_resources,
    });
}

fn atlas(device: &RenderDevice, label: &'static str, size: UVec2, format: TextureFormat) -> TextureView {
    device
        .create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        })
        .create_view(&TextureViewDescriptor::default())
}

impl RadianceCache {
    fn new(device: &RenderDevice) -> Self {
        let buffer = |label: &'static str, bytes: u64, usage: BufferUsages| {
            device.create_buffer(&BufferDescriptor { label: Some(label), size: bytes, usage, mapped_at_creation: false })
        };
        let rows = MAX_PROBES / ATLAS_PROBES_X;
        let temp_rows = MAX_TRACES / TEMP_PROBES_X;
        Self {
            params: buffer(
                "patina_radiance_cache_params",
                size_of::<GpuCacheParams>() as u64,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            indirection: buffer("patina_radiance_cache_indirection", TEXELS as u64 * 4, BufferUsages::STORAGE),
            // 8 words + histogram of 16.
            state: buffer("patina_radiance_cache_state", 24 * 4, BufferUsages::STORAGE | BufferUsages::INDIRECT),
            free_list: buffer("patina_radiance_cache_free_list", MAX_PROBES as u64 * 4, BufferUsages::STORAGE),
            records: buffer("patina_radiance_cache_records", MAX_PROBES as u64 * 16, BufferUsages::STORAGE),
            trace_list: buffer("patina_radiance_cache_traces", MAX_TRACES as u64 * 4, BufferUsages::STORAGE),
            probe_sh: buffer("patina_radiance_cache_probe_sh", MAX_PROBES as u64 * SH_STRIDE * 16, BufferUsages::STORAGE),
            trace_atlas: atlas(
                device,
                "patina_radiance_cache_trace_atlas",
                UVec2::new(ATLAS_PROBES_X, rows) * RES,
                TextureFormat::Rgba16Float,
            ),
            depth_atlas: atlas(
                device,
                "patina_radiance_cache_depth_atlas",
                UVec2::new(ATLAS_PROBES_X, rows) * RES,
                TextureFormat::R32Float,
            ),
            final_atlas: atlas(
                device,
                "patina_radiance_cache_atlas",
                UVec2::new(ATLAS_PROBES_X, rows) * FINAL_RES,
                TextureFormat::Rgba16Float,
            ),
            temp_atlas: atlas(
                device,
                "patina_radiance_cache_filtered",
                UVec2::new(TEMP_PROBES_X, temp_rows) * RES,
                TextureFormat::Rgba16Float,
            ),
            previous: None,
            frame: 0,
            lighting_key: 0,
            enabled: false,
            reset: true,
            field: false,
            skipped: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// The global light that the caches were made for, and how many there have been.
#[derive(Default)]
struct LightSeen {
    lights: PatinaLights,
    times: u64,
}

impl LightSeen {
    /// Signature of the global light: if it clearly changes (light on, off, moved; sky), the
    /// cache restarts from zero in the same frame (§2.3.1, R06-16).
    /// `pictures` is the revision of those of the lights: the same picture may have another content.
    fn key(&mut self, lights: Option<&PatinaLights>, pictures: u32, pre_exposure: f32) -> u64 {
        if let Some(lights) = lights
            && !lights.same_global_light(&self.lights)
        {
            self.lights = lights.clone();
            self.times += 1;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (pre_exposure.to_bits(), pictures, self.times).hash(&mut hasher);
        hasher.finish()
    }
}

fn prepare_radiance_cache(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    lights: Option<Res<PatinaLights>>,
    pictures: Option<Res<super::light_pictures::LightPictures>>,
    settings: Option<Res<PatinaSettings>>,
    hardware: Option<Res<HardwareRtStatus>>,
    active: Option<Res<ActiveVisualization>>,
    mut light: Local<LightSeen>,
    mut views: Query<(Entity, &ExtractedView, &Patina, Option<&mut RadianceCache>)>,
) {
    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let enabled_setting = settings.as_ref().is_none_or(|s| s.radiance_cache);
    let trace_scale = settings.as_ref().map(|s| s.trace_distance_scale).unwrap_or(1.0);
    let key = light.key(lights.as_deref(), pictures.map_or(0, |pictures| pictures.revision), pre_exposure);
    // Ray queries also need the TLAS and the pipeline: if they are missing at the
    // time of the dispatch, the variant without RT ignores the flag.
    let hardware_rt = hardware.as_ref().is_some_and(|h| h.mode(settings.as_deref(), active.and_then(|a| a.0)) == 1);
    for (entity, view, patina, cache) in &mut views {
        let Some(mut cache) = cache else {
            commands.entity(entity).insert(RadianceCache::new(&device));
            continue;
        };
        // Low uses the cache as an irradiance field: it is needed even if off.
        let field = patina.quality == super::settings::PatinaQuality::Low;
        let enabled = enabled_setting || field;
        // A configuration change (TMin, SH) empties the cache.
        let field_changed = cache.field != field;
        cache.field = field;
        let origin = view.world_from_view.translation();
        let clipmaps: [Vec4; CLIPMAPS] = std::array::from_fn(|level| clipmap_corner(origin, level).extend(cell_size(level)));
        // Off: no update; when turned back on it restarts from zero.
        let skipped = cache.skipped.swap(false, std::sync::atomic::Ordering::Relaxed);
        cache.reset = cache.previous.is_none() || cache.lighting_key != key || !cache.enabled || skipped || field_changed;
        cache.enabled = enabled;
        cache.lighting_key = key;
        cache.frame += 1;
        let previous = cache.previous.unwrap_or(clipmaps);
        cache.previous = Some(clipmaps);
        let speed = patina.scene_lighting_update_speed.clamp(0.5, 4.0);
        let ultra = if patina.quality == super::settings::PatinaQuality::Ultra { 2.0 } else { 1.0 };
        let budget = if cache.reset { MAX_TRACES } else { ((TRACE_BUDGET * speed * ultra) as u32).min(MAX_TRACES) };
        let flags = if cache.reset { FLAG_RESET } else { 0 }
            | if enabled { FLAG_ENABLED } else { 0 }
            | if hardware_rt { FLAG_HARDWARE } else { 0 }
            | if field { FLAG_IRRADIANCE } else { 0 };
        let params = GpuCacheParams {
            clipmaps: clipmaps.map(|c| c.to_array()),
            previous: previous.map(|c| c.to_array()),
            info: [cache.frame, budget, flags, 0],
            values: [pre_exposure, patina.max_trace_distance * trace_scale, TEMPORAL_WEIGHT, MAX_HIT_ANGLE],
            sky: lights.as_ref().map(|l| l.sky).unwrap_or_default(),
        };
        queue.write_buffer(&cache.params, 0, bytemuck::bytes_of(&params));
        // Returns false only if the update of this frame really starts.
        cache.skipped.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The bind groups of the update of a frame.
pub struct RadianceCacheUpdate {
    update: BindGroup,
    trace: BindGroup,
    filter: BindGroup,
    border: BindGroup,
    irradiance: BindGroup,
    screen_probes: u32,
    reset: bool,
}

impl RadianceCachePipelines {
    /// `None` if the cache is off or the pipelines are not ready.
    pub fn prepare_update(
        &self,
        device: &RenderDevice,
        pipeline_cache: &PipelineCache,
        cache: &RadianceCache,
        screen_probes: &Buffer,
        screen_probe_count: u32,
    ) -> Option<RadianceCacheUpdate> {
        if !cache.enabled {
            return None;
        }
        let layout = |descriptor: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(descriptor);
        Some(RadianceCacheUpdate {
            update: device.create_bind_group(
                "patina_radiance_cache_update",
                &layout(&self.update_layout),
                &BindGroupEntries::sequential((
                    cache.params.as_entire_binding(),
                    cache.indirection.as_entire_binding(),
                    cache.state.as_entire_binding(),
                    cache.free_list.as_entire_binding(),
                    cache.records.as_entire_binding(),
                    cache.trace_list.as_entire_binding(),
                    screen_probes.as_entire_binding(),
                )),
            ),
            trace: device.create_bind_group(
                "patina_radiance_cache_trace",
                &layout(&self.trace_layout),
                &BindGroupEntries::sequential((
                    cache.params.as_entire_binding(),
                    cache.records.as_entire_binding(),
                    cache.trace_list.as_entire_binding(),
                    &cache.trace_atlas,
                    &cache.depth_atlas,
                )),
            ),
            filter: device.create_bind_group(
                "patina_radiance_cache_filter",
                &layout(&self.filter_layout),
                &BindGroupEntries::sequential((
                    cache.params.as_entire_binding(),
                    cache.indirection.as_entire_binding(),
                    cache.records.as_entire_binding(),
                    cache.trace_list.as_entire_binding(),
                    &cache.trace_atlas,
                    &cache.depth_atlas,
                    &cache.final_atlas,
                    &cache.temp_atlas,
                )),
            ),
            border: device.create_bind_group(
                "patina_radiance_cache_border",
                &layout(&self.border_layout),
                &BindGroupEntries::sequential((
                    cache.params.as_entire_binding(),
                    cache.trace_list.as_entire_binding(),
                    &cache.temp_atlas,
                    &cache.final_atlas,
                )),
            ),
            irradiance: device.create_bind_group(
                "patina_radiance_cache_irradiance",
                &layout(&self.irradiance_layout),
                &BindGroupEntries::sequential((
                    cache.params.as_entire_binding(),
                    cache.trace_list.as_entire_binding(),
                    &cache.temp_atlas,
                    &cache.depth_atlas,
                    cache.records.as_entire_binding(),
                    cache.probe_sh.as_entire_binding(),
                )),
            ),
            screen_probes: screen_probe_count,
            reset: cache.reset,
        })
    }

    /// Records the update in the compute pass: after the placement of the screen
    /// probes, before their trace. `false` if the pipelines are not ready.
    pub fn record_update(
        &self,
        pass: &mut ComputePass,
        pipeline_cache: &PipelineCache,
        update: &RadianceCacheUpdate,
        cache: &RadianceCache,
        scene: &BindGroup,
        global: &BindGroup,
        // Ray query: cull grid, lookup and Solari scene for groups 3, 4 and 5.
        hardware: Option<(&BindGroup, &BindGroup, &BindGroup)>,
    ) -> bool {
        let get = |id| pipeline_cache.get_compute_pipeline(id);
        let (
            Some(clear),
            Some(reset),
            Some(mark),
            Some(carry),
            Some(allocate),
            Some(select),
            Some(emit),
            Some(finalize),
            Some(trace),
            Some(filter),
            Some(border),
            Some(irradiance),
        ) = (
            get(self.clear),
            get(self.reset),
            get(self.mark),
            get(self.carry),
            get(self.allocate),
            get(self.select),
            get(self.emit),
            get(self.finalize),
            get(self.trace),
            get(self.filter),
            get(self.border),
            get(self.irradiance),
        )
        else {
            return false;
        };
        cache.skipped.store(false, std::sync::atomic::Ordering::Relaxed);
        let groups = |count: u32| count.div_ceil(64);
        pass.set_bind_group(0, &update.update, &[]);
        let run = |pass: &mut ComputePass, pipeline: &ComputePipeline, count: u32| {
            pass.set_pipeline(pipeline);
            pass.dispatch_workgroups(count, 1, 1);
        };
        run(pass, clear, groups(TEXELS));
        if update.reset {
            run(pass, reset, groups(MAX_PROBES));
        }
        run(pass, mark, groups(update.screen_probes));
        if !update.reset {
            run(pass, carry, groups(MAX_PROBES));
        }
        run(pass, allocate, groups(TEXELS));
        run(pass, select, 1);
        run(pass, emit, groups(MAX_PROBES));
        run(pass, finalize, 1);

        pass.set_bind_group(0, &update.trace, &[]);
        pass.set_bind_group(1, scene, &[]);
        pass.set_bind_group(2, global, &[]);
        match (hardware, self.trace_hw.and_then(get)) {
            (Some((cull, lookup, rt)), Some(trace_hw)) => {
                pass.set_pipeline(trace_hw);
                pass.set_bind_group(3, cull, &[]);
                pass.set_bind_group(4, lookup, &[]);
                pass.set_bind_group(5, rt, &[]);
            }
            _ => pass.set_pipeline(trace),
        }
        pass.dispatch_workgroups_indirect(&cache.state, 0);
        pass.set_pipeline(filter);
        pass.set_bind_group(0, &update.filter, &[]);
        pass.dispatch_workgroups_indirect(&cache.state, 0);
        pass.set_pipeline(border);
        pass.set_bind_group(0, &update.border, &[]);
        pass.dispatch_workgroups_indirect(&cache.state, 0);
        pass.set_pipeline(irradiance);
        pass.set_bind_group(0, &update.irradiance, &[]);
        pass.dispatch_workgroups_indirect(&cache.state, 0);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(prepare_radiance_cache).initialize(&mut World::new());
    }

    #[test]
    fn the_key_changes_with_the_light_and_with_the_exposure_of_the_cache() {
        let mut light = LightSeen::default();
        let day = PatinaLights { sky: [1.0, 1.0, 1.0, 0.0], ..default() };
        let dusk = PatinaLights { sky: [0.2, 0.1, 0.1, 0.0], ..default() };
        let first = light.key(Some(&day), 0, 0.5);
        assert_eq!(light.key(Some(&day), 0, 0.5), first);
        assert_ne!(light.key(Some(&day), 0, 0.25), first);
        assert_ne!(light.key(Some(&day), 1, 0.5), first, "a picture with another content");
        let later = light.key(Some(&dusk), 0, 0.5);
        assert_ne!(later, first);
        // The caches hold the light of the dusk now: back to the day is a change too.
        assert_ne!(light.key(Some(&day), 0, 0.5), first);
        assert_ne!(light.key(Some(&day), 0, 0.5), later);
    }

    fn probe_center(origin: Vec3, level: usize, coord: Vec3) -> Vec3 {
        clipmap_corner(origin, level) + (coord + 0.5) * cell_size(level)
    }

    #[test]
    fn probes_sit_on_cell_multiples_and_levels_coincide() {
        let origin = Vec3::new(3.7, -1.2, 12.9);
        for level in 0..CLIPMAPS {
            let center = probe_center(origin, level, Vec3::new(5.0, 7.0, 11.0));
            let cells = center / cell_size(level);
            assert!((cells - cells.round()).abs().max_element() < 1e-3, "level {level}: {cells}");
        }
        // A probe of level 1 coincides with one of level 0.
        let coarse = probe_center(origin, 1, Vec3::new(20.0, 20.0, 20.0));
        let fine = (coarse - clipmap_corner(origin, 0)) / cell_size(0) - 0.5;
        assert!((fine - fine.round()).abs().max_element() < 1e-3, "{fine}");
    }

    #[test]
    fn clipmaps_move_only_when_the_camera_leaves_a_cell() {
        let cell = cell_size(0);
        let a = clipmap_corner(Vec3::new(0.1, 0.1, 0.1), 0);
        let b = clipmap_corner(Vec3::new(0.1 + 0.8 * cell, 0.1, 0.1), 0);
        assert_eq!(a, b);
        let c = clipmap_corner(Vec3::new(0.1 + 1.0 * cell, 0.1, 0.1), 0);
        assert!((c.x - a.x - cell).abs() < 1e-4);
    }

    #[test]
    fn first_clipmap_matches_the_spec() {
        // 4 clipmaps of 48 cells, the first with half-extent 25 m: cells of ~1.04 m.
        assert!((cell_size(0) - 50.0 / 48.0).abs() < 1e-6);
        assert!((cell_size(3) - 8.0 * 50.0 / 48.0).abs() < 1e-5);
    }
}
