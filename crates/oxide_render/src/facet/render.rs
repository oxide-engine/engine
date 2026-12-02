//! Lato render world di Facet.
//!
//! - Tutte le pagine degli asset caricati stanno in un unico buffer di parole;
//!   gerarchie, tabelle delle pagine e bit di disponibilità dei gruppi in buffer
//!   affiancati (lo streaming di M8 cambierà solo la residenza).
//! - Culling (M4): passate compute su istanze, gerarchia livello per livello e
//!   cluster scelgono il taglio del DAG sulla GPU e riempiono la lista dei
//!   visibili e gli argomenti del draw indiretto. Con `--facet-cpu-cut` il
//!   taglio lo sceglie invece la CPU ([`residency::select`]): serve a confrontare.
//! - Raster hardware: un'istanza per cluster scrive nel visibility buffer a
//!   64 bit con `atomicMax` (profondità nei bit alti, cluster e triangolo nei bassi).
//! - Resolve: una passata a schermo intero scrive profondità e colore nella
//!   vista, dopo la passata opaca principale, rispettando la profondità delle
//!   altre mesh.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::asset::{AssetEvent, AssetId, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT;
use bevy::math::{Affine3A, Mat4, UVec2};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{
    storage_buffer_read_only_sized, storage_buffer_sized, texture_storage_2d, uniform_buffer,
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
use super::{FacetDebugView, FacetStats};

/// Vertici per istanza del raster hardware: 128 triangoli × 3.
const RASTER_VERTICES: u32 = 128 * 3;

// Capacità e layout degli argomenti: devono coincidere con `cull.wesl`.
const MAX_LEVELS: u32 = 32;
const NODE_CAPACITY: u64 = 1 << 20;
const LEAF_CAPACITY: u64 = 1 << 20;
const VISIBLE_CAPACITY: u64 = 1 << 21;
const ARGS_LEAVES: u32 = 128;
const ARGS_DRAW: u32 = 132;
const ARGS_SOFTWARE: u32 = 140;
const ARGS_WORDS: usize = 144;

pub(crate) fn register_shaders(app: &mut App) {
    embedded_asset!(app, "shaders/facet.wesl");
    embedded_asset!(app, "shaders/cull.wesl");
}

/// Taglio scelto dalla CPU invece che dalla GPU (`--facet-cpu-cut`), per confronto.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct CpuCut(pub bool);

/// Raster forzato per i confronti (`--facet-raster sw|hw`): 0 automatico, 1 solo
/// software (dove possibile), 2 solo hardware.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct RasterChoice(pub u32);

// ---------------------------------------------------------------------------
// Pipeline.

#[derive(Resource)]
pub(crate) struct FacetPipelines {
    raster_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    clear_layout: BindGroupLayoutDescriptor,
    cull_layout: BindGroupLayoutDescriptor,
    clear: CachedComputePipelineId,
    raster: CachedRenderPipelineId,
    cull_instances: CachedComputePipelineId,
    cull_nodes: CachedComputePipelineId,
    cull_clusters: CachedComputePipelineId,
    cull_finish: CachedComputePipelineId,
    raster_software: CachedComputePipelineId,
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
    let read = || storage_buffer_read_only_sized(false, None);
    let write = || storage_buffer_sized(false, None);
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
            ),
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
            ),
        ),
    );
    let compute = |label: &'static str, layout: &BindGroupLayoutDescriptor, shader: &Handle<Shader>, entry: &'static str| {
        pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(label.into()),
            layout: vec![layout.clone()],
            immediate_size: 8,
            shader: shader.clone(),
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let clear = compute("facet_clear", &clear_layout, &shader, "clear");
    let cull_instances = compute("facet_cull_instances", &cull_layout, &cull_shader, "cull_instances");
    let cull_nodes = compute("facet_cull_nodes", &cull_layout, &cull_shader, "cull_nodes");
    let cull_clusters = compute("facet_cull_clusters", &cull_layout, &cull_shader, "cull_clusters");
    let cull_finish = compute("facet_cull_finish", &cull_layout, &cull_shader, "finish");
    let raster_software = compute("facet_raster_software", &raster_layout, &shader, "raster_software");
    let raster = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_raster_hardware".into()),
        layout: vec![raster_layout.clone()],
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
        raster_layout,
        resolve_layout,
        clear_layout,
        cull_layout,
        clear,
        raster,
        cull_instances,
        cull_nodes,
        cull_clusters,
        cull_finish,
        raster_software,
        resolve: HashMap::new(),
        shader,
        fullscreen: fullscreen.to_vertex_state(),
    });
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
    /// Per pagina, la prima parola nel buffer delle pagine.
    page_words: Vec<u32>,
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
}

struct MeshBuffers {
    pages: Buffer,
    mesh_info: Buffer,
    nodes: Buffer,
    page_table: Buffer,
    group_bits: Buffer,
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

#[derive(Clone, Copy)]
struct ExtractedInstance {
    asset: AssetId<FacetAsset>,
    mesh: u32,
    world_from_local: Affine3A,
}

#[derive(Resource, Default)]
pub(crate) struct ExtractedInstances(Vec<ExtractedInstance>);

pub(crate) fn extract_instances(
    query: Extract<Query<(&FacetMesh3d, &GlobalTransform, &InheritedVisibility)>>,
    debug: Extract<Option<Res<FacetDebugView>>>,
    mut instances: ResMut<ExtractedInstances>,
    mut commands: Commands,
) {
    instances.0.clear();
    for (mesh, transform, visibility) in &query {
        if visibility.get() {
            instances.0.push(ExtractedInstance {
                asset: mesh.asset.id(),
                mesh: mesh.mesh,
                world_from_local: transform.affine(),
            });
        }
    }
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

/// Ricostruisce i buffer delle mesh quando cambiano gli asset.
pub(crate) fn prepare_meshes(mut gpu: ResMut<FacetGpuMeshes>, device: Res<RenderDevice>, queue: Res<RenderQueue>) {
    if !gpu.dirty {
        return;
    }
    gpu.dirty = false;
    let gpu = &mut *gpu;
    gpu.meshes.clear();
    let mut ids: Vec<AssetId<FacetAsset>> = gpu.assets.keys().copied().collect();
    ids.sort_by_key(|id| format!("{id:?}"));
    let mut total_words = 0usize;
    for id in &ids {
        let (asset, first) = gpu.assets.get_mut(id).unwrap();
        *first = gpu.meshes.len() as u32;
        for (index, data) in asset.meshes.iter().enumerate() {
            let mut page_words = Vec::with_capacity(data.pages.len());
            for page in &data.pages {
                page_words.push(total_words as u32);
                total_words += page.bytes as usize / 4;
            }
            gpu.meshes.push(GpuMesh { asset: *id, index: index as u32, data: data.clone(), page_words });
        }
    }
    let pages = device.create_buffer(&BufferDescriptor {
        label: Some("facet_pages"),
        size: (total_words.max(1) * 4) as u64,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut info = Vec::new();
    let mut nodes: Vec<GpuSlot> = Vec::new();
    let mut page_table: Vec<u32> = Vec::new();
    let mut group_bits: Vec<u32> = Vec::new();
    gpu.depth = 0;
    for mesh in &gpu.meshes {
        let (asset, _) = &gpu.assets[&mesh.asset];
        for (p, &word) in mesh.page_words.iter().enumerate() {
            queue.write_buffer(&pages, word as u64 * 4, bytemuck::cast_slice(asset.page_words(mesh.index, p as u32)));
        }
        let data = &mesh.data;
        info.push(GpuMeshInfo {
            grid: data.position_precision,
            root_node: data.root_node,
            page_table: page_table.len() as u32,
            group_bits: group_bits.len() as u32,
            aabb_min: data.aabb_min,
            node_offset: (nodes.len() / 4) as u32,
            aabb_max: data.aabb_max,
            _pad: 0,
        });
        nodes.extend(data.nodes.iter().flatten());
        // Tutto residente finché non arriva lo streaming.
        page_table.extend_from_slice(&mesh.page_words);
        let groups = data.group_page_ranges.len();
        group_bits.extend(std::iter::repeat_n(u32::MAX, groups.div_ceil(32)));
        gpu.depth = gpu.depth.max(hierarchy_depth(data));
    }
    let storage = |label: &'static str, bytes: &[u8]| {
        device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some(label),
            contents: if bytes.is_empty() { &[0; 16] } else { bytes },
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })
    };
    gpu.buffers = Some(MeshBuffers {
        mesh_info: storage("facet_mesh_info", bytemuck::cast_slice(&info)),
        nodes: storage("facet_nodes", bytemuck::cast_slice(&nodes)),
        page_table: storage("facet_page_table", bytemuck::cast_slice(&page_table)),
        group_bits: storage("facet_group_bits", bytemuck::cast_slice(&group_bits)),
        pages,
    });
    let triangles: u64 = gpu.meshes.iter().map(|m| m.data.source_triangles).sum();
    info!(
        "Facet: {} mesh in GPU, {:.1} M triangoli sorgente, pagine {:.1} MiB, gerarchia profonda {}",
        gpu.meshes.len(),
        triangles as f64 / 1e6,
        total_words as f64 * 4.0 / (1024.0 * 1024.0),
        gpu.depth
    );
}

// ---------------------------------------------------------------------------
// Viste.

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuInstance {
    world_from_local: [[f32; 4]; 4],
    local_from_world: [[f32; 4]; 4],
    mesh: u32,
    _pad: [u32; 3],
}

/// Buffer di una vista che restano da un frame all'altro.
struct ViewBuffers {
    queue_a: Buffer,
    queue_b: Buffer,
    leaves: Buffer,
    visible: Buffer,
    args: Buffer,
    /// Copia di `args` usata come argomento indiretto: lo stesso buffer non può
    /// essere storage e indiretto nella stessa dispatch.
    indirect: Buffer,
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
        Self {
            queue_a: buffer("facet_node_queue_a", NODE_CAPACITY * 8, BufferUsages::empty()),
            queue_b: buffer("facet_node_queue_b", NODE_CAPACITY * 8, BufferUsages::empty()),
            leaves: buffer("facet_leaves", LEAF_CAPACITY * 16, BufferUsages::empty()),
            visible: buffer("facet_visible", VISIBLE_CAPACITY * 16, BufferUsages::empty()),
            args: buffer("facet_args", ARGS_WORDS as u64 * 4, BufferUsages::COPY_SRC),
            indirect: buffer("facet_indirect", ARGS_WORDS as u64 * 4, BufferUsages::INDIRECT),
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct FacetViewBufferCache(HashMap<Entity, ViewBuffers>);

#[derive(Component)]
pub(crate) struct FacetViewResources {
    instances: Buffer,
    instance_count: u32,
    visbuffer: CachedTexture,
    overdraw: CachedTexture,
    dummy: CachedTexture,
    size: UVec2,
    format: TextureFormat,
    cpu_cut: bool,
    args: Buffer,
    indirect: Buffer,
}

#[derive(Component)]
pub(crate) struct FacetViewBindGroups {
    raster: BindGroup,
    resolve: BindGroup,
    clear: BindGroup,
    cull: BindGroup,
}

/// Argomenti iniziali di ogni frame: dispatch vuote con y = z = 1, draw da
/// [`RASTER_VERTICES`] vertici e nessuna istanza.
fn initial_args(cpu_count: Option<u32>) -> [u32; ARGS_WORDS] {
    let mut args = [0u32; ARGS_WORDS];
    // I livelli, le foglie (ARGS_LEAVES = 4 · MAX_LEVELS) e il raster software.
    for base in (0..=MAX_LEVELS as usize).map(|l| l * 4).chain([ARGS_SOFTWARE as usize]) {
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
    views: Query<(Entity, &ExtractedView, &ViewTarget, Option<&Msaa>)>,
    instances: Res<ExtractedInstances>,
    gpu: Res<FacetGpuMeshes>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut texture_cache: ResMut<TextureCache>,
    mut cache: ResMut<FacetViewBufferCache>,
    cpu_cut: Res<CpuCut>,
    mut stats: ResMut<FacetStats>,
) {
    let mut frame_stats = FacetStats::default();
    let mut gpu_instances = Vec::new();
    let mut resolved = Vec::new();
    for instance in &instances.0 {
        let Some((_, first)) = gpu.assets.get(&instance.asset) else { continue };
        let mesh = first + instance.mesh;
        if mesh as usize >= gpu.meshes.len() {
            continue;
        }
        resolved.push((gpu_instances.len() as u32, mesh, instance.world_from_local));
        gpu_instances.push(GpuInstance {
            world_from_local: Mat4::from(instance.world_from_local).to_cols_array_2d(),
            local_from_world: Mat4::from(instance.world_from_local.inverse()).to_cols_array_2d(),
            mesh,
            _pad: [0; 3],
        });
    }
    let mut seen = Vec::new();
    for (entity, view, target, msaa) in &views {
        if msaa.is_some_and(|m| m.samples() > 1) || resolved.is_empty() || gpu.buffers.is_none() {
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
            for &(instance, mesh, world_from_local) in &resolved {
                let gpu_mesh = &gpu.meshes[mesh as usize];
                let (asset, _) = &gpu.assets[&gpu_mesh.asset];
                // Nello spazio della mesh: con scala uniforme le distanze e gli
                // errori scalano insieme e l'errore proiettato non cambia.
                let local = world_from_local.inverse().transform_point3(camera);
                let lod = LodView { position: local, lod_scale, near: 1e-3 };
                let resident = vec![true; gpu_mesh.data.pages.len()];
                let selection =
                    residency::select(&gpu_mesh.data, |p| asset.page_words(gpu_mesh.index, p), &resident, &lod);
                for (page, cluster) in selection.clusters {
                    visible.push([instance, gpu_mesh.page_words[page as usize], cluster, 0]);
                }
            }
            visible.truncate(VISIBLE_CAPACITY as usize);
            // Il raster hardware legge dalla cima della lista, al contrario.
            visible.reverse();
            let offset = (VISIBLE_CAPACITY - visible.len() as u64) * 16;
            queue.write_buffer(&buffers.visible, offset, bytemuck::cast_slice(&visible));
            frame_stats.clusters += visible.len() as u64;
            cpu_count = Some(visible.len() as u32);
        }
        queue.write_buffer(&buffers.args, 0, bytemuck::cast_slice(&initial_args(cpu_count)));
        frame_stats.views += 1;

        let instances = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_instances"),
            contents: bytemuck::cast_slice(&gpu_instances),
            usage: BufferUsages::STORAGE,
        });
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
        let visbuffer = texture(
            "facet_visibility_buffer",
            TextureFormat::R64Uint,
            TextureUsages::STORAGE_ATOMIC | TextureUsages::STORAGE_BINDING,
        );
        let dummy = texture("facet_raster_dummy", TextureFormat::R8Uint, TextureUsages::RENDER_ATTACHMENT);
        let overdraw = texture(
            "facet_overdraw",
            TextureFormat::R32Uint,
            TextureUsages::STORAGE_ATOMIC | TextureUsages::STORAGE_BINDING,
        );
        commands.entity(entity).insert(FacetViewResources {
            instances,
            instance_count: gpu_instances.len() as u32,
            visbuffer,
            overdraw,
            dummy,
            size,
            format: target.main_texture_format(),
            cpu_cut: cpu_cut.0,
            args: buffers.args.clone(),
            indirect: buffers.indirect.clone(),
        });
    }
    cache.0.retain(|e, _| seen.contains(e));
    *stats = frame_stats;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &FacetViewResources)>,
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
    for (entity, resources) in &views {
        let Some(buffers) = cache.0.get(&entity) else { continue };
        pipelines.resolve_pipeline(&pipeline_cache, resources.format);
        let raster = device.create_bind_group(
            "facet_raster",
            &pipeline_cache.get_bind_group_layout(&pipelines.raster_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, buffers.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (4, &resources.visbuffer.default_view),
                (5, view_binding.clone()),
                (16, buffers.args.as_entire_binding()),
                (17, &resources.overdraw.default_view),
            )),
        );
        let resolve = device.create_bind_group(
            "facet_resolve",
            &pipeline_cache.get_bind_group_layout(&pipelines.resolve_layout),
            &BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, buffers.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (6, &resources.visbuffer.default_view),
                (18, &resources.overdraw.default_view),
            )),
        );
        let clear = device.create_bind_group(
            "facet_clear",
            &pipeline_cache.get_bind_group_layout(&pipelines.clear_layout),
            &BindGroupEntries::with_indices((
                (7, &resources.visbuffer.default_view),
                (19, &resources.overdraw.default_view),
            )),
        );
        let cull = device.create_bind_group(
            "facet_cull",
            &pipeline_cache.get_bind_group_layout(&pipelines.cull_layout),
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
                (15, buffers.args.as_entire_binding()),
            )),
        );
        commands.entity(entity).insert(FacetViewBindGroups { raster, resolve, clear, cull });
    }
}

// ---------------------------------------------------------------------------
// Passate.

#[allow(clippy::too_many_arguments)]
pub(crate) fn main_pass(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        &FacetViewResources,
        &FacetViewBindGroups,
    )>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    gpu: Res<FacetGpuMeshes>,
    debug: Res<FacetDebugView>,
    raster_choice: Res<RasterChoice>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, resources, bind_groups) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(&resolve_id) = pipelines.resolve.get(&resources.format) else { return };
    let (
        Some(clear),
        Some(raster),
        Some(resolve),
        Some(cull_instances),
        Some(cull_nodes),
        Some(cull_clusters),
        Some(cull_finish),
        Some(raster_software),
    ) = (
        pipeline_cache.get_compute_pipeline(pipelines.clear),
        pipeline_cache.get_render_pipeline(pipelines.raster),
        pipeline_cache.get_render_pipeline(resolve_id),
        pipeline_cache.get_compute_pipeline(pipelines.cull_instances),
        pipeline_cache.get_compute_pipeline(pipelines.cull_nodes),
        pipeline_cache.get_compute_pipeline(pipelines.cull_clusters),
        pipeline_cache.get_compute_pipeline(pipelines.cull_finish),
        pipeline_cache.get_compute_pipeline(pipelines.raster_software),
    )
    else {
        return;
    };

    let overdraw = (*debug == FacetDebugView::Overdraw) as u32;
    ctx.command_encoder().push_debug_group("facet");
    // Gli argomenti scritti dalle passate di culling diventano indiretti con
    // una copia: un buffer non può essere storage e indiretto nella stessa dispatch.
    let sync_indirect = |ctx: &mut RenderContext| {
        ctx.command_encoder().copy_buffer_to_buffer(&resources.args, 0, &resources.indirect, 0, None);
    };
    if !resources.cpu_cut {
        let cull_pass = |ctx: &mut RenderContext,
                         pipeline: &ComputePipeline,
                         immediates: [u32; 2],
                         dispatch: &dyn Fn(&mut ComputePass)| {
            let mut pass = ctx
                .command_encoder()
                .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_cull"), timestamp_writes: None });
            pass.set_bind_group(0, &bind_groups.cull, &[view_offset.offset]);
            pass.set_pipeline(pipeline);
            pass.set_immediates(0, bytemuck::bytes_of(&immediates));
            dispatch(&mut pass);
        };
        cull_pass(&mut ctx, cull_instances, [0, resources.instance_count], &|pass| {
            pass.dispatch_workgroups(resources.instance_count.div_ceil(64), 1, 1);
        });
        for level in 0..gpu.depth.min(MAX_LEVELS) {
            sync_indirect(&mut ctx);
            cull_pass(&mut ctx, cull_nodes, [level, 0], &|pass| {
                pass.dispatch_workgroups_indirect(&resources.indirect, level as u64 * 16);
            });
        }
        sync_indirect(&mut ctx);
        cull_pass(&mut ctx, cull_clusters, [0, raster_choice.0], &|pass| {
            pass.dispatch_workgroups_indirect(&resources.indirect, ARGS_LEAVES as u64 * 4);
            pass.set_pipeline(cull_finish);
            pass.dispatch_workgroups(1, 1, 1);
        });
    }
    sync_indirect(&mut ctx);
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_clear"), timestamp_writes: None });
        pass.set_pipeline(clear);
        pass.set_immediates(0, bytemuck::bytes_of(&resources.size));
        pass.set_bind_group(0, &bind_groups.clear, &[]);
        pass.dispatch_workgroups(resources.size.x.div_ceil(16), resources.size.y.div_ceil(16), 1);
        // Raster software dei cluster piccoli.
        pass.set_pipeline(raster_software);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, overdraw]));
        pass.set_bind_group(0, &bind_groups.raster, &[view_offset.offset]);
        pass.dispatch_workgroups_indirect(&resources.indirect, ARGS_SOFTWARE as u64 * 4);
    }
    {
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("facet_raster_hardware"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &resources.dummy.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Discard },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_render_pipeline(raster);
        pass.set_immediates(0, bytemuck::bytes_of(&[0u32, overdraw]));
        pass.set_bind_group(0, &bind_groups.raster, &[view_offset.offset]);
        pass.draw_indirect(&resources.indirect, ARGS_DRAW as u64 * 4);
    }
    {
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
        pass.set_immediates(0, bytemuck::bytes_of(&[debug.mode(), 0u32]));
        pass.set_bind_group(0, &bind_groups.resolve, &[view_offset.offset]);
        pass.draw(0..3, 0..1);
    }
    ctx.command_encoder().pop_debug_group();
}

#[cfg(test)]
mod tests {
    #[test]
    fn layout_degli_argomenti() {
        assert_eq!(super::ARGS_LEAVES, super::MAX_LEVELS * 4);
        assert!(super::ARGS_WORDS as u32 >= super::ARGS_DRAW + 8);
        assert_eq!(size_of::<super::GpuMeshInfo>(), 48);
        assert_eq!(size_of::<super::GpuInstance>(), 144);
    }
}
