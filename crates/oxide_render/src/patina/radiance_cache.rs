//! Radiance cache (cap. 06 §2), istanza opaca degli screen probe.
//!
//! Probe direzionali in 4 clipmap attorno alla camera. Gli screen probe marcano
//! gli otto probe che leggeranno; la GPU alloca, sceglie per priorità quali
//! tracciare entro un budget, traccia il global SDF, filtra con i vicini e
//! accumula nel tempo. Il final gather traccia solo fino a due celle e legge il
//! resto dalla cache (§2.4). Shader: `radiance_cache*.wesl`.
//!
//! Tutto il lavoro è sulla GPU; la CPU calcola solo le clipmap e decide quando
//! la cache non è persistente (primo frame, cambio globale di luce, R06-16).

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

/// Clipmap di probe.
pub const CLIPMAPS: usize = 4;
/// Celle per lato di ogni clipmap (opaco: 48).
pub const GRID: u32 = 48;
/// Raggi per lato di un probe. La specifica usa 32; 16 sta nel budget di 4 ms
/// con 8192 probe (vedi `docs/patina.md`).
pub const RES: u32 = 16;
/// Probe finale con un texel di bordo per lato (un solo mip).
pub const FINAL_RES: u32 = RES + 2;
const ATLAS_PROBES_X: u32 = 128;
pub const MAX_PROBES: u32 = 8192;
const TEMP_PROBES_X: u32 = 32;
const MAX_TRACES: u32 = 1024;
/// Probe tracciati per frame, a velocità di aggiornamento 1.
const TRACE_BUDGET: f32 = 256.0;
/// Peso del frame nuovo nell'accumulo (`MaxFramesAccumulated` = 4).
const TEMPORAL_WEIGHT: f32 = 0.25;
/// Soglia d'angolo del filtro spaziale, in radianti (§2.3.10: 0,2).
const MAX_HIT_ANGLE: f32 = 0.2;

const FLAG_RESET: u32 = 1;
const FLAG_ENABLED: u32 = 2;
/// I probe si tracciano con le ray query (F7).
const FLAG_HARDWARE: u32 = 4;
/// Istanza a irradiance field (qualità Low): TMin 0 e SH di irradianza.
const FLAG_IRRADIANCE: u32 = 8;
/// vec4 per probe nel buffer delle SH (r, g, b, validità).
const SH_STRIDE: u64 = 4;

const TEXELS: u32 = GRID * GRID * GRID * CLIPMAPS as u32;

/// Lato della cella della clipmap `level`, in metri: `2 · estensione / N · 2^L`.
pub fn cell_size(level: usize) -> f32 {
    2.0 * units::GLOBAL_SDF_CLIPMAP_EXTENT / GRID as f32 * (1u32 << level) as f32
}

/// Angolo della clipmap agganciato alla griglia della sua cella (§2.2): i probe
/// stanno sui multipli della cella e quelli di livelli diversi coincidono.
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

/// Risorse della cache di una vista.
#[derive(Component)]
pub struct RadianceCache {
    params: Buffer,
    indirection: Buffer,
    state: Buffer,
    free_list: Buffer,
    records: Buffer,
    trace_list: Buffer,
    /// SH di irradianza e validità per probe (gather a irradiance field).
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
    /// Istanza a irradiance field (qualità Low).
    field: bool,
    /// L'update del frame non è partito (pipeline non pronte, gather saltato):
    /// il frame dopo la cache riparte da zero, perché le clipmap del frame
    /// precedente non sono quelle con cui la GPU ha lavorato.
    skipped: std::sync::atomic::AtomicBool,
}

#[derive(Resource)]
pub struct RadianceCachePipelines {
    /// Il lookup per i consumatori (group 4).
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
    /// Variante con le ray query (F7).
    trace_hw: Option<CachedComputePipelineId>,
    filter: CachedComputePipelineId,
    border: CachedComputePipelineId,
    sampler: Sampler,
    /// Lookup vuoto (cache spenta) per le viste senza cache.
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
        self.dummy.as_ref().expect("appena creato")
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
    render_app
        .add_systems(RenderStartup, init_radiance_cache.after(super::sdf_gpu::init_sdf_gpu))
        .add_systems(Render, prepare_radiance_cache.in_set(RenderSystems::PrepareResources));
}

pub(super) fn init_radiance_cache(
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
            // 8 parole + istogramma di 16.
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

/// Firma della luce globale: se cambia (luce accesa, spenta, mossa; cielo), la
/// cache riparte da zero nello stesso frame (§2.3.1, R06-16).
fn lighting_key(lights: Option<&PatinaLights>, pre_exposure: f32) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pre_exposure.to_bits().hash(&mut hasher);
    if let Some(lights) = lights {
        lights.global_key(&mut hasher);
    }
    hasher.finish()
}

fn prepare_radiance_cache(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    lights: Option<Res<PatinaLights>>,
    settings: Option<Res<PatinaSettings>>,
    hardware: Option<Res<HardwareRtStatus>>,
    active: Option<Res<ActiveVisualization>>,
    mut views: Query<(Entity, &ExtractedView, &Patina, Option<&mut RadianceCache>)>,
) {
    let pre_exposure = settings.as_ref().map(|s| s.cached_lighting_pre_exposure()).unwrap_or(1.0 / 16.0);
    let enabled_setting = settings.as_ref().is_none_or(|s| s.radiance_cache);
    let trace_scale = settings.as_ref().map(|s| s.trace_distance_scale).unwrap_or(1.0);
    let key = lighting_key(lights.as_deref(), pre_exposure);
    // Le ray query servono anche la TLAS e la pipeline: se mancano al momento
    // del dispatch, la variante senza RT ignora il flag.
    let hardware_rt = hardware.as_ref().is_some_and(|h| h.mode(settings.as_deref(), active.and_then(|a| a.0)) == 1);
    for (entity, view, patina, cache) in &mut views {
        let Some(mut cache) = cache else {
            commands.entity(entity).insert(RadianceCache::new(&device));
            continue;
        };
        // Low usa la cache come irradiance field: serve anche se spenta.
        let field = patina.quality == super::settings::PatinaQuality::Low;
        let enabled = enabled_setting || field;
        // Il cambio di configurazione (TMin, SH) svuota la cache.
        let field_changed = cache.field != field;
        cache.field = field;
        let origin = view.world_from_view.translation();
        let clipmaps: [Vec4; CLIPMAPS] = std::array::from_fn(|level| clipmap_corner(origin, level).extend(cell_size(level)));
        // Spenta: niente update; alla riaccensione riparte da zero.
        let skipped = cache.skipped.swap(false, std::sync::atomic::Ordering::Relaxed);
        cache.reset = cache.previous.is_none() || cache.lighting_key != key || !cache.enabled || skipped || field_changed;
        cache.enabled = enabled;
        cache.lighting_key = key;
        cache.frame += 1;
        let previous = cache.previous.unwrap_or(clipmaps);
        cache.previous = Some(clipmaps);
        let speed = patina.scene_lighting_update_speed.clamp(0.5, 4.0);
        let epic = if patina.quality == super::settings::PatinaQuality::Epic { 2.0 } else { 1.0 };
        let budget = if cache.reset { MAX_TRACES } else { ((TRACE_BUDGET * speed * epic) as u32).min(MAX_TRACES) };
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
        // Torna falso solo se l'update di questo frame parte davvero.
        cache.skipped.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Le bind group dell'update di un frame.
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
    /// `None` se la cache è spenta o le pipeline non sono pronte.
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

    /// Registra l'update nel compute pass: dopo il piazzamento degli screen
    /// probe, prima del loro trace. `false` se le pipeline non sono pronte.
    pub fn record_update(
        &self,
        pass: &mut ComputePass,
        pipeline_cache: &PipelineCache,
        update: &RadianceCacheUpdate,
        cache: &RadianceCache,
        scene: &BindGroup,
        global: &BindGroup,
        // Ray query: cull grid, lookup e scena di Solari per i group 3, 4 e 5.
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

    fn probe_center(origin: Vec3, level: usize, coord: Vec3) -> Vec3 {
        clipmap_corner(origin, level) + (coord + 0.5) * cell_size(level)
    }

    #[test]
    fn probes_sit_on_cell_multiples_and_levels_coincide() {
        let origin = Vec3::new(3.7, -1.2, 12.9);
        for level in 0..CLIPMAPS {
            let center = probe_center(origin, level, Vec3::new(5.0, 7.0, 11.0));
            let cells = center / cell_size(level);
            assert!((cells - cells.round()).abs().max_element() < 1e-3, "livello {level}: {cells}");
        }
        // Un probe del livello 1 coincide con uno del livello 0.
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
        // 4 clipmap da 48 celle, la prima con half-extent di 25 m: celle di ~1,04 m.
        assert!((cell_size(0) - 50.0 / 48.0).abs() < 1e-6);
        assert!((cell_size(3) - 8.0 * 50.0 / 48.0).abs() < 1e-5);
    }
}
