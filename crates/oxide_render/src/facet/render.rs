//! Lato render world di Facet.
//!
//! - Tutte le pagine degli asset caricati stanno in un unico buffer di parole;
//!   gerarchie, tabelle delle pagine e bit di disponibilità dei gruppi in buffer
//!   affiancati (lo streaming di M8 cambierà solo la residenza).
//! - Culling (M4, M6): passate compute su istanze, gerarchia livello per
//!   livello e cluster scelgono il taglio del DAG sulla GPU, in due passate per
//!   l'occlusione: la prima usa la piramide di profondità (HZB) del frame
//!   precedente, la seconda ritesta ciò che la prima ha dato per nascosto su
//!   una piramide della profondità attuale. Con `--facet-cpu-cut` il taglio lo
//!   sceglie invece la CPU ([`residency::select`]): serve a confrontare.
//! - Raster (M3, M5): software in compute per i cluster piccoli, hardware per
//!   gli altri; entrambi scrivono nel visibility buffer a 64 bit con `atomicMax`.
//! - Resolve: una passata a schermo intero scrive profondità e colore nella
//!   vista, dopo la passata opaca principale, rispettando la profondità delle
//!   altre mesh. Dopo il resolve si costruisce la piramide per il frame dopo.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::render::diagnostic::RecordDiagnostics;
use bevy::asset::{AssetEvent, AssetId, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT;
use bevy::core_pipeline::deferred::{DEFERRED_LIGHTING_PASS_ID_FORMAT, DEFERRED_PREPASS_FORMAT};
use bevy::core_pipeline::prepass::{MOTION_VECTOR_PREPASS_FORMAT, NORMAL_PREPASS_FORMAT, ViewPrepassTextures};
use bevy::math::{Affine3A, Mat4, UVec2};
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_depth_2d, texture_storage_2d,
    uniform_buffer,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{
    ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms,
};

use super::asset::{FacetAsset, FacetMesh3d};
use super::core::cut::LodView;
use super::core::format::{GpuSlot, MeshData};
use super::core::residency;
use super::core::format::PAGE_BYTES;
use super::streaming::{Loader, REQUEST_CAPACITY, Streaming};
use super::{FacetDebugView, FacetStats};
use crate::view_style::ViewStyle;

/// `MODE_WIREFRAME` di `facet.wesl`: non è una vista di debug, la sceglie la camera.
const MODE_WIREFRAME: u32 = 11;

/// Istanza da non disegnare (posto libero nel buffer).
pub(crate) const NO_MESH: u32 = u32::MAX;

/// Vertici per istanza del raster hardware: 128 triangoli × 3.
const RASTER_VERTICES: u32 = 128 * 3;

// Capacità e layout degli argomenti: devono coincidere con `cull.wesl`.
const MAX_LEVELS: u32 = 32;
const NODE_CAPACITY: u64 = 1 << 20;
const LEAF_CAPACITY: u64 = 1 << 20;
const VISIBLE_CAPACITY: u64 = 1 << 21;
const POST_CAPACITY: u64 = 1 << 20;
const ARGS_LEAVES: u32 = 128;
const ARGS_DRAW: u32 = 132;
const ARGS_SOFTWARE: u32 = 140;
const ARGS_POST_INSTANCES: u32 = 144;
const ARGS_POST_SLOTS: u32 = 148;
const ARGS_POST_CLUSTERS: u32 = 152;
/// Triangles of the chosen clusters, for the statistics.
const ARGS_TRIANGLES: u32 = 156;
const ARGS_WORDS: usize = 160;

// Raster dei materiali Masked a grafo: devono coincidere con `bins.wesl`.
/// Parole del buffer dei gruppi: argomenti dei draw, inizi, cursori, sfioramenti.
const BINS_WORDS: u64 = 388;
/// Byte degli argomenti dei draw (4 parole per gruppo).
const BIN_DRAW_BYTES: u64 = super::material::MAX_RASTER_BINS as u64 * 16;
/// Cluster dei materiali Masked per passata.
const BINNED_CAPACITY: u64 = 1 << 20;
/// Workgroup di `bin_count` e `bin_scatter`.
const BIN_WORKGROUPS: u32 = 256;

/// Indice del materiale per pixel, come profondità (spec: bin di shading).
const MATERIAL_DEPTH_FORMAT: TextureFormat = TextureFormat::Depth16Unorm;

pub(crate) fn register_shaders(app: &mut App) {
    embedded_asset!(app, "shaders/facet.wesl");
    embedded_asset!(app, "shaders/cull.wesl");
    embedded_asset!(app, "shaders/bins.wesl");
    embedded_asset!(app, "shaders/hzb.wesl");
}

/// Taglio scelto dalla CPU invece che dalla GPU (`--facet-cpu-cut`), per confronto.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct CpuCut(pub bool);

/// Raster forzato per i confronti (`--facet-raster sw|hw`): 0 automatico, 1 solo
/// software (dove possibile), 2 solo hardware.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct RasterChoice(pub u32);

/// Occlusione spenta (`--facet-no-occlusion`): per verificare che non cambi nulla.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct NoOcclusion(pub bool);

/// Prefetch delle pagine (`--facet-no-prefetch` lo spegne): la traversata
/// chiede anche le pagine con errore proiettato fra [`PREFETCH_THRESHOLD`] e
/// un pixel, cioè quelle che servirebbero con la camera fino a 1/soglia volte
/// più vicina.
#[derive(Resource, Clone, Copy)]
pub(crate) struct Prefetch(pub bool);

impl Default for Prefetch {
    fn default() -> Self {
        Self(true)
    }
}

const PREFETCH_THRESHOLD: f32 = 0.5;

impl Prefetch {
    fn threshold(&self) -> f32 {
        if self.0 { PREFETCH_THRESHOLD } else { 0.0 }
    }
}

// ---------------------------------------------------------------------------
// Pipeline.

#[derive(Resource)]
pub(crate) struct FacetPipelines {
    raster_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    clear_layout: BindGroupLayoutDescriptor,
    cull_layout: BindGroupLayoutDescriptor,
    hzb_first_layout: BindGroupLayoutDescriptor,
    hzb_next_layout: BindGroupLayoutDescriptor,
    /// Gruppi del raster dei grafi Masked (`bins.wesl`).
    bins_layout: BindGroupLayoutDescriptor,
    bin_count: CachedComputePipelineId,
    bin_offsets: CachedComputePipelineId,
    bin_scatter: CachedComputePipelineId,
    clear: CachedComputePipelineId,
    raster: CachedRenderPipelineId,
    raster_software: CachedComputePipelineId,
    /// Raster di sola profondità nelle shadow map: prospettico e ortografico
    /// (senza ritaglio della profondità, come le cascate di Bevy).
    pub(crate) shadow: [CachedRenderPipelineId; 2],
    /// The software raster's depth of a light view into its shadow map.
    shadow_resolve: CachedRenderPipelineId,
    shadow_resolve_layout: BindGroupLayoutDescriptor,
    cull_instances: CachedComputePipelineId,
    cull_post_instances: CachedComputePipelineId,
    cull_nodes: CachedComputePipelineId,
    cull_post_slots: CachedComputePipelineId,
    cull_clusters: CachedComputePipelineId,
    cull_post_clusters: CachedComputePipelineId,
    cull_finish: CachedComputePipelineId,
    hzb_first: CachedComputePipelineId,
    hzb_next: CachedComputePipelineId,
    material_layout: BindGroupLayoutDescriptor,
    /// Gruppo 1 della passata di un materiale a grafo.
    graph_layout: BindGroupLayoutDescriptor,
    /// Gruppo 1 del raster: alpha mask (una binding array non può stare nel
    /// gruppo 0, che ha l'uniform della vista a offset dinamico).
    alpha_layout: BindGroupLayoutDescriptor,
    deferred_layout: BindGroupLayoutDescriptor,
    resolve_depth: CachedRenderPipelineId,
    resolve_material: CachedRenderPipelineId,
    /// Una variante per G-buffer: bit 0 normal prepass, bit 1 motion vector.
    material: [CachedRenderPipelineId; 4],
    resolve: HashMap<TextureFormat, CachedRenderPipelineId>,
    shader: Handle<Shader>,
    fullscreen: VertexState,
}

const STAGES: ShaderStages = ShaderStages::VERTEX_FRAGMENT.union(ShaderStages::COMPUTE);

pub(crate) fn init_pipelines(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    asset_server: Res<AssetServer>,
    fullscreen: Res<FullscreenShader>,
    support: Option<Res<super::FacetSupport>>,
) {
    if !support.is_some_and(|s| s.supported()) {
        return;
    }
    let shader = load_embedded_asset!(asset_server.as_ref(), "shaders/facet.wesl");
    let cull_shader = load_embedded_asset!(asset_server.as_ref(), "shaders/cull.wesl");
    let hzb_shader = load_embedded_asset!(asset_server.as_ref(), "shaders/hzb.wesl");
    let bins_shader = load_embedded_asset!(asset_server.as_ref(), "shaders/bins.wesl");
    let read = || storage_buffer_read_only_sized(false, None);
    let write = || storage_buffer_sized(false, None);
    let unfilterable = || texture_2d(TextureSampleType::Float { filterable: false });
    let raster_layout = BindGroupLayoutDescriptor::new(
        "facet_raster_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (0, read()),
                (1, read()),
                (2, read()),
                (3, read()),
                (4, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::Atomic)),
                (5, uniform_buffer::<ViewUniform>(true)),
                (16, read()),
                (17, texture_storage_2d(TextureFormat::R32Uint, StorageTextureAccess::Atomic)),
                (20, read()),
                (33, read()),
                (34, read()),
            ),
        ),
    );
    let bins_layout = BindGroupLayoutDescriptor::new(
        "facet_bins_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((1, read()), (2, read()), (16, read()), (20, read()), (33, write()), (34, write())),
        ),
    );
    let resolve_layout = BindGroupLayoutDescriptor::new(
        "facet_resolve_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (0, read()),
                (1, read()),
                (2, read()),
                (3, read()),
                (5, uniform_buffer::<ViewUniform>(true)),
                (6, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::ReadOnly)),
                (18, texture_storage_2d(TextureFormat::R32Uint, StorageTextureAccess::ReadOnly)),
                (20, read()),
                (29, read()),
            ),
        ),
    );
    let clear_layout = BindGroupLayoutDescriptor::new(
        "facet_clear_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (7, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::WriteOnly)),
                (19, texture_storage_2d(TextureFormat::R32Uint, StorageTextureAccess::WriteOnly)),
            ),
        ),
    );
    let cull_layout = BindGroupLayoutDescriptor::new(
        "facet_cull_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            (
                (0, read()),
                (2, read()),
                (3, read()),
                (5, uniform_buffer::<ViewUniform>(true)),
                (8, read()),
                (9, read()),
                (10, read()),
                (11, write()),
                (12, write()),
                (13, write()),
                (14, write()),
                (15, write()),
                (20, read()),
                (21, unfilterable()),
                (22, read()),
                (23, write()),
                (24, write()),
                (25, write()),
                (27, write()),
                (28, write()),
            ),
        ),
    );
    let hzb_first_layout = BindGroupLayoutDescriptor::new(
        "facet_hzb_first_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            (
                (0, texture_depth_2d()),
                (1, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::ReadOnly)),
                (3, texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly)),
            ),
        ),
    );
    let hzb_next_layout = BindGroupLayoutDescriptor::new(
        "facet_hzb_next_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((2, unfilterable()), (3, texture_storage_2d(TextureFormat::R32Float, StorageTextureAccess::WriteOnly))),
        ),
    );
    let compute = |label: &'static str,
                   layout: &BindGroupLayoutDescriptor,
                   shader: &Handle<Shader>,
                   entry: &'static str,
                   immediate_size: u32| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            immediate_size,
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let cull = |label: &'static str, entry: &'static str| compute(label, &cull_layout, &cull_shader, entry, 8);
    // G-buffer deferred (M7): profondità, indice del materiale, materiali.
    let deferred_layout = BindGroupLayoutDescriptor::new(
        "facet_deferred_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (0, read()),
                (1, read()),
                (2, read()),
                (3, read()),
                (5, uniform_buffer::<ViewUniform>(true)),
                (6, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::ReadOnly)),
                (26, texture_depth_2d()),
            ),
        ),
    );
    let shadow_resolve_layout = BindGroupLayoutDescriptor::new(
        "facet_shadow_resolve_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            ((35, texture_storage_2d(TextureFormat::R32Uint, StorageTextureAccess::ReadWrite)),),
        ),
    );
    let shadow_resolve = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_shadow_resolve".into()),
        layout: vec![shadow_resolve_layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        depth_stencil: Some(shadow_depth_state()),
        fragment: Some(FragmentState { shader: shader.clone(), entry_point: Some("resolve_shadow".into()), ..default() }),
        ..default()
    });
    let material_layout = super::material::material_layout();
    let alpha_layout = super::material::alpha_layout();
    let raster_layouts = vec![raster_layout.clone(), alpha_layout.clone()];
    let bin = |label: &'static str, entry: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![bins_layout.clone(), alpha_layout.clone()],
            shader: bins_shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let depth_state = |format, compare, write| {
        Some(DepthStencilState {
            format,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        })
    };
    let resolve_depth = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_resolve_depth".into()),
        layout: vec![resolve_layout.clone()],
        immediate_size: 8,
        vertex: fullscreen.to_vertex_state(),
        depth_stencil: depth_state(CORE_3D_DEPTH_FORMAT, CompareFunction::GreaterEqual, true),
        fragment: Some(FragmentState { shader: shader.clone(), entry_point: Some("resolve_depth".into()), ..default() }),
        ..default()
    });
    let resolve_material = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_resolve_material".into()),
        layout: vec![deferred_layout.clone()],
        immediate_size: 8,
        vertex: fullscreen.to_vertex_state(),
        depth_stencil: depth_state(MATERIAL_DEPTH_FORMAT, CompareFunction::Always, true),
        fragment: Some(FragmentState {
            shader: shader.clone(),
            entry_point: Some("resolve_material".into()),
            ..default()
        }),
        ..default()
    });
    let material = [0usize, 1, 2, 3].map(|variant| {
        pipeline_cache.queue_render_pipeline(material_pipeline(
            &resolve_layout,
            &material_layout,
            &shader,
            &shader,
            "material_fragment",
            variant,
        ))
    });
    let raster = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_raster_hardware".into()),
        layout: raster_layouts.clone(),
        immediate_size: 8,
        vertex: VertexState { shader: shader.clone(), entry_point: Some("raster_vertex".into()), ..default() },
        fragment: Some(FragmentState {
            shader: shader.clone(),
            entry_point: Some("raster_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: TextureFormat::R8Uint,
                blend: None,
                write_mask: ColorWrites::empty(),
            })],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(FacetPipelines {
        clear: compute("facet_clear", &clear_layout, &shader, "clear", 8),
        raster_software: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("facet_raster_software".into()),
            layout: raster_layouts.clone(),
            immediate_size: 8,
            shader: shader.clone(),
            entry_point: Some("raster_software".into()),
            ..default()
        }),
        shadow: [false, true].map(|unclipped| {
            pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("facet_shadow".into()),
                layout: raster_layouts.clone(),
                immediate_size: 8,
                vertex: VertexState { shader: shader.clone(), entry_point: Some("raster_vertex".into()), ..default() },
                primitive: PrimitiveState { unclipped_depth: unclipped, ..default() },
                depth_stencil: Some(shadow_depth_state()),
                // Solo il test alpha: la profondità la scrive la pipeline.
                fragment: Some(FragmentState {
                    shader: shader.clone(),
                    entry_point: Some("shadow_fragment".into()),
                    targets: vec![],
                    ..default()
                }),
                ..default()
            })
        }),
        shadow_resolve,
        shadow_resolve_layout,
        cull_instances: cull("facet_cull_instances", "cull_instances"),
        cull_post_instances: cull("facet_cull_post_instances", "cull_post_instances"),
        cull_nodes: cull("facet_cull_nodes", "cull_nodes"),
        cull_post_slots: cull("facet_cull_post_slots", "cull_post_slots"),
        cull_clusters: cull("facet_cull_clusters", "cull_clusters"),
        cull_post_clusters: cull("facet_cull_post_clusters", "cull_post_clusters"),
        cull_finish: cull("facet_cull_finish", "finish"),
        hzb_first: compute("facet_hzb_first", &hzb_first_layout, &hzb_shader, "first_level", 16),
        hzb_next: compute("facet_hzb_next", &hzb_next_layout, &hzb_shader, "next_level", 16),
        bin_count: bin("facet_bin_count", "bin_count"),
        bin_offsets: bin("facet_bin_offsets", "bin_offsets"),
        bin_scatter: bin("facet_bin_scatter", "bin_scatter"),
        bins_layout,
        resolve_depth,
        resolve_material,
        material,
        material_layout,
        graph_layout: super::material::graph_layout(),
        alpha_layout,
        deferred_layout,
        raster,
        raster_layout,
        resolve_layout,
        clear_layout,
        cull_layout,
        hzb_first_layout,
        hzb_next_layout,
        resolve: HashMap::new(),
        shader,
        fullscreen: fullscreen.to_vertex_state(),
    });
}

/// Profondità delle shadow map, come le cascate di Bevy.
fn shadow_depth_state() -> DepthStencilState {
    DepthStencilState {
        format: bevy::pbr::CORE_3D_SHADOW_MAP_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(CompareFunction::GreaterEqual),
        stencil: StencilState::default(),
        bias: DepthBiasState::default(),
    }
}

impl FacetPipelines {
    fn resolve_pipeline(&mut self, cache: &PipelineCache, format: TextureFormat) -> CachedRenderPipelineId {
        *self.resolve.entry(format).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("facet_resolve".into()),
                layout: vec![self.resolve_layout.clone()],
                immediate_size: 8,
                vertex: self.fullscreen.clone(),
                depth_stencil: Some(DepthStencilState {
                    format: CORE_3D_DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: StencilState::default(),
                    bias: DepthBiasState::default(),
                }),
                fragment: Some(FragmentState {
                    shader: self.shader.clone(),
                    entry_point: Some("resolve".into()),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                ..default()
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Asset e istanze.

/// Una mesh Facet caricata in GPU.
struct GpuMesh {
    asset: AssetId<FacetAsset>,
    /// Indice della mesh nell'asset.
    index: u32,
    data: Arc<MeshData>,
}

/// Info per mesh negli shader (48 byte, `MeshInfo` in WGSL).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuMeshInfo {
    grid: i32,
    root_node: u32,
    page_table: u32,
    group_bits: u32,
    aabb_min: [f32; 3],
    node_offset: u32,
    aabb_max: [f32; 3],
    _pad: u32,
}

#[derive(Resource, Default)]
pub(crate) struct FacetGpuMeshes {
    assets: HashMap<AssetId<FacetAsset>, (FacetAsset, u32)>,
    meshes: Vec<GpuMesh>,
    buffers: Option<MeshBuffers>,
    /// Livelli della gerarchia più profonda: quante passate di `cull_nodes`.
    depth: u32,
    dirty: bool,
    /// Cresce quando le mesh si rinumerano.
    revision: u64,
    streaming: Option<Streaming>,
}

impl FacetGpuMeshes {
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Indice negli shader di una mesh già in GPU.
    pub(crate) fn mesh_index(&self, asset: AssetId<FacetAsset>, mesh: u32) -> Option<u32> {
        let (asset, first) = self.assets.get(&asset)?;
        let index = first + mesh;
        ((mesh as usize) < asset.meshes.len() && (index as usize) < self.meshes.len()).then_some(index)
    }
}

struct MeshBuffers {
    pages: Buffer,
    mesh_info: Buffer,
    nodes: Buffer,
    page_table: Buffer,
    group_bits: Buffer,
    /// Argomenti tutti a zero: la "passata precedente" della passata 1.
    zero_args: Buffer,
    /// Streaming: richieste di pagine e uso, letti dalla CPU.
    requests: Buffer,
    page_usage: Buffer,
}

pub(crate) fn extract_assets(
    mut events: Extract<MessageReader<AssetEvent<FacetAsset>>>,
    assets: Extract<Res<Assets<FacetAsset>>>,
    mut gpu: ResMut<FacetGpuMeshes>,
) {
    for event in events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::LoadedWithDependencies { id } | AssetEvent::Modified { id } => {
                if let Some(asset) = assets.get(*id) {
                    gpu.assets.insert(*id, (asset.clone(), 0));
                    gpu.dirty = true;
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                if gpu.assets.remove(id).is_some() {
                    gpu.dirty = true;
                }
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

#[derive(Clone)]
struct ExtractedInstance {
    asset: AssetId<FacetAsset>,
    mesh: u32,
    world_from_local: Affine3A,
    /// Trasformazione del frame precedente, per i motion vector (uguale a
    /// quella attuale al primo frame dell'istanza).
    previous_world_from_local: Affine3A,
    material: super::material::InstanceMaterial,
    /// Le viste disegnano solo le istanze con un layer in comune (come Bevy).
    layers: RenderLayers,
}

#[derive(Resource, Default)]
pub(crate) struct ExtractedInstances(Vec<ExtractedInstance>);

pub(crate) fn extract_instances(
    query: Extract<
        Query<(
            Entity,
            &FacetMesh3d,
            &GlobalTransform,
            &InheritedVisibility,
            Option<&bevy::pbr::MeshMaterial3d<bevy::pbr::StandardMaterial>>,
            Option<&bevy::pbr::MeshMaterial3d<crate::material_graph::GraphMaterialAsset>>,
            Option<&RenderLayers>,
        )>,
    >,
    debug: Extract<Option<Res<FacetDebugView>>>,
    mut instances: ResMut<ExtractedInstances>,
    mut previous: Local<HashMap<Entity, Affine3A>>,
    mut commands: Commands,
) {
    instances.0.clear();
    let mut current = HashMap::with_capacity(previous.len());
    for (entity, mesh, transform, visibility, material, graph_material, layers) in &query {
        let world_from_local = transform.affine();
        current.insert(entity, world_from_local);
        if visibility.get() {
            instances.0.push(ExtractedInstance {
                asset: mesh.asset.id(),
                mesh: mesh.mesh,
                world_from_local,
                previous_world_from_local: previous.get(&entity).copied().unwrap_or(world_from_local),
                material: super::material::instance_material(material, graph_material),
                layers: layers.cloned().unwrap_or_default(),
            });
        }
    }
    *previous = current;
    commands.insert_resource(debug.as_deref().copied().unwrap_or_default());
}

fn hierarchy_depth(data: &MeshData) -> u32 {
    fn walk(data: &MeshData, node: u32) -> u32 {
        1 + data.nodes[node as usize]
            .iter()
            .filter(|s| !s.is_empty() && !s.is_leaf())
            .map(|s| walk(data, s.child))
            .max()
            .unwrap_or(0)
    }
    walk(data, data.root_node)
}

/// Ricostruisce i buffer delle mesh quando cambiano gli asset: gerarchie,
/// pagine radice, pool vuoto, tabella delle pagine e bit dei gruppi.
pub(crate) fn prepare_meshes(
    mut gpu: ResMut<FacetGpuMeshes>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pool: Res<PoolSize>,
    sync_streaming: Res<SyncStreaming>,
) {
    if !gpu.dirty {
        return;
    }
    gpu.dirty = false;
    gpu.revision += 1;
    let gpu = &mut *gpu;
    gpu.meshes.clear();
    let mut ids: Vec<AssetId<FacetAsset>> = gpu.assets.keys().copied().collect();
    ids.sort_by_key(|id| format!("{id:?}"));
    let mut sources = Vec::new();
    for id in &ids {
        let (asset, first) = gpu.assets.get_mut(id).unwrap();
        *first = gpu.meshes.len() as u32;
        for (index, data) in asset.meshes.iter().enumerate() {
            gpu.meshes.push(GpuMesh { asset: *id, index: index as u32, data: data.clone() });
            sources.push((asset.clone(), index as u32));
        }
    }
    let loader = if sync_streaming.0 { Loader::Sync } else { Loader::threads() };
    let streaming = Streaming::new(sources, pool.slots(), loader);
    let pages = device.create_buffer(&BufferDescriptor {
        label: Some("facet_pages"),
        size: streaming.total_words().max(1) * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for (word, data) in streaming.root_uploads() {
        queue.write_buffer(&pages, word as u64 * 4, bytemuck::cast_slice(&data));
    }
    let mut info = Vec::new();
    let mut nodes: Vec<GpuSlot> = Vec::new();
    gpu.depth = 0;
    for (mesh, residency) in gpu.meshes.iter().zip(&streaming.meshes) {
        let data = &mesh.data;
        info.push(GpuMeshInfo {
            grid: data.position_precision,
            root_node: data.root_node,
            page_table: residency.page_table,
            group_bits: residency.group_bits,
            aabb_min: data.aabb_min,
            node_offset: (nodes.len() / 4) as u32,
            aabb_max: data.aabb_max,
            _pad: 0,
        });
        nodes.extend(data.nodes.iter().flatten());
        gpu.depth = gpu.depth.max(hierarchy_depth(data));
    }
    let storage = |label: &'static str, bytes: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some(label),
            contents: if bytes.is_empty() { &[0; 16] } else { bytes },
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        })
    };
    let page_count = streaming.page_count().max(1) as usize;
    gpu.buffers = Some(MeshBuffers {
        mesh_info: storage("facet_mesh_info", bytemuck::cast_slice(&info)),
        nodes: storage("facet_nodes", bytemuck::cast_slice(&nodes)),
        page_table: storage("facet_page_table", bytemuck::cast_slice(&streaming.page_table)),
        group_bits: storage("facet_group_bits", bytemuck::cast_slice(&streaming.group_bits)),
        zero_args: storage("facet_zero_args", bytemuck::cast_slice(&[0u32; ARGS_WORDS])),
        requests: storage("facet_page_requests", bytemuck::cast_slice(&vec![0u32; 1 + 3 * REQUEST_CAPACITY as usize])),
        page_usage: storage("facet_page_usage", bytemuck::cast_slice(&vec![0u32; page_count])),
        pages,
    });
    let triangles: u64 = gpu.meshes.iter().map(|m| m.data.source_triangles).sum();
    info!(
        "Facet: {} mesh in GPU, {:.1} M triangoli sorgente, {} pagine, pool {} slot ({} MiB), gerarchia profonda {}",
        gpu.meshes.len(),
        triangles as f64 / 1e6,
        streaming.page_count(),
        pool.slots(),
        pool.0,
        gpu.depth
    );
    gpu.streaming = Some(streaming);
}

/// Dimensione del pool delle pagine di streaming in MiB (`--facet-pool-mib`).
#[derive(Resource, Clone, Copy)]
pub(crate) struct PoolSize(pub u32);

impl PoolSize {
    fn slots(&self) -> u32 {
        (self.0 as u64 * 1024 * 1024 / PAGE_BYTES as u64) as u32
    }
}

/// Ritorni della GPU per lo streaming, in attesa di essere elaborati.
#[derive(Resource, Default)]
pub(crate) struct StreamingFeedback(Vec<Vec<u8>>);

/// Letture delle pagine nel thread del render (`--facet-sync-streaming`), per
/// confronto con quelle sui thread di I/O.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct SyncStreaming(pub bool);

/// Ogni frame: raccoglie le pagine lette dai thread di I/O, elabora l'ultimo
/// ritorno della GPU (richieste e uso delle pagine) facendo partire nuove
/// letture, installa le pagine pronte, aggiorna tabella e bit dei gruppi.
pub(crate) fn update_streaming(
    mut gpu: ResMut<FacetGpuMeshes>,
    mut feedback: ResMut<StreamingFeedback>,
    queue: Res<RenderQueue>,
) {
    let start = std::time::Instant::now();
    let gpu = &mut *gpu;
    let (Some(streaming), Some(buffers)) = (gpu.streaming.as_mut(), gpu.buffers.as_ref()) else {
        feedback.0.clear();
        return;
    };
    // Le richieste si azzerano a ogni frame; l'uso resta (è un timbro di frame).
    queue.write_buffer(&buffers.requests, 0, bytemuck::bytes_of(&0u32));
    let request_words = 1 + 3 * REQUEST_CAPACITY as usize;
    match feedback.0.pop() {
        Some(latest) if latest.len() >= request_words * 4 => {
            feedback.0.clear();
            let words: Vec<u32> = bytemuck::pod_collect_to_vec::<u8, u32>(&latest);
            let (requests, usage) = words.split_at(request_words);
            streaming.update(requests, usage);
        }
        _ => {
            feedback.0.clear();
            streaming.poll();
        }
    }
    for (word, data) in streaming.take_uploads() {
        queue.write_buffer(&buffers.pages, word as u64 * 4, bytemuck::cast_slice(&data));
    }
    if streaming.take_changed() {
        queue.write_buffer(&buffers.page_table, 0, bytemuck::cast_slice(&streaming.page_table));
        queue.write_buffer(&buffers.group_bits, 0, bytemuck::cast_slice(&streaming.group_bits));
    }
    streaming.worst_frame = streaming.worst_frame.max(start.elapsed());
}

// ---------------------------------------------------------------------------
// Viste.

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuInstance {
    pub world_from_local: [[f32; 4]; 4],
    pub local_from_world: [[f32; 4]; 4],
    pub mesh: u32,
    /// Materiale, distanza di scomparsa (bit di un f32), vento e ombra
    /// (vedi `bulk.rs`): le istanze normali usano solo il primo.
    pub _pad: [u32; 3],
}

/// `Occlusion` in `cull.wesl` (128 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuOcclusion {
    clip_from_world: [[f32; 4]; 4],
    viewport: [f32; 2],
    enabled: u32,
    pass_index: u32,
    levels: u32,
    frustum_planes: u32,
    /// Soglia del prefetch in pixel (0 = spento), vedi `cull.wesl`.
    prefetch_threshold: f32,
    /// 1: the projected error is the smaller of the ones from `lod_camera` and
    /// from `camera` (shadow views).
    lod_with_camera: u32,
    /// Position and scale the LOD is chosen with, see [`lod_camera`].
    lod_camera: [f32; 4],
    /// The main camera, like `lod_camera`: draw distance of the bulk
    /// instances, and the second LOD of the shadow views.
    camera: [f32; 4],
}

/// Piramide di profondità di una vista: due texture che si alternano (quella
/// del frame precedente e quella di questo frame).
struct Hzb {
    size: UVec2,
    levels: u32,
    full: [TextureView; 2],
    mips: [Vec<TextureView>; 2],
}

impl Hzb {
    fn new(device: &RenderDevice, viewport: UVec2) -> Self {
        let size = UVec2::new(viewport.x.div_ceil(2).max(1), viewport.y.div_ceil(2).max(1));
        let levels = 32 - size.x.max(size.y).leading_zeros();
        let make = |i: usize| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some(if i == 0 { "facet_hzb_0" } else { "facet_hzb_1" }),
                size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                mip_level_count: levels,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::R32Float,
                usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let full = texture.create_view(&TextureViewDescriptor::default());
            let mips = (0..levels)
                .map(|level| {
                    texture.create_view(&TextureViewDescriptor {
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        ..default()
                    })
                })
                .collect();
            (full, mips)
        };
        let (full0, mips0) = make(0);
        let (full1, mips1) = make(1);
        Self { size, levels, full: [full0, full1], mips: [mips0, mips1] }
    }

    fn level_size(&self, level: u32) -> UVec2 {
        UVec2::new((self.size.x >> level).max(1), (self.size.y >> level).max(1))
    }
}

/// Buffer di una vista che restano da un frame all'altro.
struct ViewBuffers {
    queue_a: Buffer,
    queue_b: Buffer,
    leaves: Buffer,
    visible: Buffer,
    /// Argomenti delle due passate di culling.
    args: [Buffer; 2],
    /// Copie di `args` usate come argomenti indiretti: lo stesso buffer non
    /// può essere storage e indiretto nella stessa dispatch.
    indirect: [Buffer; 2],
    occlusion: [Buffer; 2],
    post_instances: Buffer,
    post_slots: Buffer,
    post_clusters: Buffer,
    /// Gruppi del raster dei grafi Masked (`bins.wesl`), con la copia degli
    /// argomenti dei draw e gli indici dei cluster per gruppo.
    bins: Buffer,
    bin_indirect: Buffer,
    binned: Buffer,
    hzb: Option<Hzb>,
    /// Frame contati per questa vista: la parità sceglie la texture della piramide.
    frame: u64,
    /// Vista del frame precedente, con cui è stata costruita la piramide precedente.
    previous_clip_from_world: Option<Mat4>,
    /// Vista (senza jitter) del frame precedente per i motion vector: a
    /// differenza di quella sopra non si azzera quando cambia la piramide.
    motion_clip_from_world: Option<Mat4>,
}

impl ViewBuffers {
    fn new(device: &RenderDevice) -> Self {
        let buffer = |label: &'static str, size: u64, extra: BufferUsages| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | extra,
                mapped_at_creation: false,
            })
        };
        let args_bytes = ARGS_WORDS as u64 * 4;
        Self {
            queue_a: buffer("facet_node_queue_a", NODE_CAPACITY * 8, BufferUsages::empty()),
            queue_b: buffer("facet_node_queue_b", NODE_CAPACITY * 8, BufferUsages::empty()),
            leaves: buffer("facet_leaves", LEAF_CAPACITY * 16, BufferUsages::empty()),
            visible: buffer("facet_visible", VISIBLE_CAPACITY * 16, BufferUsages::empty()),
            args: [
                buffer("facet_args_1", args_bytes, BufferUsages::COPY_SRC),
                buffer("facet_args_2", args_bytes, BufferUsages::COPY_SRC),
            ],
            indirect: [
                buffer("facet_indirect_1", args_bytes, BufferUsages::INDIRECT),
                buffer("facet_indirect_2", args_bytes, BufferUsages::INDIRECT),
            ],
            occlusion: [
                buffer("facet_occlusion_1", size_of::<GpuOcclusion>() as u64, BufferUsages::empty()),
                buffer("facet_occlusion_2", size_of::<GpuOcclusion>() as u64, BufferUsages::empty()),
            ],
            post_instances: buffer("facet_post_instances", POST_CAPACITY * 4, BufferUsages::empty()),
            post_slots: buffer("facet_post_slots", POST_CAPACITY * 8, BufferUsages::empty()),
            post_clusters: buffer("facet_post_clusters", POST_CAPACITY * 16, BufferUsages::empty()),
            bins: buffer("facet_bins", BINS_WORDS * 4, BufferUsages::COPY_SRC),
            bin_indirect: buffer("facet_bin_indirect", BIN_DRAW_BYTES, BufferUsages::INDIRECT),
            binned: buffer("facet_binned", BINNED_CAPACITY * 4, BufferUsages::empty()),
            hzb: None,
            frame: 0,
            previous_clip_from_world: None,
            motion_clip_from_world: None,
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct FacetViewBufferCache(HashMap<Entity, ViewBuffers>);

#[derive(Component)]
pub(crate) struct FacetViewResources {
    /// Condiviso tra le viste: prima le istanze in blocco, poi quelle di ogni vista.
    instances: Buffer,
    /// `clip_from_local` del frame precedente per istanza (motion vector),
    /// dopo due voci per le istanze in blocco.
    previous_instances: Buffer,
    /// (prima, quante) delle istanze da esaminare: in blocco e della vista.
    ranges: [(u32, u32); 2],
    visbuffer: CachedTexture,
    overdraw: CachedTexture,
    dummy: CachedTexture,
    material_depth: CachedTexture,
    size: UVec2,
    format: TextureFormat,
    cpu_cut: bool,
    args: [Buffer; 2],
    indirect: [Buffer; 2],
    bins: Buffer,
    bin_indirect: Buffer,
    /// Texture della piramide: quella del frame precedente e quella di questo.
    hzb_previous: usize,
    hzb_levels: Vec<UVec2>,
}

impl FacetViewResources {
    fn hzb_current(&self) -> usize {
        1 - self.hzb_previous
    }
}

#[derive(Component)]
pub(crate) struct FacetViewBindGroups {
    raster: [BindGroup; 2],
    /// I gruppi del raster dei grafi Masked, per passata.
    bins: [BindGroup; 2],
    resolve: BindGroup,
    clear: BindGroup,
    cull: [BindGroup; 2],
    /// Costruzione della piramide di questo frame: livello 0 con e senza il
    /// visibility buffer (prima e dopo il resolve), poi un gruppo per livello.
    hzb_first: BindGroup,
    hzb_next: Vec<BindGroup>,
    /// Per `resolve_material`: come `resolve` più la depth della vista.
    deferred: BindGroup,
}

/// Argomenti iniziali di una passata: dispatch vuote con y = z = 1, draw da
/// [`RASTER_VERTICES`] vertici e nessuna istanza.
fn initial_args(cpu_count: Option<u32>) -> [u32; ARGS_WORDS] {
    let mut args = [0u32; ARGS_WORDS];
    let dispatches = (0..=MAX_LEVELS as usize)
        .map(|l| l * 4)
        .chain([ARGS_SOFTWARE, ARGS_POST_INSTANCES, ARGS_POST_SLOTS, ARGS_POST_CLUSTERS].map(|a| a as usize));
    for base in dispatches {
        args[base + 1] = 1;
        args[base + 2] = 1;
    }
    let draw = ARGS_DRAW as usize;
    args[draw] = RASTER_VERTICES;
    args[draw + 1] = cpu_count.unwrap_or(0);
    args
}

/// Risorse di vista; con `--facet-cpu-cut` anche il taglio scelto su CPU.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_views(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView, &ViewTarget, Option<&Msaa>, Option<&RenderLayers>)>,
    instances: Res<ExtractedInstances>,
    gpu: Res<FacetGpuMeshes>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut texture_cache: ResMut<TextureCache>,
    mut cache: ResMut<FacetViewBufferCache>,
    cpu_cut: Res<CpuCut>,
    no_occlusion: Res<NoOcclusion>,
    prefetch: Res<Prefetch>,
    mut stats: ResMut<FacetStats>,
    mut materials: ResMut<super::material::FacetMaterials>,
    extracted_materials: Res<super::material::ExtractedMaterials>,
    mut bulk: ResMut<super::bulk::BulkInstances>,
    time: Option<Res<Time>>,
) {
    let mut frame_stats = FacetStats::default();
    let mut gpu_instances = Vec::new();
    let mut previous_world = Vec::new();
    materials.clear();
    let time = time.map_or([0.0; 2], |t| [t.elapsed_secs_wrapped(), t.elapsed_secs_wrapped() - t.delta_secs()]);
    let dynamic = instances.0.len() as u32 * views.iter().len() as u32;
    bulk.prepare(dynamic, time, &gpu, &mut materials, &device, &queue);
    let mut base = bulk.len();
    let mut resolved = Vec::new();
    for instance in &instances.0 {
        let Some((_, first)) = gpu.assets.get(&instance.asset) else { continue };
        let mesh = first + instance.mesh;
        if mesh as usize >= gpu.meshes.len() {
            continue;
        }
        resolved.push((gpu_instances.len() as u32, mesh, instance.world_from_local, &instance.layers));
        previous_world.push(Mat4::from(instance.previous_world_from_local));
        gpu_instances.push(GpuInstance {
            world_from_local: Mat4::from(instance.world_from_local).to_cols_array_2d(),
            local_from_world: Mat4::from(instance.world_from_local.inverse()).to_cols_array_2d(),
            mesh,
            // Il primo riempitivo porta l'indice del materiale (`_pad0` negli
            // shader), l'ultimo (`flags`) il margine del World Position Offset.
            _pad: [materials.slot(instance.material), 0, extracted_materials.margin_flags(&instance.material)],
        });
    }
    let mut seen = Vec::new();
    for (entity, view, target, msaa, view_layers) in &views {
        // Solo le istanze che questa vista vede (RenderLayers), rinumerate.
        let view_layers = view_layers.cloned().unwrap_or_default();
        let mut view_instances = Vec::new();
        let mut view_resolved = Vec::new();
        let mut view_previous = Vec::new();
        for &(index, mesh, world_from_local, layers) in &resolved {
            if layers.intersects(&view_layers) {
                view_resolved.push((base + view_instances.len() as u32, mesh, world_from_local));
                view_instances.push(gpu_instances[index as usize]);
                view_previous.push(previous_world[index as usize]);
            }
        }
        let bulk_count = if view_layers.intersects(&RenderLayers::default()) && !bulk.is_empty() { bulk.len() } else { 0 };
        let nothing = view_resolved.is_empty() && bulk_count == 0;
        if msaa.is_some_and(|m| m.samples() > 1) || nothing || gpu.buffers.is_none() {
            commands.entity(entity).remove::<FacetViewResources>();
            continue;
        }
        seen.push(entity);
        let buffers = cache.0.entry(entity).or_insert_with(|| ViewBuffers::new(&device));
        let size = view.viewport.zw();

        let mut cpu_count = None;
        if cpu_cut.0 {
            let lod_scale = 0.5 * view.clip_from_view.y_axis.y * size.y as f32;
            let camera = view.world_from_view.translation();
            let mut visible: Vec<[u32; 4]> = Vec::new();
            for &(instance, mesh, world_from_local) in &view_resolved {
                let gpu_mesh = &gpu.meshes[mesh as usize];
                let (asset, _) = &gpu.assets[&gpu_mesh.asset];
                // Nello spazio della mesh: con scala uniforme le distanze e gli
                // errori scalano insieme e l'errore proiettato non cambia.
                let local = world_from_local.inverse().transform_point3(camera);
                let lod = LodView { position: local, lod_scale, near: 1e-3 };
                let Some(streaming) = gpu.streaming.as_ref() else { continue };
                let resident = streaming.resident(mesh as usize);
                // Le pagine residenti in memoria CPU per la traversata di riferimento.
                let words: Vec<Vec<u32>> = (0..gpu_mesh.data.pages.len() as u32)
                    .map(|p| {
                        if resident[p as usize] {
                            asset.page_words(gpu_mesh.index, p).map(|w| w.into_owned()).unwrap_or_default()
                        } else {
                            Vec::new()
                        }
                    })
                    .collect();
                let selection = residency::select(&gpu_mesh.data, |p| &words[p as usize], resident, &lod);
                for (page, cluster) in selection.clusters {
                    visible.push([instance, streaming.page_word(mesh as usize, page), cluster, 0]);
                }
            }
            visible.truncate(VISIBLE_CAPACITY as usize / 2);
            frame_stats.clusters += visible.len() as u64;
            cpu_count = Some(visible.len() as u32);
            // Il raster hardware legge dalla cima della lista, al contrario.
            visible.reverse();
            let offset = (VISIBLE_CAPACITY - visible.len() as u64) * 16;
            queue.write_buffer(&buffers.visible, offset, bytemuck::cast_slice(&visible));
        }
        queue.write_buffer(&buffers.args[0], 0, bytemuck::cast_slice(&initial_args(cpu_count)));
        queue.write_buffer(&buffers.args[1], 0, bytemuck::cast_slice(&initial_args(None)));
        frame_stats.views += 1;

        // Piramide: si ricrea se cambia la dimensione della vista.
        let wanted = UVec2::new(size.x.div_ceil(2).max(1), size.y.div_ceil(2).max(1));
        if buffers.hzb.as_ref().is_none_or(|h| h.size != wanted) {
            buffers.hzb = Some(Hzb::new(&device, size));
            buffers.previous_clip_from_world = None;
        }
        let hzb = buffers.hzb.as_ref().unwrap();
        let clip_from_world = view.clip_from_view * view.world_from_view.to_matrix().inverse();
        let lod_camera = lod_camera(view);
        let occlusion = |clip: Mat4, enabled: bool, pass_index: u32| GpuOcclusion {
            clip_from_world: clip.to_cols_array_2d(),
            viewport: size.as_vec2().to_array(),
            enabled: enabled as u32,
            pass_index,
            levels: hzb.levels,
            frustum_planes: 5,
            prefetch_threshold: prefetch.threshold(),
            lod_with_camera: 0,
            lod_camera,
            camera: lod_camera,
        };
        let enabled = !no_occlusion.0 && !cpu_cut.0;
        let first = match buffers.previous_clip_from_world {
            Some(previous) => occlusion(previous, enabled, 1),
            None => occlusion(clip_from_world, false, 1),
        };
        queue.write_buffer(&buffers.occlusion[0], 0, bytemuck::bytes_of(&first));
        queue.write_buffer(&buffers.occlusion[1], 0, bytemuck::bytes_of(&occlusion(clip_from_world, enabled, 2)));
        let hzb_previous = (buffers.frame % 2) as usize;
        let hzb_levels = (0..hzb.levels).map(|l| hzb.level_size(l)).collect();
        buffers.previous_clip_from_world = Some(clip_from_world);
        buffers.frame += 1;
        // Motion vector: clip del frame precedente per ogni istanza, dalla
        // vista e dalla trasformazione precedenti (senza jitter, come Bevy).
        let motion_clip = buffers.motion_clip_from_world.replace(clip_from_world).unwrap_or(clip_from_world);
        let mut previous_clip_from_local = Vec::with_capacity(view_previous.len() + 2);
        previous_clip_from_local.push(motion_clip.to_cols_array_2d());
        previous_clip_from_local.push([[base as f32, 0.0, 0.0, 0.0]; 4]);
        previous_clip_from_local.extend(view_previous.iter().map(|world| (motion_clip * *world).to_cols_array_2d()));
        let previous_instances = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_previous_instances"),
            contents: bytemuck::cast_slice(&previous_clip_from_local),
            usage: BufferUsages::STORAGE,
        });

        let Some(instances) = bulk.buffer().cloned() else { continue };
        queue.write_buffer(&instances, base as u64 * size_of::<GpuInstance>() as u64, bytemuck::cast_slice(&view_instances));
        let ranges = [(0, bulk_count), (base, view_instances.len() as u32)];
        base += view_instances.len() as u32;
        let mut texture = |label: &'static str, format, usage| {
            texture_cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: size.x.max(1), height: size.y.max(1), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                },
            )
        };
        let atomic = TextureUsages::STORAGE_ATOMIC | TextureUsages::STORAGE_BINDING;
        let visbuffer = texture("facet_visibility_buffer", TextureFormat::R64Uint, atomic);
        let overdraw = texture("facet_overdraw", TextureFormat::R32Uint, atomic);
        let dummy = texture("facet_raster_dummy", TextureFormat::R8Uint, TextureUsages::RENDER_ATTACHMENT);
        let material_depth = texture("facet_material_depth", MATERIAL_DEPTH_FORMAT, TextureUsages::RENDER_ATTACHMENT);
        commands.entity(entity).insert(FacetViewResources {
            instances,
            previous_instances,
            ranges,
            visbuffer,
            overdraw,
            dummy,
            material_depth,
            size,
            format: target.main_texture_format(),
            cpu_cut: cpu_cut.0,
            args: buffers.args.clone(),
            indirect: buffers.indirect.clone(),
            bins: buffers.bins.clone(),
            bin_indirect: buffers.bin_indirect.clone(),
            hzb_previous,
            hzb_levels,
        });
    }
    cache.0.retain(|e, _| seen.contains(e));
    *stats = frame_stats;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &FacetViewResources, &ViewDepthStencilTexture)>,
    gpu: Res<FacetGpuMeshes>,
    cache: Res<FacetViewBufferCache>,
    pipelines: Option<ResMut<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    device: Res<RenderDevice>,
) {
    let (Some(mut pipelines), Some(mesh), Some(view_binding)) =
        (pipelines, gpu.buffers.as_ref(), view_uniforms.uniforms.binding())
    else {
        return;
    };
    for (entity, resources, depth) in &views {
        let Some(buffers) = cache.0.get(&entity) else { continue };
        let Some(hzb) = buffers.hzb.as_ref() else { continue };
        pipelines.resolve_pipeline(&pipeline_cache, resources.format);
        let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
        // Passata 1: la "passata precedente" sono gli zeri; passata 2: la 1.
        let first_args = [&mesh.zero_args, &buffers.args[0]];
        let raster = [0, 1].map(|pass| {
            device.create_bind_group(
                "facet_raster",
                &layout(&pipelines.raster_layout),
                &BindGroupEntries::with_indices((
                    (0, mesh.pages.as_entire_binding()),
                    (1, buffers.visible.as_entire_binding()),
                    (2, resources.instances.as_entire_binding()),
                    (3, mesh.mesh_info.as_entire_binding()),
                    (4, &resources.visbuffer.default_view),
                    (5, view_binding.clone()),
                    (16, buffers.args[pass].as_entire_binding()),
                    (17, &resources.overdraw.default_view),
                    (20, first_args[pass].as_entire_binding()),
                    (33, buffers.bins.as_entire_binding()),
                    (34, buffers.binned.as_entire_binding()),
                )),
            )
        });
        let bins = [0, 1].map(|pass| {
            device.create_bind_group(
                "facet_bins",
                &layout(&pipelines.bins_layout),
                &BindGroupEntries::with_indices((
                    (1, buffers.visible.as_entire_binding()),
                    (2, resources.instances.as_entire_binding()),
                    (16, buffers.args[pass].as_entire_binding()),
                    (20, first_args[pass].as_entire_binding()),
                    (33, buffers.bins.as_entire_binding()),
                    (34, buffers.binned.as_entire_binding()),
                )),
            )
        });
        let resolve = device.create_bind_group(
            "facet_resolve",
            &layout(&pipelines.resolve_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, buffers.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (6, &resources.visbuffer.default_view),
                (18, &resources.overdraw.default_view),
                (20, buffers.args[0].as_entire_binding()),
                (29, resources.previous_instances.as_entire_binding()),
            )),
        );
        let clear = device.create_bind_group(
            "facet_clear",
            &layout(&pipelines.clear_layout),
            &BindGroupEntries::with_indices((
                (7, &resources.visbuffer.default_view),
                (19, &resources.overdraw.default_view),
            )),
        );
        let hzb_views = [&hzb.full[resources.hzb_previous], &hzb.full[resources.hzb_current()]];
        let cull = [0, 1].map(|pass| {
            device.create_bind_group(
                "facet_cull",
                &layout(&pipelines.cull_layout),
                &BindGroupEntries::with_indices((
                    (0, mesh.pages.as_entire_binding()),
                    (2, resources.instances.as_entire_binding()),
                    (3, mesh.mesh_info.as_entire_binding()),
                    (5, view_binding.clone()),
                    (8, mesh.nodes.as_entire_binding()),
                    (9, mesh.page_table.as_entire_binding()),
                    (10, mesh.group_bits.as_entire_binding()),
                    (11, buffers.queue_a.as_entire_binding()),
                    (12, buffers.queue_b.as_entire_binding()),
                    (13, buffers.leaves.as_entire_binding()),
                    (14, buffers.visible.as_entire_binding()),
                    (15, buffers.args[pass].as_entire_binding()),
                    (20, first_args[pass].as_entire_binding()),
                    (21, hzb_views[pass]),
                    (22, buffers.occlusion[pass].as_entire_binding()),
                    (23, buffers.post_instances.as_entire_binding()),
                    (24, buffers.post_slots.as_entire_binding()),
                    (25, buffers.post_clusters.as_entire_binding()),
                    (27, mesh.requests.as_entire_binding()),
                    (28, mesh.page_usage.as_entire_binding()),
                )),
            )
        });
        let deferred = device.create_bind_group(
            "facet_deferred",
            &layout(&pipelines.deferred_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, buffers.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (6, &resources.visbuffer.default_view),
                (26, &depth.attachment.texture.default_view),
            )),
        );
        let current = resources.hzb_current();
        let hzb_first = device.create_bind_group(
            "facet_hzb_first",
            &layout(&pipelines.hzb_first_layout),
            &BindGroupEntries::with_indices((
                (0, &depth.attachment.texture.default_view),
                (1, &resources.visbuffer.default_view),
                (3, &hzb.mips[current][0]),
            )),
        );
        let hzb_next = (1..hzb.levels as usize)
            .map(|level| {
                device.create_bind_group(
                    "facet_hzb_next",
                    &layout(&pipelines.hzb_next_layout),
                    &BindGroupEntries::with_indices((
                        (2, &hzb.mips[current][level - 1]),
                        (3, &hzb.mips[current][level]),
                    )),
                )
            })
            .collect();
        commands
            .entity(entity)
            .insert(FacetViewBindGroups { raster, bins, resolve, clear, cull, hzb_first, hzb_next, deferred });
    }
}

// ---------------------------------------------------------------------------
// Passate.

struct Pipelines<'a> {
    clear: &'a ComputePipeline,
    raster: &'a RenderPipeline,
    raster_software: &'a ComputePipeline,
    /// Color resolve for the view's format (`None` for the shadow views).
    resolve: Option<&'a RenderPipeline>,
    cull_instances: &'a ComputePipeline,
    cull_post_instances: &'a ComputePipeline,
    cull_nodes: &'a ComputePipeline,
    cull_post_slots: &'a ComputePipeline,
    cull_clusters: &'a ComputePipeline,
    cull_post_clusters: &'a ComputePipeline,
    cull_finish: &'a ComputePipeline,
    hzb_first: &'a ComputePipeline,
    hzb_next: &'a ComputePipeline,
    resolve_depth: &'a RenderPipeline,
    resolve_material: &'a RenderPipeline,
    material: [&'a RenderPipeline; 4],
    bin_count: &'a ComputePipeline,
    bin_offsets: &'a ComputePipeline,
    bin_scatter: &'a ComputePipeline,
}

impl<'a> Pipelines<'a> {
    fn get(pipelines: &FacetPipelines, cache: &'a PipelineCache, format: Option<TextureFormat>) -> Option<Self> {
        let compute = |id| cache.get_compute_pipeline(id);
        Some(Self {
            clear: compute(pipelines.clear)?,
            raster: cache.get_render_pipeline(pipelines.raster)?,
            raster_software: compute(pipelines.raster_software)?,
            resolve: match format {
                Some(format) => Some(cache.get_render_pipeline(*pipelines.resolve.get(&format)?)?),
                None => None,
            },
            cull_instances: compute(pipelines.cull_instances)?,
            cull_post_instances: compute(pipelines.cull_post_instances)?,
            cull_nodes: compute(pipelines.cull_nodes)?,
            cull_post_slots: compute(pipelines.cull_post_slots)?,
            cull_clusters: compute(pipelines.cull_clusters)?,
            cull_post_clusters: compute(pipelines.cull_post_clusters)?,
            cull_finish: compute(pipelines.cull_finish)?,
            hzb_first: compute(pipelines.hzb_first)?,
            hzb_next: compute(pipelines.hzb_next)?,
            resolve_depth: cache.get_render_pipeline(pipelines.resolve_depth)?,
            resolve_material: cache.get_render_pipeline(pipelines.resolve_material)?,
            material: [
                cache.get_render_pipeline(pipelines.material[0])?,
                cache.get_render_pipeline(pipelines.material[1])?,
                cache.get_render_pipeline(pipelines.material[2])?,
                cache.get_render_pipeline(pipelines.material[3])?,
            ],
            bin_count: compute(pipelines.bin_count)?,
            bin_offsets: compute(pipelines.bin_offsets)?,
            bin_scatter: compute(pipelines.bin_scatter)?,
        })
    }
}

/// Il culling di tutte le istanze di una vista.
fn cull_all_instances(ctx: &mut RenderContext, bind_group: &BindGroup, offset: u32, pipeline: &ComputePipeline, ranges: [(u32, u32); 2]) {
    for (first, count) in ranges {
        if count > 0 {
            cull_dispatch(ctx, bind_group, offset, pipeline, [first, count], |pass| {
                pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
            });
        }
    }
}

/// Una dispatch di culling con il suo bind group.
fn cull_dispatch(
    ctx: &mut RenderContext,
    bind_group: &BindGroup,
    view_offset: u32,
    pipeline: &ComputePipeline,
    immediates: [u32; 2],
    dispatch: impl FnOnce(&mut ComputePass),
) {
    let mut pass =
        ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("facet_cull"), timestamp_writes: None });
    pass.set_bind_group(0, bind_group, &[view_offset]);
    pass.set_pipeline(pipeline);
    pass.set_immediates(0, bytemuck::bytes_of(&immediates));
    dispatch(&mut pass);
}

#[allow(clippy::too_many_arguments)]
/// Facet per una vista. Con `DEFERRED` gira nel prepass e scrive il G-buffer
/// (solo viste con `DeferredPrepass`); senza, dopo la passata opaca con
/// l'ombreggiatura provvisoria (viste forward) o per le viste di debug.
pub(crate) fn main_pass<const DEFERRED: bool>(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        &FacetViewResources,
        &FacetViewBindGroups,
        Option<&ViewPrepassTextures>,
    )>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    gpu: Res<FacetGpuMeshes>,
    debug: Res<FacetDebugView>,
    raster_choice: Res<RasterChoice>,
    mut readbacks: ResMut<FacetReadbacks>,
    materials: Res<super::material::FacetMaterials>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, res, groups, prepass) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(p) = Pipelines::get(&pipelines, &pipeline_cache, Some(res.format)) else { return };
    let Some(alpha) = materials.alpha.as_ref() else { return };
    let offset = view_offset.offset;
    let gbuffer = prepass.and_then(|t| Some((t.deferred.as_ref()?, t.deferred_lighting_pass_id.as_ref()?, t)));
    if gbuffer.is_some() != DEFERRED {
        // Vista deferred, sistema dopo la passata opaca: solo le viste di debug,
        // disegnate sopra la luce con la profondità già scritta da Facet.
        if !DEFERRED && *debug != FacetDebugView::Shaded {
            resolve_color(&mut ctx, &p, camera, target, depth, groups, offset, debug.mode());
        }
        return;
    }
    let overdraw = (*debug == FacetDebugView::Overdraw) as u32;
    let bins = bin_draws(&materials, &pipeline_cache);
    let levels = gpu.depth.min(MAX_LEVELS);
    let sync = |ctx: &mut RenderContext, pass: usize| {
        ctx.command_encoder().copy_buffer_to_buffer(&res.args[pass], 0, &res.indirect[pass], 0, None);
    };

    ctx.command_encoder().push_debug_group("facet");
    // Tempo GPU di tutto Facet per il profiler (culling, raster, resolve, HZB).
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "facet");

    // Passata 1: culling con la piramide del frame precedente.
    if !res.cpu_cut {
        let g = &groups.cull[0];
        cull_all_instances(&mut ctx, g, offset, p.cull_instances, res.ranges);
        for level in 0..levels {
            sync(&mut ctx, 0);
            cull_dispatch(&mut ctx, g, offset, p.cull_nodes, [level, 0], |pass| {
                pass.dispatch_workgroups_indirect(&res.indirect[0], level as u64 * 16);
            });
        }
        sync(&mut ctx, 0);
        cull_dispatch(&mut ctx, g, offset, p.cull_clusters, [0, raster_choice.0], |pass| {
            pass.dispatch_workgroups_indirect(&res.indirect[0], ARGS_LEAVES as u64 * 4);
            pass.set_pipeline(p.cull_finish);
            pass.dispatch_workgroups(1, 1, 1);
        });
    }
    sync(&mut ctx, 0);
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_clear"), timestamp_writes: None });
        pass.set_pipeline(p.clear);
        pass.set_immediates(0, bytemuck::bytes_of(&res.size));
        pass.set_bind_group(0, &groups.clear, &[]);
        pass.dispatch_workgroups(res.size.x.div_ceil(16), res.size.y.div_ceil(16), 1);
    }
    raster(&mut ctx, &p, res, groups, alpha, &bins, offset, overdraw, 0);

    // Passata 2: piramide della profondità attuale (Bevy + passata 1), poi si
    // ritesta ciò che la passata 1 ha rimandato.
    if !res.cpu_cut {
        build_hzb(&mut ctx, &p, res, groups, true);
        let g = &groups.cull[1];
        cull_dispatch(&mut ctx, g, offset, p.cull_post_instances, [0, 0], |pass| {
            pass.dispatch_workgroups_indirect(&res.indirect[0], ARGS_POST_INSTANCES as u64 * 4);
            pass.set_pipeline(p.cull_post_slots);
            pass.dispatch_workgroups_indirect(&res.indirect[0], ARGS_POST_SLOTS as u64 * 4);
        });
        for level in 0..levels {
            sync(&mut ctx, 1);
            cull_dispatch(&mut ctx, g, offset, p.cull_nodes, [level, 0], |pass| {
                pass.dispatch_workgroups_indirect(&res.indirect[1], level as u64 * 16);
            });
        }
        sync(&mut ctx, 1);
        cull_dispatch(&mut ctx, g, offset, p.cull_clusters, [0, raster_choice.0], |pass| {
            pass.dispatch_workgroups_indirect(&res.indirect[1], ARGS_LEAVES as u64 * 4);
            pass.set_pipeline(p.cull_post_clusters);
            pass.dispatch_workgroups_indirect(&res.indirect[0], ARGS_POST_CLUSTERS as u64 * 4);
            pass.set_pipeline(p.cull_finish);
            pass.dispatch_workgroups(1, 1, 1);
        });
        sync(&mut ctx, 1);
        raster(&mut ctx, &p, res, groups, alpha, &bins, offset, overdraw, 1);
    }

    match gbuffer {
        None => resolve_color(&mut ctx, &p, camera, target, depth, groups, offset, debug.mode()),
        Some((deferred, lighting_pass_id, prepass)) => {
            resolve_gbuffer(
                &mut ctx,
                &p,
                &pipeline_cache,
                camera,
                depth,
                res,
                groups,
                offset,
                &materials,
                deferred,
                lighting_pass_id,
                prepass,
            );
            // Bevy copia la depth della vista in quella del prepass dopo il suo
            // prepass deferred: la luce deferred legge quella, quindi la
            // ricopiamo con dentro Facet.
            if let Some(prepass_depth) = &prepass.depth {
                ctx.command_encoder().copy_texture_to_texture(
                    depth.texture().as_image_copy(),
                    prepass_depth.texture.texture.as_image_copy(),
                    prepass.size,
                );
            }
        }
    }

    // Piramide per il frame dopo, dalla profondità finale.
    if !res.cpu_cut {
        build_hzb(&mut ctx, &p, res, groups, false);
    }
    if !readbacks.copied {
        readbacks.copied = true;
        if let Some(ring) = readbacks.ring.as_mut() {
            ring.copy(&mut ctx, |ctx, destination| {
                let encoder = ctx.command_encoder();
                encoder.copy_buffer_to_buffer(&res.args[0], 0, destination, 0, Some(ARGS_BYTES));
                encoder.copy_buffer_to_buffer(&res.args[1], 0, destination, ARGS_BYTES, Some(ARGS_BYTES));
            });
        }
        if let (Some((ring, _)), Some(buffers)) = (readbacks.streaming.as_mut(), gpu.buffers.as_ref()) {
            ring.copy(&mut ctx, |ctx, destination| {
                let encoder = ctx.command_encoder();
                let request_bytes = (1 + 3 * REQUEST_CAPACITY as u64) * 4;
                encoder.copy_buffer_to_buffer(&buffers.requests, 0, destination, 0, Some(request_bytes));
                encoder.copy_buffer_to_buffer(&buffers.page_usage, 0, destination, request_bytes, None);
            });
        }
    }
    span.end(ctx.command_encoder());
    ctx.command_encoder().pop_debug_group();
}

/// I bordi dei triangoli di Facet, per le viste in Wireframe: ridisegna dal
/// visibility buffer i pixel dove Facet è davanti.
pub(crate) fn wireframe_pass(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        &FacetViewResources,
        &FacetViewBindGroups,
        &ViewStyle,
    )>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, res, groups, style) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    if *style == ViewStyle::Wireframe
        && let Some(p) = Pipelines::get(&pipelines, &pipeline_cache, Some(res.format))
    {
        resolve_color(&mut ctx, &p, camera, target, depth, groups, view_offset.offset, MODE_WIREFRAME);
    }
}

/// Un gruppo del raster dei grafi Masked pronto da disegnare.
struct BinDraw<'a> {
    /// Il gruppo, come `raster_bin` nei materiali.
    bin: u32,
    /// Vista, ombre prospettiche, ombre ortografiche.
    pipelines: [&'a RenderPipeline; 3],
    /// Il gruppo 1 del grafo.
    bind_group: &'a BindGroup,
}

fn bin_draws<'a>(materials: &'a super::material::FacetMaterials, cache: &'a PipelineCache) -> Vec<BinDraw<'a>> {
    materials
        .bins
        .iter()
        .enumerate()
        .filter_map(|(i, bin)| {
            let bind_group = &materials.draws.get(bin.slot)?.graph.as_ref()?.bind_group;
            let [view, perspective, orthographic] = bin.pipelines.map(|id| cache.get_render_pipeline(id));
            Some(BinDraw { bin: i as u32 + 1, pipelines: [view?, perspective?, orthographic?], bind_group })
        })
        .collect()
}

/// Raggruppa i cluster dei grafi Masked appena scelti dal culling
/// (`bins.wesl`) e copia gli argomenti dei loro draw.
fn bin_clusters(ctx: &mut RenderContext, p: &Pipelines, bins: &Buffer, bin_indirect: &Buffer, group: &BindGroup, alpha: &BindGroup) {
    let encoder = ctx.command_encoder();
    encoder.clear_buffer(bins, 0, None);
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("facet_bins"), timestamp_writes: None });
        pass.set_bind_group(0, group, &[]);
        pass.set_bind_group(1, alpha, &[]);
        pass.set_pipeline(p.bin_count);
        pass.dispatch_workgroups(BIN_WORKGROUPS, 1, 1);
        pass.set_pipeline(p.bin_offsets);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(p.bin_scatter);
        pass.dispatch_workgroups(BIN_WORKGROUPS, 1, 1);
    }
    encoder.copy_buffer_to_buffer(bins, 0, bin_indirect, 0, Some(BIN_DRAW_BYTES));
}

/// Raster software e hardware dei cluster della passata `pass`, poi i gruppi
/// dei grafi Masked con le loro pipeline.
#[allow(clippy::too_many_arguments)]
fn raster(
    ctx: &mut RenderContext,
    p: &Pipelines,
    res: &FacetViewResources,
    groups: &FacetViewBindGroups,
    alpha: &BindGroup,
    bins: &[BinDraw],
    view_offset: u32,
    overdraw: u32,
    pass_index: usize,
) {
    let bind_group = &groups.raster[pass_index];
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_raster_software"), timestamp_writes: None });
        pass.set_pipeline(p.raster_software);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, overdraw]));
        pass.set_bind_group(0, bind_group, &[view_offset]);
        pass.set_bind_group(1, alpha, &[]);
        pass.dispatch_workgroups_indirect(&res.indirect[pass_index], ARGS_SOFTWARE as u64 * 4);
    }
    if !bins.is_empty() {
        bin_clusters(ctx, p, &res.bins, &res.bin_indirect, &groups.bins[pass_index], alpha);
    }
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("facet_raster_hardware"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: &res.dummy.default_view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Discard },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_render_pipeline(p.raster);
    pass.set_immediates(0, bytemuck::bytes_of(&[0u32, overdraw]));
    pass.set_bind_group(0, bind_group, &[view_offset]);
    pass.set_bind_group(1, alpha, &[]);
    pass.draw_indirect(&res.indirect[pass_index], ARGS_DRAW as u64 * 4);
    for draw in bins {
        pass.set_render_pipeline(draw.pipelines[0]);
        pass.set_immediates(0, bytemuck::bytes_of(&[draw.bin, overdraw]));
        pass.set_bind_group(1, draw.bind_group, &[]);
        pass.draw_indirect(&res.bin_indirect, draw.bin as u64 * 16);
    }
}

/// Piramide di questo frame dalla profondità della vista (e, a metà frame,
/// dal visibility buffer della passata 1).
fn build_hzb(
    ctx: &mut RenderContext,
    p: &Pipelines,
    res: &FacetViewResources,
    groups: &FacetViewBindGroups,
    with_visbuffer: bool,
) {
    let mut pass = ctx
        .command_encoder()
        .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_hzb"), timestamp_writes: None });
    let level0 = res.hzb_levels[0];
    pass.set_pipeline(p.hzb_first);
    pass.set_immediates(0, bytemuck::cast_slice(&[res.size.x, res.size.y, with_visbuffer as u32, 0]));
    pass.set_bind_group(0, &groups.hzb_first, &[]);
    pass.dispatch_workgroups(level0.x.div_ceil(8), level0.y.div_ceil(8), 1);
    pass.set_pipeline(p.hzb_next);
    for (level, group) in groups.hzb_next.iter().enumerate() {
        let size = res.hzb_levels[level + 1];
        pass.set_immediates(0, bytemuck::cast_slice(&[size.x, size.y, 0u32, 0]));
        pass.set_bind_group(0, group, &[]);
        pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), 1);
    }
}

/// The depth pyramid reads the depth of the camera: it must be a texture that
/// shaders can read too. An observer, so it holds from the first frame of a
/// camera born in any schedule (those of a probe bake are born in `PostUpdate`).
pub(crate) fn depth_texture_binding(insert: On<Insert<Camera3d>>, mut cameras: Query<&mut Camera3d>) {
    if let Ok(mut camera) = cameras.get_mut(insert.entity) {
        let usages = TextureUsages::from(camera.depth_texture_usages) | TextureUsages::TEXTURE_BINDING;
        camera.depth_texture_usages = usages.into();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn layout_degli_argomenti() {
        assert_eq!(super::ARGS_LEAVES, super::MAX_LEVELS * 4);
        assert!(super::ARGS_WORDS as u32 >= super::ARGS_POST_CLUSTERS + 4);
        assert_eq!(size_of::<super::GpuMeshInfo>(), 48);
        assert_eq!(size_of::<super::GpuInstance>(), 144);
        assert_eq!(size_of::<super::GpuOcclusion>(), 128);
        assert!(super::ARGS_WORDS as u32 > super::ARGS_TRIANGLES);
    }

    #[test]
    fn shadow_systems_have_compatible_access() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::prepare_shadow_bind_groups).initialize(&mut World::new());
        IntoSystem::into_system(super::shadow_pass).initialize(&mut World::new());
        IntoSystem::into_system(super::shared_shadow_pass).initialize(&mut World::new());
        IntoSystem::into_system(super::prepare_readbacks).initialize(&mut World::new());
        IntoSystem::into_system(super::read_counters).initialize(&mut World::new());
    }

    #[test]
    fn shadow_counters_drop_trailing_empty_views() {
        let mut words = vec![0u32; super::ARGS_WORDS * 3];
        words[super::ARGS_DRAW as usize + 1] = 5;
        words[super::ARGS_WORDS + super::ARGS_SOFTWARE as usize + 3] = 7;
        words[super::ARGS_WORDS + super::ARGS_TRIANGLES as usize] = 900;
        let counters = super::FacetShadowCounters::from_stats(&words);
        assert_eq!(counters.views, vec![[5, 0, 0], [0, 7, 900]]);
        assert_eq!(counters.totals(), [5, 7, 900]);
    }
}

// ---------------------------------------------------------------------------
// Contatori letti dalla GPU.

/// Contatori GPU dell'ultimo frame letto (della prima vista con Facet).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FacetCounters {
    /// Cluster al raster software e hardware, per passata.
    pub software: [u32; 2],
    pub hardware: [u32; 2],
    /// Triangles of the chosen clusters, per pass.
    pub triangles: [u32; 2],
    /// Foglie della gerarchia esaminate, per passata.
    pub leaves: [u32; 2],
    /// Rimandati dalla passata 1 perché nascosti nella piramide precedente.
    pub post_instances: u32,
    pub post_slots: u32,
    pub post_clusters: u32,
    /// Sfioramenti delle code: nodi, foglie, visibili, liste post.
    pub overflow: [u32; 4],
}

impl FacetCounters {
    fn from_args(first: &[u32], second: &[u32]) -> Self {
        let at = |args: &[u32], i: u32| args[i as usize];
        let overflow = |i: u32| at(first, 136 + i) + at(second, 136 + i);
        Self {
            software: [at(first, ARGS_SOFTWARE + 3), at(second, ARGS_SOFTWARE + 3)],
            hardware: [at(first, ARGS_DRAW + 1), at(second, ARGS_DRAW + 1)],
            triangles: [at(first, ARGS_TRIANGLES), at(second, ARGS_TRIANGLES)],
            leaves: [at(first, ARGS_LEAVES + 3), at(second, ARGS_LEAVES + 3)],
            post_instances: at(first, ARGS_POST_INSTANCES + 3),
            post_slots: at(first, ARGS_POST_SLOTS + 3),
            post_clusters: at(first, ARGS_POST_CLUSTERS + 3),
            overflow: [overflow(0), overflow(1), overflow(2), overflow(3)],
        }
    }

    pub fn clusters(&self) -> u32 {
        self.software.iter().chain(&self.hardware).sum()
    }

    pub fn total_triangles(&self) -> u32 {
        self.triangles.iter().sum()
    }
}

#[derive(Resource, Default)]
pub(crate) struct FacetReadbacks {
    ring: Option<super::readback::ReadbackRing>,
    /// Richieste e uso delle pagine per lo streaming, e la loro dimensione in byte.
    streaming: Option<(super::readback::ReadbackRing, u64)>,
    /// Una copia per frame basta (le richieste sono comuni a tutte le viste).
    copied: bool,
    /// Counters of the light views (only with `--facet-stats`), copied once per frame.
    shadows: Option<super::readback::ReadbackRing>,
    shadow_copied: bool,
}

const ARGS_BYTES: u64 = ARGS_WORDS as u64 * 4;

pub(crate) fn prepare_readbacks(
    mut readbacks: ResMut<FacetReadbacks>,
    device: Res<RenderDevice>,
    gpu: Res<FacetGpuMeshes>,
    log: Res<super::plugin::LogCounters>,
) {
    readbacks.copied = false;
    readbacks.shadow_copied = false;
    if log.0 && readbacks.shadows.is_none() {
        let size = MAX_SHADOW_STATS * ARGS_BYTES;
        readbacks.shadows = Some(super::readback::ReadbackRing::new(&device, "facet_shadow_readback", size, 3));
    }
    if let Some(streaming) = gpu.streaming.as_ref() {
        let bytes = (1 + 3 * REQUEST_CAPACITY as u64 + streaming.page_count().max(1) as u64) * 4;
        if readbacks.streaming.as_ref().is_none_or(|(_, size)| *size != bytes) {
            let ring = super::readback::ReadbackRing::new(&device, "facet_streaming_readback", bytes, 3);
            readbacks.streaming = Some((ring, bytes));
        }
    }
    if readbacks.ring.is_none() {
        readbacks.ring = Some(super::readback::ReadbackRing::new(&device, "facet_counters_readback", ARGS_BYTES * 2, 3));
    }
}

/// Dopo l'invio del frame: avvia le letture e raccoglie quelle arrivate.
pub(crate) fn read_counters(
    mut readbacks: ResMut<FacetReadbacks>,
    device: Res<RenderDevice>,
    mut counters: ResMut<FacetCounters>,
    mut shadow_counters: ResMut<FacetShadowCounters>,
    log: Res<super::plugin::LogCounters>,
    mut feedback: ResMut<StreamingFeedback>,
    mut gpu: ResMut<FacetGpuMeshes>,
    frame_stats: Res<FacetStats>,
    cache: Res<FacetViewBufferCache>,
    mut last_log: Local<Option<std::time::Instant>>,
) {
    if let Some((ring, _)) = readbacks.streaming.as_mut() {
        feedback.0.extend(ring.poll(&device));
    }
    if let Some(ring) = readbacks.shadows.as_mut() {
        for bytes in ring.poll(&device) {
            *shadow_counters = FacetShadowCounters::from_stats(&bytemuck::pod_collect_to_vec::<u8, u32>(&bytes));
        }
    }
    let Some(ring) = readbacks.ring.as_mut() else { return };
    for bytes in ring.poll(&device) {
        let words: Vec<u32> = bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        *counters = FacetCounters::from_args(&words[..ARGS_WORDS], &words[ARGS_WORDS..]);
    }
    if log.0 && last_log.is_none_or(|t| t.elapsed().as_secs_f32() > 2.0) {
        *last_log = Some(std::time::Instant::now());
        let c = *counters;
        info!(
            "Facet: clusters sw {}+{} hw {}+{} (pass 1+2), triangles {}, leaves {}+{}, retested in pass 2: instances {} slots {} clusters {}, overflows {:?}",
            c.software[0],
            c.software[1],
            c.hardware[0],
            c.hardware[1],
            c.total_triangles(),
            c.leaves[0],
            c.leaves[1],
            c.post_instances,
            c.post_slots,
            c.post_clusters,
            c.overflow
        );
        info!("Facet: {} views, {} with view buffers", frame_stats.views, cache.0.len());
        let [hardware, software, triangles] = shadow_counters.totals();
        info!(
            "Facet shadows: {} light views, clusters sw {} hw {}, triangles {}; per view (sw/hw/triangles): {}",
            shadow_counters.views.len(),
            software,
            hardware,
            triangles,
            shadow_counters.views.iter().map(|v| format!("{}/{}/{}", v[1], v[0], v[2])).collect::<Vec<_>>().join(" ")
        );
        if let Some(streaming) = gpu.streaming.as_mut() {
            let s = streaming.stats;
            let worst = std::mem::take(&mut streaming.worst_frame);
            info!(
                "Facet streaming: pool {}/{} slot, richieste {}, installate {}, liberate {}, senza posto {}, in lettura {}, prefetch {}/{}, peggior frame {:.2} ms, mancate in totale {}",
                s.resident_slots,
                s.pool_slots,
                s.requested,
                s.installed,
                s.evicted,
                s.starved,
                s.loading,
                s.prefetched,
                s.prefetch_requested,
                worst.as_secs_f64() * 1000.0,
                streaming.missed_total
            );
        }
    }
}

/// La passata di un materiale nel G-buffer: triangolo a schermo intero alla
/// profondità del materiale (`material_vertex`), test Equal, il fragment
/// `entry` di `fragment_shader`. `variant`: bit 0 normal prepass, bit 1
/// motion vector.
fn material_pipeline(
    resolve_layout: &BindGroupLayoutDescriptor,
    material_layout: &BindGroupLayoutDescriptor,
    vertex_shader: &Handle<Shader>,
    fragment_shader: &Handle<Shader>,
    entry: &'static str,
    variant: usize,
) -> RenderPipelineDescriptor {
    let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
    RenderPipelineDescriptor {
        label: Some("facet_material".into()),
        layout: vec![resolve_layout.clone(), material_layout.clone()],
        immediate_size: 8,
        vertex: VertexState { shader: vertex_shader.clone(), entry_point: Some("material_vertex".into()), ..default() },
        depth_stencil: Some(DepthStencilState {
            format: MATERIAL_DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::Equal),
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        fragment: Some(FragmentState {
            shader: fragment_shader.clone(),
            entry_point: Some(entry.into()),
            // Come il prepass di Bevy: G-buffer, id della passata di luce,
            // normale e motion vector se la vista li chiede.
            targets: vec![
                target(DEFERRED_PREPASS_FORMAT),
                target(DEFERRED_LIGHTING_PASS_ID_FORMAT),
                if variant & 1 != 0 { target(NORMAL_PREPASS_FORMAT) } else { None },
                if variant & 2 != 0 { target(MOTION_VECTOR_PREPASS_FORMAT) } else { None },
            ],
            ..default()
        }),
        ..default()
    }
}

impl FacetPipelines {
    pub(crate) fn material_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.material_layout
    }

    pub(crate) fn graph_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.graph_layout
    }

    /// Le pipeline della passata dei materiali per lo shader di un grafo
    /// (`facet/graph.rs`), una per variante del G-buffer.
    pub(crate) fn queue_graph(&self, cache: &PipelineCache, graph_shader: Handle<Shader>) -> [CachedRenderPipelineId; 4] {
        [0usize, 1, 2, 3].map(|variant| {
            cache.queue_render_pipeline(material_pipeline(
                &self.resolve_layout,
                &self.graph_layout,
                &self.shader,
                &graph_shader,
                "graph_fragment",
                variant,
            ))
        })
    }

    /// Le pipeline del raster per lo shader di un grafo Masked: vista, ombre
    /// prospettiche e ortografiche (come [`Self::raster`] e [`Self::shadow`],
    /// con il gruppo 1 del grafo al posto di quello dell'alpha mask).
    pub(crate) fn queue_graph_raster(&self, cache: &PipelineCache, graph_shader: Handle<Shader>) -> [CachedRenderPipelineId; 3] {
        let layout = vec![self.raster_layout.clone(), self.graph_layout.clone()];
        let vertex =
            VertexState { shader: graph_shader.clone(), entry_point: Some("graph_raster_vertex".into()), ..default() };
        let raster = cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("facet_graph_raster".into()),
            layout: layout.clone(),
            immediate_size: 8,
            vertex: vertex.clone(),
            fragment: Some(FragmentState {
                shader: graph_shader.clone(),
                entry_point: Some("graph_raster_fragment".into()),
                targets: vec![Some(ColorTargetState {
                    format: TextureFormat::R8Uint,
                    blend: None,
                    write_mask: ColorWrites::empty(),
                })],
                ..default()
            }),
            ..default()
        });
        let [perspective, orthographic] = [false, true].map(|unclipped| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("facet_graph_shadow".into()),
                layout: layout.clone(),
                immediate_size: 8,
                vertex: vertex.clone(),
                primitive: PrimitiveState { unclipped_depth: unclipped, ..default() },
                depth_stencil: Some(shadow_depth_state()),
                fragment: Some(FragmentState {
                    shader: graph_shader.clone(),
                    entry_point: Some("graph_shadow_fragment".into()),
                    targets: vec![],
                    ..default()
                }),
                ..default()
            })
        });
        [raster, perspective, orthographic]
    }

    pub(crate) fn alpha_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.alpha_layout
    }
}

/// Resolve a colori (viste forward e viste di debug): profondità e colore di
/// Facet nella vista dove vince.
#[allow(clippy::too_many_arguments)]
fn resolve_color(
    ctx: &mut RenderContext,
    p: &Pipelines,
    camera: &ExtractedCamera,
    target: &ViewTarget,
    depth: &ViewDepthStencilTexture,
    groups: &FacetViewBindGroups,
    view_offset: u32,
    mode: u32,
) {
    let Some(resolve) = p.resolve else { return };
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("facet_resolve"),
        color_attachments: &[Some(target.get_color_attachment())],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = camera.viewport.as_ref() {
        pass.set_camera_viewport(viewport);
    }
    pass.set_render_pipeline(resolve);
    pass.set_immediates(0, bytemuck::bytes_of(&[mode, 0u32]));
    pass.set_bind_group(0, &groups.resolve, &[view_offset]);
    pass.draw(0..3, 0..1);
}

/// G-buffer deferred: profondità di Facet nella vista, indice del materiale
/// per pixel, poi una passata per materiale che scrive il G-buffer di Bevy.
#[allow(clippy::too_many_arguments)]
fn resolve_gbuffer(
    ctx: &mut RenderContext,
    p: &Pipelines,
    cache: &PipelineCache,
    camera: &ExtractedCamera,
    depth: &ViewDepthStencilTexture,
    res: &FacetViewResources,
    groups: &FacetViewBindGroups,
    view_offset: u32,
    materials: &super::material::FacetMaterials,
    deferred: &bevy::render::texture::ColorAttachment,
    lighting_pass_id: &bevy::render::texture::ColorAttachment,
    prepass: &ViewPrepassTextures,
) {
    let viewport = camera.viewport.as_ref();
    {
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("facet_resolve_depth"),
            color_attachments: &[],
            depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(viewport) = viewport {
            pass.set_camera_viewport(viewport);
        }
        pass.set_render_pipeline(p.resolve_depth);
        pass.set_bind_group(0, &groups.resolve, &[view_offset]);
        pass.draw(0..3, 0..1);
    }
    {
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("facet_resolve_material"),
            color_attachments: &[],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &res.material_depth.default_view,
                depth_ops: Some(Operations { load: LoadOp::Clear(0.0), store: StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(viewport) = viewport {
            pass.set_camera_viewport(viewport);
        }
        pass.set_render_pipeline(p.resolve_material);
        pass.set_bind_group(0, &groups.deferred, &[view_offset]);
        pass.draw(0..3, 0..1);
    }
    // Normale e motion vector del prepass, se la vista li ha: servono a
    // TAA, SSAO e agli altri effetti che li leggono anche sui pixel di Facet.
    let normal = prepass.normal.as_ref().map(|t| t.get_attachment());
    let motion = prepass.motion_vectors.as_ref().map(|t| t.get_attachment());
    let variant = normal.is_some() as usize | (motion.is_some() as usize) << 1;
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("facet_materials"),
        color_attachments: &[Some(deferred.get_attachment()), Some(lighting_pass_id.get_attachment()), normal, motion],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &res.material_depth.default_view,
            depth_ops: Some(Operations { load: LoadOp::Load, store: StoreOp::Discard }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = viewport {
        pass.set_camera_viewport(viewport);
    }
    pass.set_bind_group(0, &groups.resolve, &[view_offset]);
    for (index, draw) in materials.draws.iter().enumerate() {
        // Un grafo con la sua pipeline; finché non è pronta, il materiale di ripiego.
        let graph = draw.graph.as_ref().and_then(|g| Some((cache.get_render_pipeline(g.pipelines[variant])?, g)));
        match graph {
            Some((pipeline, g)) => {
                pass.set_render_pipeline(pipeline);
                pass.set_immediates(0, bytemuck::bytes_of(&[index as u32, g.flags]));
                pass.set_bind_group(1, &g.bind_group, &[]);
            }
            None => {
                pass.set_render_pipeline(p.material[variant]);
                pass.set_immediates(0, bytemuck::bytes_of(&[index as u32, 0u32]));
                pass.set_bind_group(1, &draw.bind_group, &[]);
            }
        }
        pass.draw(0..3, 0..1);
    }
}

/// Posizione della camera e scala del LOD (`0.5 · P[1][1] · altezza`).
fn lod_camera(view: &ExtractedView) -> [f32; 4] {
    let camera = view.world_from_view.translation();
    let lod_scale = 0.5 * view.clip_from_view.y_axis.y * view.viewport.w as f32;
    // Ortografica: scala negativa, gli shader non dividono per la distanza.
    let orthographic = view.clip_from_view.w_axis.w == 1.0;
    [camera.x, camera.y, camera.z, if orthographic { -lod_scale } else { lod_scale }]
}

// ---------------------------------------------------------------------------
// Shadows: Facet in the lights' shadow maps (M9).
//
// For every light view: culling with the light's frustum (without the near
// plane: what is behind it still casts) and the light view's own LOD: the
// error is projected with its projection, in texels of its shadow map, and
// with the main camera, in pixels; the smaller one wins. A cascade with big
// texels takes coarser clusters than one with small texels, and no light view
// goes finer than the camera needs. No occlusion. By default every cluster
// goes to the hardware raster (depth only). With `--facet-shadow-raster auto`
// small clusters go to the software raster, which writes the depth into an
// R32 texture, merged into the shadow map by a fullscreen pass: measured, it
// was slower than the hardware alone (the merge pass costs more than it
// saves). The light views are done one after another, so they share one set
// of buffers; the initial arguments are copied again before each light.

/// Shadow options (`--facet-shadow-camera-lod`, `--facet-shadow-raster
/// auto|sw|hw`, `--facet-shadow-texel-error`).
#[derive(Resource, Clone, Copy)]
pub(crate) struct ShadowOptions {
    /// LOD of the main camera instead of the light view's (the behaviour before
    /// shadows had their own LOD).
    pub camera_lod: bool,
    /// As [`RasterChoice`]: 0 automatic, 1 software only (where possible), 2
    /// hardware only (the default).
    pub raster: u32,
    /// Largest error allowed in a shadow map, in its texels
    /// (`--facet-shadow-texel-error`).
    pub texel_error: f32,
}

impl Default for ShadowOptions {
    fn default() -> Self {
        Self { camera_lod: false, raster: 2, texel_error: DEFAULT_SHADOW_TEXEL_ERROR }
    }
}

/// Default of [`ShadowOptions::texel_error`].
pub(crate) const DEFAULT_SHADOW_TEXEL_ERROR: f32 = 0.5;

/// LOD of a light view: as [`lod_camera`], with the scale divided by the
/// error allowed in texels.
fn lod_light(view: &ExtractedView, texel_error: f32) -> [f32; 4] {
    let mut lod = lod_camera(view);
    lod[3] /= texel_error.max(1e-3);
    lod
}

/// `RASTER_SHADOW_DEPTH` in `facet.wesl`: the software raster writes only the
/// depth, into the texture of the shadows.
const RASTER_SHADOW_DEPTH: u32 = 2;

/// Light views of the first camera whose counters are read back (`--facet-stats`).
const MAX_SHADOW_STATS: u64 = 32;

#[derive(Resource)]
pub(crate) struct FacetShadowBuffers {
    buffers: ViewBuffers,
    initial_args: Buffer,
    /// Piramide finta: le ombre non usano l'occlusione ma il layout la vuole.
    dummy_hzb: TextureView,
    /// Liste post finte: senza occlusione non si scrivono mai.
    dummy_post: Buffer,
    /// Depth of the software raster (R32, bits of a float), as large as the
    /// largest light view. Always zero between two light views: the resolve
    /// clears what it copies.
    depth: Option<(UVec2, TextureView)>,
    /// The arguments of each light view after its culling, for the counters.
    stats: Buffer,
}

impl FacetShadowBuffers {
    fn new(device: &RenderDevice) -> Self {
        let dummy = device.create_texture(&TextureDescriptor {
            label: Some("facet_shadow_dummy_hzb"),
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Float,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Self {
            buffers: ViewBuffers::new(device),
            initial_args: device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("facet_shadow_initial_args"),
                contents: bytemuck::cast_slice(&initial_args(None)),
                usage: BufferUsages::COPY_SRC,
            }),
            dummy_hzb: dummy.create_view(&TextureViewDescriptor::default()),
            dummy_post: device.create_buffer(&BufferDescriptor {
                label: Some("facet_shadow_dummy_post"),
                size: 16,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            }),
            depth: None,
            stats: device.create_buffer(&BufferDescriptor {
                label: Some("facet_shadow_stats"),
                size: MAX_SHADOW_STATS * ARGS_BYTES,
                usage: BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    /// The software raster's depth texture, grown to hold `size`.
    fn ensure_depth(&mut self, device: &RenderDevice, size: UVec2) {
        if self.depth.as_ref().is_some_and(|(have, _)| have.cmpge(size).all()) {
            return;
        }
        let size = self.depth.as_ref().map_or(size, |(have, _)| have.max(size)).max(UVec2::ONE);
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("facet_shadow_depth"),
            size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R32Uint,
            usage: TextureUsages::STORAGE_BINDING | TextureUsages::STORAGE_ATOMIC,
            view_formats: &[],
        });
        self.depth = Some((size, texture.create_view(&TextureViewDescriptor::default())));
    }
}

/// Bind groups of Facet's shadows: on a camera for its directional cascades
/// (`ViewLightEntities`), on a point or spot light view for itself (those
/// views are shared by all cameras and Bevy renders them as root views).
#[derive(Component)]
pub(crate) struct FacetShadowBindGroups {
    /// Per light view: culling with its own LOD, and the slot of its counters
    /// (`u32::MAX`: not recorded).
    cull: HashMap<Entity, (BindGroup, u32)>,
    raster: BindGroup,
    bins: BindGroup,
    /// Software depth into the shadow map.
    resolve: BindGroup,
    /// Instances to cull, as [`FacetViewResources::ranges`] of the camera.
    ranges: [(u32, u32); 2],
}

/// The light views of a camera, with their views.
fn shadow_light_views<'a>(
    lights: &'a Query<&ExtractedView, With<bevy::pbr::ShadowView>>,
    lights_of: Option<&bevy::pbr::ViewLightEntities>,
) -> Vec<(Entity, &'a ExtractedView)> {
    let entities = lights_of.map_or(&[][..], |l| &l.lights[..]);
    entities.iter().filter_map(|&e| Some((e, lights.get(e).ok()?))).collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_shadow_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView, &FacetViewResources, Option<&bevy::pbr::ViewLightEntities>)>,
    lights: Query<&ExtractedView, With<bevy::pbr::ShadowView>>,
    shared: Query<(Entity, &ExtractedView, &bevy::pbr::LightEntity), With<bevy::pbr::ShadowView>>,
    gpu: Res<FacetGpuMeshes>,
    shadow: Option<ResMut<FacetShadowBuffers>>,
    options: Res<ShadowOptions>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    device: Res<RenderDevice>,
    mut created: Local<bool>,
) {
    let Some(mut shadow) = shadow else {
        if !*created {
            *created = true;
            commands.insert_resource(FacetShadowBuffers::new(&device));
        }
        return;
    };
    let (Some(pipelines), Some(mesh), Some(view_binding)) =
        (pipelines, gpu.buffers.as_ref(), view_uniforms.uniforms.binding())
    else {
        return;
    };
    // Point and spot lights: shared by the cameras. Their casters are the
    // instances of the first camera with Facet, and its LOD is the second one
    // of their views.
    let shared: Vec<(Entity, &ExtractedView)> = shared
        .iter()
        .filter(|(_, _, light)| !matches!(light, bevy::pbr::LightEntity::Directional { .. }))
        .map(|(entity, view, _)| (entity, view))
        .collect();
    let mut cameras: Vec<_> = views.iter().collect();
    cameras.sort_by_key(|(entity, ..)| *entity);
    let largest = cameras
        .iter()
        .flat_map(|(_, _, _, lights_of)| shadow_light_views(&lights, *lights_of))
        .chain(shared.iter().copied())
        .fold(UVec2::ZERO, |size, (_, light)| size.max(light.viewport.zw()));
    if largest == UVec2::ZERO {
        return;
    }
    // Without the software raster the texture is only bound, never written.
    shadow.ensure_depth(&device, if options.raster == 2 { UVec2::ONE } else { largest });
    let shadow = &*shadow;
    let Some((_, depth)) = shadow.depth.as_ref() else { return };
    let b = &shadow.buffers;
    let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
    let cull_group = |res: &FacetViewResources, camera: [f32; 4], light_view: &ExtractedView| {
        let occlusion = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_shadow_occlusion"),
            contents: bytemuck::bytes_of(&GpuOcclusion {
                clip_from_world: Mat4::IDENTITY.to_cols_array_2d(),
                viewport: [1.0, 1.0],
                enabled: 0,
                pass_index: 1,
                levels: 1,
                frustum_planes: 4,
                prefetch_threshold: 0.0,
                lod_with_camera: !options.camera_lod as u32,
                lod_camera: if options.camera_lod { camera } else { lod_light(light_view, options.texel_error) },
                camera,
            }),
            usage: BufferUsages::STORAGE,
        });
        device.create_bind_group(
            "facet_shadow_cull",
            &layout(&pipelines.cull_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (2, res.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (8, mesh.nodes.as_entire_binding()),
                (9, mesh.page_table.as_entire_binding()),
                (10, mesh.group_bits.as_entire_binding()),
                (11, b.queue_a.as_entire_binding()),
                (12, b.queue_b.as_entire_binding()),
                (13, b.leaves.as_entire_binding()),
                (14, b.visible.as_entire_binding()),
                (15, b.args[0].as_entire_binding()),
                (20, mesh.zero_args.as_entire_binding()),
                (21, &shadow.dummy_hzb),
                (22, occlusion.as_entire_binding()),
                (23, shadow.dummy_post.as_entire_binding()),
                (24, shadow.dummy_post.as_entire_binding()),
                (25, shadow.dummy_post.as_entire_binding()),
                (27, mesh.requests.as_entire_binding()),
                (28, mesh.page_usage.as_entire_binding()),
            )),
        )
    };
    let groups = |res: &FacetViewResources, cull: HashMap<Entity, (BindGroup, u32)>| {
        let raster = device.create_bind_group(
            "facet_shadow_raster",
            &layout(&pipelines.raster_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, b.visible.as_entire_binding()),
                (2, res.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (4, &res.visbuffer.default_view),
                (5, view_binding.clone()),
                (16, b.args[0].as_entire_binding()),
                // The software raster writes the depth here (`RASTER_SHADOW_DEPTH`).
                (17, depth),
                (20, mesh.zero_args.as_entire_binding()),
                (33, b.bins.as_entire_binding()),
                (34, b.binned.as_entire_binding()),
            )),
        );
        let bins = device.create_bind_group(
            "facet_shadow_bins",
            &layout(&pipelines.bins_layout),
            &BindGroupEntries::with_indices((
                (1, b.visible.as_entire_binding()),
                (2, res.instances.as_entire_binding()),
                (16, b.args[0].as_entire_binding()),
                (20, mesh.zero_args.as_entire_binding()),
                (33, b.bins.as_entire_binding()),
                (34, b.binned.as_entire_binding()),
            )),
        );
        let resolve = device.create_bind_group(
            "facet_shadow_resolve",
            &layout(&pipelines.shadow_resolve_layout),
            &BindGroupEntries::with_indices(((35, depth),)),
        );
        FacetShadowBindGroups { cull, raster, bins, resolve, ranges: res.ranges }
    };
    // Counter slots: the cascades of the first camera, then the shared views.
    let mut next_slot = 0u32;
    for (index, (entity, view, res, lights_of)) in cameras.iter().enumerate() {
        let camera = lod_camera(view);
        let mut cull = HashMap::new();
        for (light, light_view) in shadow_light_views(&lights, *lights_of) {
            let slot = if index == 0 { next_slot } else { u32::MAX };
            next_slot += (index == 0) as u32;
            cull.insert(light, (cull_group(res, camera, light_view), slot));
        }
        // The first camera keeps its groups with shared lights alone: its
        // shadow pass copies the counters of all the light views.
        if cull.is_empty() && (index > 0 || shared.is_empty()) {
            commands.entity(*entity).remove::<FacetShadowBindGroups>();
        } else {
            commands.entity(*entity).insert(groups(res, cull));
        }
    }
    let Some((_, view, res, _)) = cameras.first() else { return };
    let camera = lod_camera(view);
    for (light, light_view) in shared {
        let cull = HashMap::from([(light, (cull_group(res, camera, light_view), next_slot))]);
        next_slot += 1;
        commands.entity(light).insert(groups(res, cull));
    }
}

/// Facet in the directional cascades of this camera.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shadow_pass(
    view: ViewQuery<(&bevy::pbr::ViewLightEntities, &FacetShadowBindGroups)>,
    lights: Query<(&bevy::pbr::ShadowView, &ExtractedView, &ViewUniformOffset)>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    gpu: Res<FacetGpuMeshes>,
    shadow: Option<Res<FacetShadowBuffers>>,
    materials: Res<super::material::FacetMaterials>,
    options: Res<ShadowOptions>,
    mut readbacks: ResMut<FacetReadbacks>,
    mut ctx: RenderContext,
) {
    let (view_lights, groups) = view.into_inner();
    let (Some(pipelines), Some(shadow)) = (pipelines, shadow) else { return };
    let light_views: Vec<_> = view_lights
        .lights
        .iter()
        .filter_map(|&light| {
            let (shadow_view, view, offset) = lights.get(light).ok()?;
            Some((light, shadow_view, view, offset.offset))
        })
        .collect();
    let s = ShadowContext { pipelines: &pipelines, cache: &pipeline_cache, gpu: &gpu, shadow: &shadow, materials: &materials, options: &options };
    s.draw(&mut ctx, groups, &light_views, readbacks.shadows.is_some(), "facet_shadows");
    // The counters of this frame, once (the shared light views may come
    // later: theirs arrive a frame late).
    let readbacks = &mut *readbacks;
    if !readbacks.shadow_copied && let Some(ring) = readbacks.shadows.as_mut() {
        readbacks.shadow_copied = true;
        ring.copy(&mut ctx, |ctx, destination| {
            ctx.command_encoder().copy_buffer_to_buffer(&shadow.stats, 0, destination, 0, None);
        });
    }
}

/// Facet in the shadow map of a point or spot light view (one face of a
/// cube or a spot): Bevy renders them as root views, shared by the cameras.
#[allow(clippy::too_many_arguments)]
pub(crate) fn shared_shadow_pass(
    view: ViewQuery<(Entity, &bevy::pbr::ShadowView, &ExtractedView, &ViewUniformOffset, &FacetShadowBindGroups)>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    gpu: Res<FacetGpuMeshes>,
    shadow: Option<Res<FacetShadowBuffers>>,
    materials: Res<super::material::FacetMaterials>,
    options: Res<ShadowOptions>,
    readbacks: Res<FacetReadbacks>,
    mut ctx: RenderContext,
) {
    let (entity, shadow_view, light_view, offset, groups) = view.into_inner();
    let (Some(pipelines), Some(shadow)) = (pipelines, shadow) else { return };
    let s = ShadowContext { pipelines: &pipelines, cache: &pipeline_cache, gpu: &gpu, shadow: &shadow, materials: &materials, options: &options };
    let views = [(entity, shadow_view, light_view, offset.offset)];
    s.draw(&mut ctx, groups, &views, readbacks.shadows.is_some(), "facet_shadows_shared");
}

/// What drawing Facet into shadow maps needs.
struct ShadowContext<'a> {
    pipelines: &'a FacetPipelines,
    cache: &'a PipelineCache,
    gpu: &'a FacetGpuMeshes,
    shadow: &'a FacetShadowBuffers,
    materials: &'a super::material::FacetMaterials,
    options: &'a ShadowOptions,
}

impl ShadowContext<'_> {
    /// Culling and raster of each light view, one after another (they share
    /// the buffers). With `record`, each view's arguments go to its counter slot.
    fn draw(
        &self,
        ctx: &mut RenderContext,
        groups: &FacetShadowBindGroups,
        light_views: &[(Entity, &bevy::pbr::ShadowView, &ExtractedView, u32)],
        record: bool,
        span_name: &'static str,
    ) {
        let Some(alpha) = self.materials.alpha.as_ref() else { return };
        let Some(p) = Pipelines::get(self.pipelines, self.cache, None) else { return };
        let (Some(perspective), Some(orthographic)) = (
            self.cache.get_render_pipeline(self.pipelines.shadow[0]),
            self.cache.get_render_pipeline(self.pipelines.shadow[1]),
        ) else {
            return;
        };
        // Software raster for the small clusters when asked for (and once its
        // resolve is compiled: until then everything goes to the hardware).
        let resolve = self.cache.get_render_pipeline(self.pipelines.shadow_resolve).filter(|_| self.options.raster != 2);
        let raster_choice = if resolve.is_some() { self.options.raster } else { 2 };
        let shadow = self.shadow;
        let b = &shadow.buffers;
        let bins = bin_draws(self.materials, self.cache);
        let levels = self.gpu.depth.min(MAX_LEVELS);
        let sync = |ctx: &mut RenderContext| {
            ctx.command_encoder().copy_buffer_to_buffer(&b.args[0], 0, &b.indirect[0], 0, None);
        };
        ctx.command_encoder().push_debug_group("facet_shadows");
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();
        let span = diagnostics.time_span(ctx.command_encoder(), span_name);
        for &(light, shadow_view, light_view, offset) in light_views {
            let Some((g, slot)) = groups.cull.get(&light) else { continue };
            ctx.command_encoder().copy_buffer_to_buffer(&shadow.initial_args, 0, &b.args[0], 0, Some(ARGS_BYTES));
            cull_all_instances(ctx, g, offset, p.cull_instances, groups.ranges);
            for level in 0..levels {
                sync(ctx);
                cull_dispatch(ctx, g, offset, p.cull_nodes, [level, 0], |pass| {
                    pass.dispatch_workgroups_indirect(&b.indirect[0], level as u64 * 16);
                });
            }
            sync(ctx);
            cull_dispatch(ctx, g, offset, p.cull_clusters, [0, raster_choice], |pass| {
                pass.dispatch_workgroups_indirect(&b.indirect[0], ARGS_LEAVES as u64 * 4);
                pass.set_pipeline(p.cull_finish);
                pass.dispatch_workgroups(1, 1, 1);
            });
            sync(ctx);
            if record && (*slot as u64) < MAX_SHADOW_STATS {
                let at = *slot as u64 * ARGS_BYTES;
                ctx.command_encoder().copy_buffer_to_buffer(&b.args[0], 0, &shadow.stats, at, Some(ARGS_BYTES));
            }
            if !bins.is_empty() {
                bin_clusters(ctx, &p, &b.bins, &b.bin_indirect, &groups.bins, alpha);
            }
            if resolve.is_some() {
                let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor {
                    label: Some("facet_shadow_raster_software"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(p.raster_software);
                pass.set_immediates(0, bytemuck::bytes_of(&[0u32, RASTER_SHADOW_DEPTH]));
                pass.set_bind_group(0, &groups.raster, &[offset]);
                pass.set_bind_group(1, alpha, &[]);
                pass.dispatch_workgroups_indirect(&b.indirect[0], ARGS_SOFTWARE as u64 * 4);
            }
            let orthographic_view = light_view.clip_from_view.w_axis.w == 1.0;
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("facet_shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(shadow_view.depth_attachment.get_attachment(StoreOp::Store)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_render_pipeline(if orthographic_view { orthographic } else { perspective });
            pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0u32]));
            pass.set_bind_group(0, &groups.raster, &[offset]);
            pass.set_bind_group(1, alpha, &[]);
            pass.draw_indirect(&b.indirect[0], ARGS_DRAW as u64 * 4);
            for draw in &bins {
                pass.set_render_pipeline(draw.pipelines[if orthographic_view { 2 } else { 1 }]);
                pass.set_immediates(0, bytemuck::bytes_of(&[draw.bin, 0u32]));
                pass.set_bind_group(1, draw.bind_group, &[]);
                pass.draw_indirect(&b.bin_indirect, draw.bin as u64 * 16);
            }
            drop(pass);
            // A pass of its own: the raster group above holds the same texture
            // as atomic storage, and a usage scope cannot mix the two.
            if let Some(resolve) = resolve {
                let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                    label: Some("facet_shadow_resolve"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(shadow_view.depth_attachment.get_attachment(StoreOp::Store)),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_render_pipeline(resolve);
                pass.set_bind_group(0, &groups.resolve, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        span.end(ctx.command_encoder());
        ctx.command_encoder().pop_debug_group();
    }
}

/// Counters of the light views of the first camera with Facet (`--facet-stats`).
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub struct FacetShadowCounters {
    /// Per light view, in the order of the camera's lights: clusters to the
    /// hardware and to the software raster, triangles.
    pub views: Vec<[u32; 3]>,
}

impl FacetShadowCounters {
    fn from_stats(words: &[u32]) -> Self {
        let mut views: Vec<[u32; 3]> = words
            .chunks_exact(ARGS_WORDS)
            .map(|args| [args[ARGS_DRAW as usize + 1], args[ARGS_SOFTWARE as usize + 3], args[ARGS_TRIANGLES as usize]])
            .collect();
        while views.last().is_some_and(|v| *v == [0; 3]) {
            views.pop();
        }
        Self { views }
    }

    /// Clusters to the hardware raster, to the software raster, triangles.
    pub fn totals(&self) -> [u32; 3] {
        self.views.iter().fold([0; 3], |sum, v| [sum[0] + v[0], sum[1] + v[1], sum[2] + v[2]])
    }
}
