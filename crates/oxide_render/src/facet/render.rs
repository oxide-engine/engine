//! Lato render world di Facet (fase M3).
//!
//! - Tutte le pagine degli asset caricati stanno in un unico buffer di parole.
//! - Ogni frame, per ogni vista, il taglio del DAG si sceglie su CPU con
//!   [`residency::select`] (in M4 lo farà la GPU) e i cluster scelti vanno in
//!   una lista.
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
use bevy::render::render_resource::binding_types::{storage_buffer_read_only_sized, texture_storage_2d, uniform_buffer};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{
    ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget, ViewUniform, ViewUniformOffset, ViewUniforms,
};

use super::asset::{FacetAsset, FacetMesh3d};
use super::core::cut::LodView;
use super::core::format::MeshData;
use super::core::residency;
use super::{FacetDebugView, FacetStats};

/// Cluster per istanza di disegno del raster hardware: 128 triangoli × 3.
const RASTER_VERTICES: u32 = 128 * 3;

pub(crate) fn register_shaders(app: &mut App) {
    embedded_asset!(app, "shaders/facet.wesl");
}

// ---------------------------------------------------------------------------
// Pipeline.

#[derive(Resource)]
pub(crate) struct FacetPipelines {
    raster_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    clear_layout: BindGroupLayoutDescriptor,
    clear: CachedComputePipelineId,
    raster: CachedRenderPipelineId,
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
    let storage = || storage_buffer_read_only_sized(false, None);
    let raster_layout = BindGroupLayoutDescriptor::new(
        "facet_raster_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (0, storage()),
                (1, storage()),
                (2, storage()),
                (3, storage()),
                (4, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::Atomic)),
                (5, uniform_buffer::<ViewUniform>(true)),
            ),
        ),
    );
    let resolve_layout = BindGroupLayoutDescriptor::new(
        "facet_resolve_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            (
                (0, storage()),
                (1, storage()),
                (2, storage()),
                (3, storage()),
                (5, uniform_buffer::<ViewUniform>(true)),
                (6, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::ReadOnly)),
            ),
        ),
    );
    let clear_layout = BindGroupLayoutDescriptor::new(
        "facet_clear_layout",
        &BindGroupLayoutEntries::with_indices(
            STAGES,
            ((7, texture_storage_2d(TextureFormat::R64Uint, StorageTextureAccess::WriteOnly)),),
        ),
    );
    let clear = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("facet_clear".into()),
        layout: vec![clear_layout.clone()],
        immediate_size: 8,
        shader: shader.clone(),
        entry_point: Some("clear".into()),
        ..default()
    });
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
        clear,
        raster,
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
    data: Arc<MeshData>,
    /// Per pagina, la prima parola nel buffer delle pagine.
    page_words: Vec<u32>,
}

#[derive(Resource, Default)]
pub(crate) struct FacetGpuMeshes {
    assets: HashMap<AssetId<FacetAsset>, (FacetAsset, u32)>,
    meshes: Vec<GpuMesh>,
    pages: Option<Buffer>,
    mesh_info: Option<Buffer>,
    dirty: bool,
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

/// Ricostruisce il buffer delle pagine quando cambiano gli asset.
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
        for data in &asset.meshes {
            let mut page_words = Vec::with_capacity(data.pages.len());
            for page in &data.pages {
                page_words.push(total_words as u32);
                total_words += page.bytes as usize / 4;
            }
            gpu.meshes.push(GpuMesh { asset: *id, data: data.clone(), page_words });
        }
    }
    let pages = device.create_buffer(&BufferDescriptor {
        label: Some("facet_pages"),
        size: (total_words.max(1) * 4) as u64,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    for mesh in &gpu.meshes {
        let (asset, first) = &gpu.assets[&mesh.asset];
        let index = gpu.meshes.iter().position(|m| std::ptr::eq(m, mesh)).unwrap() as u32 - first;
        for (p, &word) in mesh.page_words.iter().enumerate() {
            queue.write_buffer(&pages, word as u64 * 4, bytemuck::cast_slice(asset.page_words(index, p as u32)));
        }
    }
    let info: Vec<[i32; 4]> = gpu.meshes.iter().map(|m| [m.data.position_precision, 0, 0, 0]).collect();
    gpu.mesh_info = Some(device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("facet_mesh_info"),
        contents: bytemuck::cast_slice(if info.is_empty() { &[[0i32; 4]] } else { &info }),
        usage: BufferUsages::STORAGE,
    }));
    gpu.pages = Some(pages);
    let triangles: u64 = gpu.meshes.iter().map(|m| m.data.source_triangles).sum();
    info!(
        "Facet: {} mesh in GPU, {:.1} M triangoli sorgente, pagine {:.1} MiB",
        gpu.meshes.len(),
        triangles as f64 / 1e6,
        total_words as f64 * 4.0 / (1024.0 * 1024.0)
    );
}

// ---------------------------------------------------------------------------
// Viste.

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuInstance {
    world_from_local: [[f32; 4]; 4],
    mesh: u32,
    _pad: [u32; 3],
}

#[derive(Component)]
pub(crate) struct FacetViewResources {
    visible: Buffer,
    instances: Buffer,
    count: u32,
    visbuffer: CachedTexture,
    dummy: CachedTexture,
    size: UVec2,
    format: TextureFormat,
}

#[derive(Component)]
pub(crate) struct FacetViewBindGroups {
    raster: BindGroup,
    resolve: BindGroup,
    clear: BindGroup,
}

/// Taglio CPU per ogni vista e risorse di vista.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_views(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView, &ViewTarget, Option<&Msaa>)>,
    instances: Res<ExtractedInstances>,
    gpu: Res<FacetGpuMeshes>,
    device: Res<RenderDevice>,
    mut texture_cache: ResMut<TextureCache>,
    mut stats: ResMut<FacetStats>,
) {
    let mut frame_stats = FacetStats::default();
    // Istanze che puntano a mesh in GPU.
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
            mesh,
            _pad: [0; 3],
        });
    }
    for (entity, view, target, msaa) in &views {
        if msaa.is_some_and(|m| m.samples() > 1) || resolved.is_empty() {
            commands.entity(entity).remove::<FacetViewResources>();
            continue;
        }
        let size = view.viewport.zw();
        let lod_scale = 0.5 * view.clip_from_view.y_axis.y * size.y as f32;
        let camera = view.world_from_view.translation();
        let mut visible: Vec<[u32; 4]> = Vec::new();
        for &(instance, mesh, world_from_local) in &resolved {
            let gpu_mesh = &gpu.meshes[mesh as usize];
            let (asset, first) = &gpu.assets[&gpu_mesh.asset];
            let index = mesh - first;
            // Nello spazio della mesh: con scala uniforme le distanze e gli
            // errori scalano insieme e l'errore proiettato non cambia.
            let local = world_from_local.inverse().transform_point3(camera);
            let lod = LodView { position: local, lod_scale, near: 1e-3 };
            let resident = vec![true; gpu_mesh.data.pages.len()];
            let selection = residency::select(&gpu_mesh.data, |p| asset.page_words(index, p), &resident, &lod);
            for (page, cluster) in selection.clusters {
                visible.push([instance, gpu_mesh.page_words[page as usize], cluster, 0]);
            }
        }
        frame_stats.views += 1;
        frame_stats.clusters += visible.len() as u64;
        let count = visible.len() as u32;
        if visible.is_empty() {
            visible.push([0; 4]);
        }
        let visible = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_visible_clusters"),
            contents: bytemuck::cast_slice(&visible),
            usage: BufferUsages::STORAGE,
        });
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
        commands.entity(entity).insert(FacetViewResources {
            visible,
            instances,
            count,
            visbuffer,
            dummy,
            size,
            format: target.main_texture_format(),
        });
    }
    *stats = frame_stats;
}

pub(crate) fn prepare_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &FacetViewResources)>,
    gpu: Res<FacetGpuMeshes>,
    pipelines: Option<ResMut<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    device: Res<RenderDevice>,
) {
    let (Some(mut pipelines), Some(pages), Some(mesh_info), Some(view_binding)) =
        (pipelines, gpu.pages.as_ref(), gpu.mesh_info.as_ref(), view_uniforms.uniforms.binding())
    else {
        return;
    };
    for (entity, resources) in &views {
        pipelines.resolve_pipeline(&pipeline_cache, resources.format);
        let raster = device.create_bind_group(
            "facet_raster",
            &pipeline_cache.get_bind_group_layout(&pipelines.raster_layout),
            &BindGroupEntries::with_indices((
                (0, pages.as_entire_binding()),
                (1, resources.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh_info.as_entire_binding()),
                (4, &resources.visbuffer.default_view),
                (5, view_binding.clone()),
            )),
        );
        let resolve = device.create_bind_group(
            "facet_resolve",
            &pipeline_cache.get_bind_group_layout(&pipelines.resolve_layout),
            &BindGroupEntries::with_indices((
                (0, pages.as_entire_binding()),
                (1, resources.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (6, &resources.visbuffer.default_view),
            )),
        );
        let clear = device.create_bind_group(
            "facet_clear",
            &pipeline_cache.get_bind_group_layout(&pipelines.clear_layout),
            &BindGroupEntries::with_indices(((7, &resources.visbuffer.default_view),)),
        );
        commands.entity(entity).insert(FacetViewBindGroups { raster, resolve, clear });
    }
}

// ---------------------------------------------------------------------------
// Passate.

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
    debug: Res<FacetDebugView>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, resources, bind_groups) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(&resolve_id) = pipelines.resolve.get(&resources.format) else { return };
    let (Some(clear), Some(raster), Some(resolve)) = (
        pipeline_cache.get_compute_pipeline(pipelines.clear),
        pipeline_cache.get_render_pipeline(pipelines.raster),
        pipeline_cache.get_render_pipeline(resolve_id),
    ) else {
        return;
    };
    if resources.count == 0 {
        return;
    }

    ctx.command_encoder().push_debug_group("facet");
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_clear"), timestamp_writes: None });
        pass.set_pipeline(clear);
        pass.set_immediates(0, bytemuck::bytes_of(&resources.size));
        pass.set_bind_group(0, &bind_groups.clear, &[]);
        pass.dispatch_workgroups(resources.size.x.div_ceil(16), resources.size.y.div_ceil(16), 1);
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
        pass.set_bind_group(0, &bind_groups.raster, &[view_offset.offset]);
        pass.draw(0..RASTER_VERTICES, 0..resources.count);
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
