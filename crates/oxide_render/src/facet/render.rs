//! Render world side of Facet.
//!
//! - All the pages of the loaded assets sit in a single buffer of words;
//!   hierarchies, page tables and group availability bits in buffers
//!   next to it (the M8 streaming will only change the residency).
//! - Culling (M4, M6): compute passes over instances, hierarchy level by
//!   level and clusters choose the DAG cut on the GPU, in two passes for
//!   occlusion: the first uses the depth pyramid (HZB) of the previous
//!   frame, the second retests what the first considered hidden against
//!   a pyramid of the current depth. With `--facet-cpu-cut` the cut is
//!   chosen by the CPU instead ([`residency::select`]): used for comparison.
//! - Raster (M3, M5): software in compute for the small clusters, hardware for
//!   the others; both write to the 64-bit visibility buffer with `atomicMax`.
//! - Resolve: a full-screen pass writes depth and color into the
//!   view, after the main opaque pass, respecting the depth of the
//!   other meshes. After the resolve the pyramid for the next frame is built.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use oxide_platform::time::Instant;

use bevy::render::diagnostic::RecordDiagnostics;
use bevy::asset::{AssetEvent, AssetId, embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::CORE_3D_DEPTH_FORMAT;
use bevy::core_pipeline::deferred::{DEFERRED_LIGHTING_PASS_ID_FORMAT, DEFERRED_PREPASS_FORMAT};
use bevy::core_pipeline::prepass::{MOTION_VECTOR_PREPASS_FORMAT, NORMAL_PREPASS_FORMAT, ViewPrepassTextures};
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::system::SystemParam;
use bevy::math::{Affine3A, Mat4, UVec2};
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, texture_2d_array, texture_depth_2d,
    texture_storage_2d, uniform_buffer,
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
use super::far_shadows::{self, FarCascades, FarShadowMaps};
use super::core::format::PAGE_BYTES;
use super::streaming::{Loader, REQUEST_CAPACITY, Streaming};
use super::{FacetDebugView, FacetStats};
use crate::ground::GroundBindings;
use crate::virtual_texture::stream::{FIRST_FACET_BINDING, VirtualTextureBindings};
use crate::view_style::ViewStyle;
use crate::virtual_shadows::{Rest, same_place};

mod virtual_shadows;

pub(crate) use virtual_shadows::{VirtualCasters, VirtualPipelines, prepare_virtual_shadow_groups};

/// `MODE_WIREFRAME` of `facet.wesl`: not a debug view, the camera chooses it.
const MODE_WIREFRAME: u32 = 11;

/// Instance not to be drawn (free spot in the buffer).
pub(crate) const NO_MESH: u32 = u32::MAX;

/// Vertices per instance of the hardware raster: 128 triangles × 3.
const RASTER_VERTICES: u32 = 128 * 3;

// Capacities and layout of the arguments: they must match `cull.wesl`.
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

// Raster of the Masked graph materials: they must match `bins.wesl`.
/// Words of the groups buffer: draw arguments, starts, cursors, touches.
const BINS_WORDS: u64 = 388;
/// Bytes of the draw arguments (4 words per group).
const BIN_DRAW_BYTES: u64 = super::material::MAX_RASTER_BINS as u64 * 16;
/// Masked material clusters per pass.
const BINNED_CAPACITY: u64 = 1 << 20;
/// Workgroup of `bin_count` and `bin_scatter`.
const BIN_WORKGROUPS: u32 = 256;

/// Material index per pixel, as depth (spec: shading bin).
const MATERIAL_DEPTH_FORMAT: TextureFormat = TextureFormat::Depth16Unorm;

pub(crate) fn register_shaders(app: &mut App) {
    embedded_asset!(app, "shaders/facet.wesl");
    embedded_asset!(app, "shaders/cull.wesl");
    embedded_asset!(app, "shaders/bins.wesl");
    embedded_asset!(app, "shaders/hzb.wesl");
}

/// Cut chosen by the CPU instead of the GPU (`--facet-cpu-cut`), for comparison.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct CpuCut(pub bool);

/// Raster forced for comparisons (`--facet-raster sw|hw`): 0 automatic, 1 only
/// software (where possible), 2 only hardware.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct RasterChoice(pub u32);

/// Occlusion off (`--facet-no-occlusion`): to check that nothing changes.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct NoOcclusion(pub bool);

/// Page prefetch (`--facet-no-prefetch` turns it off): the traversal
/// also asks for the pages with projected error between [`PREFETCH_THRESHOLD`] and
/// one pixel, that is those that would be needed with the camera up to 1/threshold times
/// closer.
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
// Pipelines.

#[derive(Resource)]
pub(crate) struct FacetPipelines {
    raster_layout: BindGroupLayoutDescriptor,
    resolve_layout: BindGroupLayoutDescriptor,
    clear_layout: BindGroupLayoutDescriptor,
    cull_layout: BindGroupLayoutDescriptor,
    hzb_first_layout: BindGroupLayoutDescriptor,
    hzb_next_layout: BindGroupLayoutDescriptor,
    /// Groups of the Masked graph raster (`bins.wesl`).
    bins_layout: BindGroupLayoutDescriptor,
    bin_count: CachedComputePipelineId,
    bin_offsets: CachedComputePipelineId,
    bin_scatter: CachedComputePipelineId,
    clear: CachedComputePipelineId,
    textured: TexturedPipelines,
    /// The same for the virtual textures, from the first one on ([`Self::tiled`]): who has none
    /// does not pay for them.
    tiled: OnceLock<TexturedPipelines>,
    /// The software raster's depth of a light view into its shadow map.
    shadow_resolve: CachedRenderPipelineId,
    shadow_resolve_layout: BindGroupLayoutDescriptor,
    /// A far cascade drawn in an earlier frame, into the shadow map.
    far_shadow: CachedRenderPipelineId,
    far_shadow_layout: BindGroupLayoutDescriptor,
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
    /// Group 1 of the pass of a graph material.
    graph_layout: BindGroupLayoutDescriptor,
    /// Group 1 of the raster: alpha mask (a binding array cannot sit in
    /// group 0, which has the view uniform at a dynamic offset).
    alpha_layout: BindGroupLayoutDescriptor,
    deferred_layout: BindGroupLayoutDescriptor,
    /// Which mips the materials need (`texture_feedback.rs`).
    texture_feedback: CachedComputePipelineId,
    resolve_depth: CachedRenderPipelineId,
    resolve_material: CachedRenderPipelineId,
    resolve: HashMap<TextureFormat, CachedRenderPipelineId>,
    shader: Handle<Shader>,
    cull_shader: Handle<Shader>,
    /// The pipelines that draw into the pages of a virtual shadow map, from the first one on.
    virtual_shadows: OnceLock<VirtualPipelines>,
    fullscreen: VertexState,
}

/// The pipelines that read the textures of the standard materials.
struct TexturedPipelines {
    raster: CachedRenderPipelineId,
    raster_software: CachedComputePipelineId,
    /// Depth-only raster in the shadow maps: perspective and orthographic
    /// (without depth clipping, like Bevy's cascades).
    shadow: [CachedRenderPipelineId; 2],
    /// One variant per G-buffer: bit 0 normal prepass, bit 1 motion vector.
    material: [CachedRenderPipelineId; 4],
}

impl TexturedPipelines {
    /// `raster`, `resolve`: group 0; `alpha`, `material`: group 1. `tiles`: some of the
    /// textures may be virtual.
    fn queue(
        cache: &PipelineCache,
        shader: &Handle<Shader>,
        [raster, resolve, alpha, material]: [&BindGroupLayoutDescriptor; 4],
        tiles: bool,
    ) -> Self {
        let shader_defs: Vec<bevy::shader::ShaderDefVal> = if tiles { vec!["VIRTUAL_TEXTURES".into()] } else { Vec::new() };
        let layout = vec![raster.clone(), alpha.clone()];
        let vertex = VertexState { shader: shader.clone(), entry_point: Some("raster_vertex".into()), ..default() };
        let fragment = |entry: &'static str, targets| {
            Some(FragmentState { shader: shader.clone(), shader_defs: shader_defs.clone(), entry_point: Some(entry.into()), targets, ..default() })
        };
        Self {
            raster: cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("facet_raster_hardware".into()),
                layout: layout.clone(),
                immediate_size: 8,
                vertex: vertex.clone(),
                fragment: fragment(
                    "raster_fragment",
                    vec![Some(ColorTargetState { format: TextureFormat::R8Uint, blend: None, write_mask: ColorWrites::empty() })],
                ),
                ..default()
            }),
            raster_software: cache.queue_compute_pipeline(ComputePipelineDescriptor {
                label: Some("facet_raster_software".into()),
                layout: layout.clone(),
                immediate_size: 8,
                shader: shader.clone(),
                shader_defs: shader_defs.clone(),
                entry_point: Some("raster_software".into()),
                ..default()
            }),
            shadow: [false, true].map(|unclipped| {
                cache.queue_render_pipeline(RenderPipelineDescriptor {
                    label: Some("facet_shadow".into()),
                    layout: layout.clone(),
                    immediate_size: 8,
                    vertex: vertex.clone(),
                    primitive: PrimitiveState { unclipped_depth: unclipped, ..default() },
                    depth_stencil: Some(shadow_depth_state()),
                    // Only the alpha test: the pipeline writes the depth.
                    fragment: fragment("shadow_fragment", vec![]),
                    ..default()
                })
            }),
            material: [0usize, 1, 2, 3].map(|variant| {
                let mut pipeline = material_pipeline(resolve, material, shader, shader, "material_fragment", variant);
                if let Some(fragment) = &mut pipeline.fragment {
                    fragment.shader_defs = shader_defs.clone();
                }
                cache.queue_render_pipeline(pipeline)
            }),
        }
    }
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
    let ground = |filterable| texture_2d_array(TextureSampleType::Float { filterable });
    // The tiles of the virtual textures: a mask may be in one, and so are the materials.
    let tiles = VirtualTextureBindings::layout(FIRST_FACET_BINDING, ShaderStages::FRAGMENT.union(ShaderStages::COMPUTE));
    let mut raster_layout = BindGroupLayoutDescriptor::new(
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
                (56, read()),
                (57, read()),
                (50, read()),
                (51, sampler(SamplerBindingType::Filtering)),
                (52, ground(true)),
            ),
        ),
    );
    raster_layout.entries.extend_from_slice(&tiles);
    let bins_layout = BindGroupLayoutDescriptor::new(
        "facet_bins_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::COMPUTE,
            ((1, read()), (2, read()), (16, read()), (20, read()), (33, write()), (34, write())),
        ),
    );
    let mut resolve_layout = BindGroupLayoutDescriptor::new(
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
                (56, read()),
                (57, read()),
                (50, read()),
                (51, sampler(SamplerBindingType::Filtering)),
                (52, ground(true)),
                (53, ground(false)),
                (54, ground(true)),
                (55, ground(true)),
                (58, ground(true)),
                (59, sampler(SamplerBindingType::Filtering)),
            ),
        ),
    );
    resolve_layout.entries.extend_from_slice(&tiles);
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
                (36, read()),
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
    // Deferred G-buffer (M7): depth, material index, materials.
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
    let far_shadow_layout = BindGroupLayoutDescriptor::new(
        "facet_far_shadow_layout",
        &BindGroupLayoutEntries::with_indices(ShaderStages::FRAGMENT, ((36, texture_depth_2d()),)),
    );
    let far_shadow = pipeline_cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("facet_far_shadow".into()),
        layout: vec![far_shadow_layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        depth_stencil: Some(shadow_depth_state()),
        fragment: Some(FragmentState { shader: shader.clone(), entry_point: Some("copy_far_shadow".into()), ..default() }),
        ..default()
    });
    let material_layout = super::material::material_layout();
    let alpha_layout = super::material::alpha_layout();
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
    let textured =
        TexturedPipelines::queue(&pipeline_cache, &shader, [&raster_layout, &resolve_layout, &alpha_layout, &material_layout], false);
    commands.insert_resource(FacetPipelines {
        clear: compute("facet_clear", &clear_layout, &shader, "clear", 8),
        textured,
        tiled: OnceLock::new(),
        shadow_resolve,
        shadow_resolve_layout,
        far_shadow,
        far_shadow_layout,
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
        texture_feedback: pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some("facet_texture_feedback".into()),
            layout: vec![resolve_layout.clone(), super::texture_feedback::layout()],
            immediate_size: 8,
            shader: shader.clone(),
            entry_point: Some("texture_feedback".into()),
            ..default()
        }),
        resolve_depth,
        resolve_material,
        material_layout,
        graph_layout: super::material::graph_layout(),
        alpha_layout,
        deferred_layout,
        raster_layout,
        resolve_layout,
        clear_layout,
        cull_layout,
        hzb_first_layout,
        hzb_next_layout,
        resolve: HashMap::new(),
        shader,
        cull_shader,
        virtual_shadows: OnceLock::new(),
        fullscreen: fullscreen.to_vertex_state(),
    });
}

/// Depth of the shadow maps, like Bevy's cascades.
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
                // Group 1: the materials, for the cost of each one (Shader Complexity).
                layout: vec![self.resolve_layout.clone(), self.alpha_layout.clone()],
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
// Assets and instances.

/// A Facet mesh loaded on the GPU.
struct GpuMesh {
    asset: AssetId<FacetAsset>,
    /// Index of the mesh in the asset.
    index: u32,
    data: Arc<MeshData>,
}

/// Per-mesh info in the shaders (48 bytes, `MeshInfo` in WGSL).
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
    /// Levels of the deepest hierarchy: how many `cull_nodes` passes.
    depth: u32,
    dirty: bool,
    /// Grows when the meshes are renumbered.
    revision: u64,
    streaming: Option<Streaming>,
}

impl FacetGpuMeshes {
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Index in the shaders of a mesh already on the GPU.
    pub(crate) fn mesh_index(&self, asset: AssetId<FacetAsset>, mesh: u32) -> Option<u32> {
        let (asset, first) = self.assets.get(&asset)?;
        let index = first + mesh;
        ((mesh as usize) < asset.meshes.len() && (index as usize) < self.meshes.len()).then_some(index)
    }

    pub(crate) fn mesh_aabb(&self, mesh: u32) -> Option<(Vec3, Vec3)> {
        let m = self.meshes.get(mesh as usize)?;
        Some((Vec3::from_array(m.data.aabb_min), Vec3::from_array(m.data.aabb_max)))
    }
}

struct MeshBuffers {
    pages: Buffer,
    mesh_info: Buffer,
    nodes: Buffer,
    page_table: Buffer,
    group_bits: Buffer,
    /// Arguments all zero: the "previous pass" of pass 1.
    zero_args: Buffer,
    /// Streaming: page requests and usage, read by the CPU.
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
    /// The entity in the game world (the selection outline looks for it).
    entity: Entity,
    asset: AssetId<FacetAsset>,
    mesh: u32,
    world_from_local: Affine3A,
    /// Transform of the previous frame, for the motion vectors (same as
    /// the current one at the first frame of the instance).
    previous_world_from_local: Affine3A,
    /// It moves, or did a moment ago: the shadow maps that stay do not hold it
    /// (`far_shadows.rs`).
    moving: bool,
    /// It has moved and not rested since ([`Rest`]), with the virtual shadow maps on: their
    /// pages that stand still do not hold it, and it is drawn at every frame into those of
    /// what moves (`docs/virtual-shadow-maps.md`). It stays among those written at every frame.
    moved: bool,
    material: super::material::InstanceMaterial,
    /// Views draw only the instances with a layer in common (like Bevy).
    layers: RenderLayers,
    /// The vertex colours painted on it.
    paint: Option<std::sync::Arc<crate::vertex_paint::PaintColors>>,
}

/// An instance that is written at every frame.
struct Live {
    instance: ExtractedInstance,
    /// For how many frames it has not moved.
    still: u32,
    /// How many it takes to put it back among what stands still, once it has moved.
    rest: Rest,
    /// The frame it was last looked at in.
    seen: u32,
}

/// The instances that are written at every frame: what moves or did a moment ago, what is
/// painted, what only some views see. All the others stand still, and are written once
/// (`settled.rs`).
#[derive(Resource, Default)]
pub(crate) struct ExtractedInstances {
    live: EntityHashMap<Live>,
    frame: u32,
    /// The virtual shadow maps are on: what moves is told apart until it has rested.
    keeps_moved: bool,
    /// Those that rested, since when and after how long: who moves again soon waits longer.
    rested: EntityHashMap<(u32, Rest)>,
    /// Instances that stand still and appeared, and those that stood still and went away,
    /// changed or began to move, as they were: what the virtual shadow maps hold is not that.
    changes: Vec<StillChange>,
}

/// An instance that stands still and is not as the virtual shadow maps have it.
struct StillChange {
    asset: AssetId<FacetAsset>,
    mesh: u32,
    world_from_local: Affine3A,
    material: super::material::InstanceMaterial,
    /// It is there from now on; if not, it was there until now.
    appeared: bool,
}

/// More instances than this that change at a time are not followed one by one.
const MOST_STILL_CHANGES: usize = 4096;

/// Instances that go back among what stands still in a frame, at most. They are drawn over what
/// the pages hold in the same frame, as anything that appears: a heap that comes to rest does it
/// a little at a time, far from where the changes are too many to be followed one by one.
const MOST_RESTED: usize = 64;

impl ExtractedInstances {
    pub(crate) fn materials(&self) -> impl Iterator<Item = super::material::InstanceMaterial> + '_ {
        self.live.values().map(|live| live.instance.material)
    }

    /// In every view those that have moved come last, and the moving ones last among them:
    /// each a range of its own.
    fn in_order(&self) -> Vec<&ExtractedInstance> {
        let mut all: Vec<&ExtractedInstance> = self.live.values().map(|live| &live.instance).collect();
        all.sort_unstable_by_key(|instance| (instance.moved, instance.moving, instance.entity));
        all
    }

    /// An instance that stands still is not as the shadow maps that stay have it.
    fn changes(&mut self, asset: AssetId<FacetAsset>, mesh: u32, world_from_local: Affine3A, material: super::material::InstanceMaterial, appeared: bool) {
        // With the virtual shadow maps off nobody asks, and what moves would say it at every
        // frame. (On, more than so many is a level that loads: nobody follows them one by one.)
        if self.keeps_moved && self.changes.len() < MOST_STILL_CHANGES {
            self.changes.push(StillChange { asset, mesh, world_from_local, material, appeared });
        }
    }

    /// An instance is gone.
    fn forget(&mut self, entity: Entity, bulk: &mut super::bulk::BulkInstances) {
        let live = self.live.remove(&entity).map(|live| live.instance);
        self.rested.remove(&entity);
        let still = bulk.lift(entity);
        if let Some(instance) = live.filter(|instance| !instance.moved) {
            self.changes(instance.asset, instance.mesh, instance.world_from_local, instance.material, false);
        } else if let Some(still) = still {
            self.changes(still.asset, still.mesh, still.world_from_local, still.material, false);
        }
    }
}

type InstanceParts = (
    &'static FacetMesh3d,
    &'static GlobalTransform,
    &'static InheritedVisibility,
    Option<&'static bevy::pbr::MeshMaterial3d<bevy::pbr::StandardMaterial>>,
    Option<&'static bevy::pbr::MeshMaterial3d<crate::material_graph::GraphMaterialAsset>>,
    Option<&'static RenderLayers>,
    Option<&'static crate::vertex_paint::PaintedVertices>,
);

type InstanceChanged = Or<(
    Changed<FacetMesh3d>,
    Changed<GlobalTransform>,
    Changed<InheritedVisibility>,
    Changed<bevy::pbr::MeshMaterial3d<bevy::pbr::StandardMaterial>>,
    Changed<bevy::pbr::MeshMaterial3d<crate::material_graph::GraphMaterialAsset>>,
    Changed<RenderLayers>,
    Changed<crate::vertex_paint::PaintedVertices>,
)>;

/// Whoever loses one of these is looked at again.
#[derive(SystemParam)]
pub(crate) struct InstanceLosses<'w, 's> {
    mesh: Extract<'w, 's, RemovedComponents<'static, 'static, FacetMesh3d>>,
    material: Extract<'w, 's, RemovedComponents<'static, 'static, bevy::pbr::MeshMaterial3d<bevy::pbr::StandardMaterial>>>,
    graph: Extract<'w, 's, RemovedComponents<'static, 'static, bevy::pbr::MeshMaterial3d<crate::material_graph::GraphMaterialAsset>>>,
    layers: Extract<'w, 's, RemovedComponents<'static, 'static, RenderLayers>>,
    paint: Extract<'w, 's, RemovedComponents<'static, 'static, crate::vertex_paint::PaintedVertices>>,
}

/// Looks at the instances that changed since the last frame, and at those that are written at
/// every one.
pub(crate) fn extract_instances(
    changed: Extract<Query<(Entity, InstanceParts), InstanceChanged>>,
    all: Extract<Query<InstanceParts>>,
    mut losses: InstanceLosses,
    debug: Extract<Option<Res<FacetDebugView>>>,
    cpu_cut: Res<CpuCut>,
    virtual_shadows: Option<Res<crate::virtual_shadows::VirtualShadowSettings>>,
    mut instances: ResMut<ExtractedInstances>,
    mut bulk: ResMut<super::bulk::BulkInstances>,
    mut commands: Commands,
) {
    let (instances, bulk) = (&mut *instances, &mut *bulk);
    instances.frame = instances.frame.wrapping_add(1);
    instances.keeps_moved = virtual_shadows.is_some_and(|settings| settings.enabled);
    let look = |entity: Entity, (mesh, transform, visibility, material, graph_material, layers, paint): <InstanceParts as bevy::ecs::query::QueryData>::Item<'_, '_>, instances: &mut ExtractedInstances, bulk: &mut super::bulk::BulkInstances| {
        if !visibility.get() {
            instances.forget(entity, bulk);
            return;
        }
        let world_from_local = transform.affine();
        let instance = ExtractedInstance {
            entity,
            asset: mesh.asset.id(),
            mesh: mesh.mesh,
            world_from_local,
            previous_world_from_local: world_from_local,
            moving: false,
            moved: false,
            material: super::material::instance_material(material, graph_material),
            layers: layers.cloned().unwrap_or_default(),
            paint: paint.map(|paint| paint.0.clone()),
        };
        instances.look_at(instance, bulk, !cpu_cut.0);
    };
    for (entity, parts) in &changed {
        look(entity, parts, instances, bulk);
    }
    let lost: Vec<Entity> = losses.mesh.read().chain(losses.material.read()).chain(losses.graph.read()).chain(losses.layers.read()).chain(losses.paint.read()).collect();
    // Besides, one page at a time, whoever is gone without a word: a frame that was not drawn.
    let watched = bulk.settled.look_over().into_iter().filter(|entity| !all.contains(*entity));
    for entity in lost.into_iter().chain(watched) {
        match all.get(entity) {
            Ok(parts) => look(entity, parts, instances, bulk),
            Err(_) => instances.forget(entity, bulk),
        }
    }
    instances.rest(bulk, !cpu_cut.0);
    commands.insert_resource(debug.as_deref().copied().unwrap_or_default());
}

impl ExtractedInstances {
    /// An instance that is new, or changed: it is written at every frame if it moved, and once
    /// if it stands still.
    fn look_at(&mut self, mut instance: ExtractedInstance, bulk: &mut super::bulk::BulkInstances, settle: bool) {
        let entity = instance.entity;
        // Written again with another last digit, it is where it was.
        let was_at = self.live.get(&entity).map(|live| live.instance.world_from_local).or_else(|| bulk.settled.get(entity).map(|still| still.world_from_local));
        if let Some(was_at) = was_at.filter(|was_at| same_place(was_at, &instance.world_from_local)) {
            instance.world_from_local = was_at;
        }
        let mut rest = self.live.get(&entity).map_or(Rest::default(), |live| live.rest);
        // As it was: where, for how long, whether it had moved, and what.
        let before = match self.live.get(&entity) {
            Some(live) => Some((live.instance.world_from_local, live.still.saturating_add(1), live.instance.moved, (live.instance.asset, live.instance.mesh, live.instance.material))),
            None => bulk.settled.get(entity).map(|still| (still.world_from_local, far_shadows::MEMORY, false, (still.asset, still.mesh, still.material))),
        };
        let still = match before {
            Some((before, still, ..)) => {
                instance.previous_world_from_local = before;
                if before == instance.world_from_local { still } else { 0 }
            }
            // It has just appeared: it was not anywhere else.
            None => far_shadows::MEMORY,
        };
        if still == 0 && let Some((since, before)) = self.rested.remove(&entity) {
            rest = before.broken(self.frame.wrapping_sub(since));
        }
        instance.moving = still < far_shadows::MEMORY;
        instance.moved = self.keeps_moved && (still == 0 || before.is_some_and(|(_, _, moved, ..)| moved));
        // What stood still and is not as it was, and what stands still and is new.
        let as_before = before.is_some_and(|(world_from_local, _, moved, what)| {
            moved == instance.moved && world_from_local == instance.world_from_local && what == (instance.asset, instance.mesh, instance.material)
        });
        if !as_before {
            if let Some((world_from_local, _, false, (asset, mesh, material))) = before {
                self.changes(asset, mesh, world_from_local, material, false);
            }
            if !instance.moved {
                self.changes(instance.asset, instance.mesh, instance.world_from_local, instance.material, true);
            }
        }
        if settle && instance.can_settle() && bulk.settle(instance.settled()) {
            self.live.remove(&entity);
            return;
        }
        bulk.lift(entity);
        self.live.insert(entity, Live { instance, still, rest, seen: self.frame });
    }

    /// The instances that nothing happened to in this frame: those that have been still for
    /// long enough are written once and for all.
    fn rest(&mut self, bulk: &mut super::bulk::BulkInstances, settle: bool) {
        let frame = self.frame;
        if frame.is_multiple_of(1024) {
            self.rested.retain(|_, (since, rest)| !rest.forgotten(frame.wrapping_sub(*since)));
        }
        let mut room = MOST_RESTED.saturating_sub(self.changes.len());
        self.live.retain(|entity, live| {
            if live.seen != frame {
                live.instance.previous_world_from_local = live.instance.world_from_local;
                live.still = live.still.saturating_add(1);
                live.instance.moving = live.still < far_shadows::MEMORY;
            }
            // With the virtual shadow maps off nothing is told apart for having moved.
            live.instance.moved &= self.keeps_moved;
            if live.instance.moved && live.still >= live.rest.frames() && room > 0 {
                room -= 1;
                let ExtractedInstance { asset, mesh, world_from_local, material, .. } = live.instance;
                live.instance.moved = false;
                self.rested.insert(*entity, (frame, live.rest));
                self.changes.push(StillChange { asset, mesh, world_from_local, material, appeared: true });
            }
            !(settle && live.instance.can_settle() && bulk.settle(live.instance.settled()))
        });
    }
}

impl ExtractedInstance {
    /// Every view sees it, and it is what it is written as.
    fn can_settle(&self) -> bool {
        !self.moving && !self.moved && self.paint.is_none() && self.layers == RenderLayers::default()
    }

    fn settled(&self) -> super::settled::Still {
        super::settled::Still { entity: self.entity, asset: self.asset, mesh: self.mesh, world_from_local: self.world_from_local, material: self.material }
    }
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

/// Rebuilds the mesh buffers when the assets change: hierarchies,
/// root pages, empty pool, page table and group bits.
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
    // Never larger than one binding of this GPU, the root pages included.
    let binding = device.limits().max_storage_buffer_binding_size as u64;
    let slots = pool.slots().min((binding * 9 / 10 / PAGE_BYTES as u64) as u32);
    let mut streaming = Streaming::new(sources, slots, loader);
    let pages = device.create_buffer(&BufferDescriptor {
        label: Some("facet_pages"),
        size: streaming.total_words().max(1) * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    for (word, data) in streaming.root_uploads() {
        queue.write_buffer(&pages, word as u64 * 4, bytemuck::cast_slice(&data));
    }
    // What was already there of the other meshes is copied from where it was.
    if let (Some(before), Some(buffers)) = (&gpu.streaming, &gpu.buffers) {
        let moved = streaming.take_over(before);
        streaming.poll();
        if !moved.is_empty() {
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("facet_pages_stay") });
            for (from, to) in moved {
                encoder.copy_buffer_to_buffer(&buffers.pages, from as u64 * 4, &pages, to as u64 * 4, PAGE_BYTES as u64);
            }
            queue.submit([encoder.finish()]);
        }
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
        "Facet: {} meshes on the GPU, {:.1} M source triangles, {} pages, pool {} slots ({} MiB), hierarchy depth {}",
        gpu.meshes.len(),
        triangles as f64 / 1e6,
        streaming.page_count(),
        streaming.stats.pool_slots,
        streaming.stats.pool_slots as usize * PAGE_BYTES / (1024 * 1024),
        gpu.depth
    );
    gpu.streaming = Some(streaming);
}

/// Largest size of the streaming page pool in MiB (`--facet-pool-mib`): a scene with
/// less than that takes what it needs. When the pages in sight do not fit, what is
/// near stays at its coarse levels: blades of grass a hand wide at the viewer's feet.
#[derive(Resource, Clone, Copy)]
pub(crate) struct PoolSize(pub u32);

impl PoolSize {
    fn slots(&self) -> u32 {
        (self.0 as u64 * 1024 * 1024 / PAGE_BYTES as u64) as u32
    }
}

/// GPU returns for the streaming, waiting to be processed.
#[derive(Resource, Default)]
pub(crate) struct StreamingFeedback(Vec<Vec<u8>>);

/// Page reads on the render thread (`--facet-sync-streaming`), for
/// comparison with those on the I/O threads.
#[derive(Resource, Clone, Copy, Default)]
pub(crate) struct SyncStreaming(pub bool);

/// Every frame: collects the pages read by the I/O threads, processes the last
/// GPU return (page requests and usage) starting new
/// reads, installs the ready pages, updates the table and group bits.
pub(crate) fn update_streaming(
    mut gpu: ResMut<FacetGpuMeshes>,
    mut feedback: ResMut<StreamingFeedback>,
    mut shadow_changes: ResMut<crate::virtual_shadows::ShadowChanges>,
    queue: Res<RenderQueue>,
) {
    let start = Instant::now();
    let gpu = &mut *gpu;
    let (Some(streaming), Some(buffers)) = (gpu.streaming.as_mut(), gpu.buffers.as_ref()) else {
        feedback.0.clear();
        return;
    };
    // The requests are zeroed at every frame; the usage stays (it is a frame stamp).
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
        // What the virtual shadow maps drew without this detail has the shape of a coarser one.
        shadow_changes.everywhere();
    }
    if streaming.take_changed() {
        queue.write_buffer(&buffers.page_table, 0, bytemuck::cast_slice(&streaming.page_table));
        queue.write_buffer(&buffers.group_bits, 0, bytemuck::cast_slice(&streaming.group_bits));
    }
    streaming.worst_frame = streaming.worst_frame.max(start.elapsed());
}

// ---------------------------------------------------------------------------
// Views.

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuInstance {
    pub world_from_local: [[f32; 4]; 4],
    pub local_from_world: [[f32; 4]; 4],
    pub mesh: u32,
    /// Material, disappearance distance (bits of an f32), wind and shadow
    /// (see `bulk.rs`): normal instances only use the first.
    pub _pad: [u32; 3],
}

/// `Occlusion` in `cull.wesl` (144 bytes).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuOcclusion {
    clip_from_world: [[f32; 4]; 4],
    viewport: [f32; 2],
    enabled: u32,
    pass_index: u32,
    levels: u32,
    frustum_planes: u32,
    /// Prefetch threshold in pixels (0 = off), see `cull.wesl`.
    prefetch_threshold: f32,
    /// 1: the projected error is the smaller of the ones from `lod_camera` and
    /// from `camera` (shadow views).
    lod_with_camera: u32,
    /// Position and scale the LOD is chosen with, see [`lod_camera`].
    lod_camera: [f32; 4],
    /// The main camera, like `lod_camera`: draw distance of the bulk
    /// instances, and the second LOD of the shadow views.
    camera: [f32; 4],
    /// See [`ShadowOptions::plant_reach`]; only the shadow views read it.
    plant_reach: f32,
    /// In a virtual shadow map (`render/virtual_shadows.rs`): the instances that move by
    /// themselves, the first and how many. They are drawn at every frame.
    moving_first: u32,
    moving_count: u32,
    _pad: f32,
}

/// Depth pyramid of a view: two textures that alternate (the one
/// of the previous frame and the one of this frame).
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

/// Buffers of a view that persist from one frame to the next.
struct ViewBuffers {
    queue_a: Buffer,
    queue_b: Buffer,
    leaves: Buffer,
    visible: Buffer,
    /// Arguments of the two culling passes.
    args: [Buffer; 2],
    /// Copies of `args` used as indirect arguments: the same buffer cannot
    /// be storage and indirect in the same dispatch.
    indirect: [Buffer; 2],
    occlusion: [Buffer; 2],
    post_instances: Buffer,
    post_slots: Buffer,
    post_clusters: Buffer,
    /// Groups of the Masked graph raster (`bins.wesl`), with the copy of the
    /// draw arguments and the cluster indices per group.
    bins: Buffer,
    bin_indirect: Buffer,
    binned: Buffer,
    hzb: Option<Hzb>,
    /// Frames counted for this view: the parity chooses the pyramid texture.
    frame: u64,
    /// View of the previous frame, with which the previous pyramid was built.
    previous_clip_from_world: Option<Mat4>,
    /// View (without jitter) of the previous frame for the motion vectors: unlike
    /// the one above it is not reset when the pyramid changes.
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
    /// Shared between views: first the bulk instances, then those of each view.
    instances: Buffer,
    /// `clip_from_local` of the previous frame per instance (motion vectors),
    /// after two entries for the bulk instances.
    previous_instances: Buffer,
    /// The instances to examine for this view.
    blocks: InstanceBlocks,
    /// Whether this view draws bulk foliage instances (for shadow culling).
    uses_bulk: bool,
    /// `(first, count)` of this view's dynamic `FacetMesh3d` instances.
    dynamic_range: (u32, u32),
    /// How many of them move: the last ones.
    moving: u32,
    /// How many of them have moved (`ExtractedInstance::moved`): the last ones, the
    /// moving ones among them.
    moved: u32,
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
    /// Texture of the pyramid: the one of the previous frame and the one of this.
    hzb_previous: usize,
    hzb_levels: Vec<UVec2>,
    /// What the selection outline needs to find the instances in the picture.
    pub(crate) outline: FacetOutlineSource,
}

/// The instances of a view as the visibility buffer numbers them, for the
/// selection outline (`crate::outline`): a pixel of the buffer names a
/// cluster of `visible`, whose `x` is the index of the instance.
pub(crate) struct FacetOutlineSource {
    pub visible: Buffer,
    /// Index of the first instance of the view (after the bulk ones).
    pub first: u32,
    /// The game entity of each instance of the view, from `first`. The ones that stand still
    /// are in `Settled`.
    pub entities: Vec<Entity>,
    /// The bulk instances of each entity with `FacetInstances`.
    pub bulk: Vec<(Entity, std::ops::Range<u32>)>,
}

impl FacetViewResources {
    pub(crate) fn visbuffer(&self) -> &TextureView {
        &self.visbuffer.default_view
    }

    pub(crate) fn size(&self) -> UVec2 {
        self.size
    }

    /// The view sees the instances that stay (`bulk.rs`, `settled.rs`).
    pub(crate) fn sees_bulk(&self) -> bool {
        self.uses_bulk
    }

    fn hzb_current(&self) -> usize {
        1 - self.hzb_previous
    }
}

#[derive(Component)]
pub(crate) struct FacetViewBindGroups {
    raster: [BindGroup; 2],
    /// The groups of the Masked graph raster, per pass.
    bins: [BindGroup; 2],
    resolve: BindGroup,
    clear: BindGroup,
    cull: [BindGroup; 2],
    /// Construction of this frame's pyramid: level 0 with and without the
    /// visibility buffer (before and after the resolve), then one group per level.
    hzb_first: BindGroup,
    hzb_next: Vec<BindGroup>,
    /// For `resolve_material`: like `resolve` plus the view's depth.
    deferred: BindGroup,
}

/// Initial arguments of a pass: empty dispatches with y = z = 1, draws of
/// [`RASTER_VERTICES`] vertices and no instances.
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

/// View resources; with `--facet-cpu-cut` also the cut chosen on the CPU.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_views(
    mut commands: Commands,
    views: Query<(Entity, &ExtractedView, &ViewTarget, Option<&Msaa>, Option<&RenderLayers>)>,
    (mut instances, mut shadow_changes): (ResMut<ExtractedInstances>, ResMut<crate::virtual_shadows::ShadowChanges>),
    gpu: Res<FacetGpuMeshes>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut texture_cache: ResMut<TextureCache>,
    mut cache: ResMut<FacetViewBufferCache>,
    (cpu_cut, no_occlusion, prefetch, pixel_error): (Res<CpuCut>, Res<NoOcclusion>, Res<Prefetch>, Res<PixelError>),
    mut stats: ResMut<FacetStats>,
    mut materials: ResMut<super::material::FacetMaterials>,
    extracted_materials: Res<super::material::ExtractedMaterials>,
    (mut bulk, mut paint): (ResMut<super::bulk::BulkInstances>, ResMut<super::paint::PaintBuffers>),
    wind: Res<super::bulk::ExtractedFacetWind>,
    time: Option<Res<Time>>,
) {
    let mut frame_stats = FacetStats::default();
    let mut gpu_instances = Vec::new();
    let mut previous_world = Vec::new();
    materials.clear();
    let time = time.map_or([0.0; 2], |t| [t.elapsed_secs_wrapped(), t.elapsed_secs_wrapped() - t.delta_secs()]);
    let main_camera = views
        .iter()
        .filter(|(_, _, _, _, layers)| layers.is_none_or(|l| l.intersects(&RenderLayers::default())))
        .max_by_key(|(_, view, ..)| {
            let size = view.viewport.zw();
            size.x as u64 * size.y as u64
        })
        .map(|(_, view, ..)| view.world_from_view.translation());
    // What the virtual shadow maps are told: where what stands still changed, and where what
    // has moved is now. Nothing when they are off.
    let told = instances.keeps_moved;
    if !told {
        instances.changes.clear();
    }
    let box_of = |asset, mesh, world_from_local: &Affine3A, material: &super::material::InstanceMaterial| {
        let (low, high) = gpu.mesh_aabb(gpu.mesh_index(asset, mesh)?)?;
        let (low, high) = super::bulk::world_aabb(world_from_local, low, high);
        let margin = Vec3::splat(extracted_materials.motion(material).margin);
        Some((low - margin, high + margin))
    };
    if instances.changes.len() >= MOST_STILL_CHANGES {
        instances.changes.clear();
        shadow_changes.everywhere();
    }
    instances.changes.retain(|change| match box_of(change.asset, change.mesh, &change.world_from_local, &change.material) {
        Some((low, high)) => {
            if change.appeared {
                shadow_changes.appeared(low, high);
            } else {
                shadow_changes.gone(low, high);
            }
            false
        }
        // It shows up when its mesh does. What went away before that was never seen.
        None => change.appeared,
    });
    shadow_changes.moving.clear();
    let instances = &*instances;
    for instance in instances.live.values().map(|live| &live.instance).filter(|instance| told && instance.moved) {
        shadow_changes.moving.extend(box_of(instance.asset, instance.mesh, &instance.world_from_local, &instance.material));
    }
    let instances = instances.in_order();
    let dynamic = instances.len() as u32 * views.iter().len() as u32;
    bulk.prepare(dynamic, time, wind.0, main_camera, &gpu, &mut materials, &extracted_materials, &device, &queue);
    shadow_changes.sways = told && (bulk.sways() || instances.iter().any(|instance| extracted_materials.motion(&instance.material).by_itself));
    // (The batches of foliage say nothing here: they are made again all the time while the
    // camera moves, and the virtual shadow maps draw the pages on screen again in turn while
    // they do. `windows.rs`.) Meshes that have just loaded may be those of a batch.
    if bulk.take_renumbered() {
        shadow_changes.everywhere();
    }
    let mut base = bulk.len();
    // One for each instance written after the bulk ones, view after view.
    let mut painted = Vec::new();
    let mut resolved = Vec::new();
    for instance in instances {
        let Some((_, first)) = gpu.assets.get(&instance.asset) else { continue };
        let mesh = first + instance.mesh;
        if mesh as usize >= gpu.meshes.len() {
            continue;
        }
        resolved.push((gpu_instances.len() as u32, mesh, instance.world_from_local, &instance.layers, instance.entity, (instance.moving, instance.moved), &instance.paint));
        previous_world.push(Mat4::from(instance.previous_world_from_local));
        gpu_instances.push(GpuInstance {
            world_from_local: Mat4::from(instance.world_from_local).to_cols_array_2d(),
            local_from_world: Mat4::from(instance.world_from_local.inverse()).to_cols_array_2d(),
            mesh,
            // The first filler carries the material index (`_pad0` in the
            // shaders), the last (`flags`) the World Position Offset margin.
            _pad: [materials.slot(instance.material), 0, super::bulk::motion_flags(extracted_materials.motion(&instance.material), 0.0)],
        });
    }
    let mut seen = Vec::new();
    for (entity, view, target, msaa, view_layers) in &views {
        // Only the instances that this view sees (RenderLayers), renumbered.
        let view_layers = view_layers.cloned().unwrap_or_default();
        let mut view_instances = Vec::new();
        let mut view_resolved = Vec::new();
        let mut view_previous = Vec::new();
        let mut view_entities = Vec::new();
        let mut view_paint = Vec::new();
        let (mut moving, mut moved) = (0, 0);
        for &(index, mesh, world_from_local, layers, main_entity, (moves, has_moved), paint) in &resolved {
            if layers.intersects(&view_layers) {
                moving += moves as u32;
                moved += has_moved as u32;
                view_resolved.push((base + view_instances.len() as u32, mesh, world_from_local));
                view_instances.push(gpu_instances[index as usize]);
                view_previous.push(previous_world[index as usize]);
                view_entities.push(main_entity);
                view_paint.push(paint.clone());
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
            let lod_scale = 0.5 * view.clip_from_view.y_axis.y * size.y as f32 / pixel_error.0;
            let camera = view.world_from_view.translation();
            let mut visible: Vec<[u32; 4]> = Vec::new();
            for &(instance, mesh, world_from_local) in &view_resolved {
                let gpu_mesh = &gpu.meshes[mesh as usize];
                let (asset, _) = &gpu.assets[&gpu_mesh.asset];
                // In mesh space: with uniform scale the distances and the
                // errors scale together and the projected error does not change.
                let local = world_from_local.inverse().transform_point3(camera);
                let lod = LodView { position: local, lod_scale, near: 1e-3 };
                let Some(streaming) = gpu.streaming.as_ref() else { continue };
                let resident = streaming.resident(mesh as usize);
                // The resident pages in CPU memory for the reference traversal.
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
            // The hardware raster reads from the top of the list, backwards.
            visible.reverse();
            let offset = (VISIBLE_CAPACITY - visible.len() as u64) * 16;
            queue.write_buffer(&buffers.visible, offset, bytemuck::cast_slice(&visible));
        }
        queue.write_buffer(&buffers.args[0], 0, bytemuck::cast_slice(&initial_args(cpu_count)));
        queue.write_buffer(&buffers.args[1], 0, bytemuck::cast_slice(&initial_args(None)));
        frame_stats.views += 1;

        // Pyramid: recreated if the size of the view changes.
        let wanted = UVec2::new(size.x.div_ceil(2).max(1), size.y.div_ceil(2).max(1));
        if buffers.hzb.as_ref().is_none_or(|h| h.size != wanted) {
            buffers.hzb = Some(Hzb::new(&device, size));
            buffers.previous_clip_from_world = None;
        }
        let hzb = buffers.hzb.as_ref().unwrap();
        let clip_from_world = view.clip_from_view * view.world_from_view.to_matrix().inverse();
        let lod_camera = lod_camera(view, pixel_error.0);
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
            plant_reach: 0.0,
            moving_first: 0,
            moving_count: 0,
            _pad: 0.0,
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
        // Motion vectors: clip of the previous frame for each instance, from the
        // previous view and transform (without jitter, as Bevy does).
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
        let uses_bulk = bulk_count > 0;
        let dynamic_range = (base, view_instances.len() as u32);
        let mut ranges = if uses_bulk {
            bulk.visible_ranges(clip_from_world, 5, view.world_from_view.translation(), false)
        } else {
            Vec::new()
        };
        if dynamic_range.1 > 0 {
            ranges.push(dynamic_range);
        }
        let blocks = InstanceBlocks::new(&device, &ranges);
        if frame_stats.instances == 0 {
            (frame_stats.instances, frame_stats.blocks) = (blocks.instances, blocks.count);
        }
        base += view_instances.len() as u32;
        painted.append(&mut view_paint);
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
            blocks,
            uses_bulk,
            dynamic_range,
            moving,
            moved,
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
            outline: FacetOutlineSource {
                visible: buffers.visible.clone(),
                first: dynamic_range.0,
                entities: view_entities,
                bulk: if bulk_count > 0 { bulk.batch_ranges() } else { Vec::new() },
            },
        });
    }
    paint.update(bulk.len(), &painted, &device, &queue);
    cache.0.retain(|e, _| seen.contains(e));
    *stats = frame_stats;
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_bind_groups(
    mut commands: Commands,
    views: Query<(Entity, &FacetViewResources, &ViewDepthStencilTexture)>,
    (gpu, paint): (Res<FacetGpuMeshes>, Res<super::paint::PaintBuffers>),
    cache: Res<FacetViewBufferCache>,
    pipelines: Option<ResMut<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    view_uniforms: Res<ViewUniforms>,
    (ground, tiles): (Option<Res<GroundBindings>>, Option<Res<VirtualTextureBindings>>),
    device: Res<RenderDevice>,
) {
    let (Some(mut pipelines), Some(mesh), Some(view_binding), Some(ground), Some(tiles), Some((paint_rows, paint_tables))) =
        (pipelines, gpu.buffers.as_ref(), view_uniforms.uniforms.binding(), ground, tiles, paint.buffers())
    else {
        return;
    };
    for (entity, resources, depth) in &views {
        let Some(buffers) = cache.0.get(&entity) else { continue };
        let Some(hzb) = buffers.hzb.as_ref() else { continue };
        pipelines.resolve_pipeline(&pipeline_cache, resources.format);
        let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
        // Pass 1: the "previous pass" is zeros; pass 2: pass 1.
        let first_args = [&mesh.zero_args, &buffers.args[0]];
        let tiles = tiles.entries(FIRST_FACET_BINDING);
        let raster = [0, 1].map(|pass| {
            device.create_bind_group(
                "facet_raster",
                &layout(&pipelines.raster_layout),
                &[&BindGroupEntries::with_indices((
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
                    (56, paint_rows.as_entire_binding()),
                    (57, paint_tables.as_entire_binding()),
                    (50, ground.params.as_entire_binding()),
                    (51, &ground.sampler),
                    (52, &ground.relief),
                ))[..], &tiles[..]].concat(),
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
            &[&BindGroupEntries::with_indices((
                (0, mesh.pages.as_entire_binding()),
                (1, buffers.visible.as_entire_binding()),
                (2, resources.instances.as_entire_binding()),
                (3, mesh.mesh_info.as_entire_binding()),
                (5, view_binding.clone()),
                (6, &resources.visbuffer.default_view),
                (18, &resources.overdraw.default_view),
                (20, buffers.args[0].as_entire_binding()),
                (29, resources.previous_instances.as_entire_binding()),
                (56, paint_rows.as_entire_binding()),
                (57, paint_tables.as_entire_binding()),
                (50, ground.params.as_entire_binding()),
                (51, &ground.sampler),
                (52, &ground.relief),
                (53, &ground.height),
                (54, &ground.color),
                (55, &ground.normal),
                (58, &ground.surface),
                (59, &ground.page_sampler),
            ))[..], &tiles[..]].concat(),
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
                    (36, resources.blocks.buffer.as_entire_binding()),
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
// Passes.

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
    /// The shadow maps, perspective and orthographic.
    shadow: [&'a RenderPipeline; 2],
    material: [&'a RenderPipeline; 4],
    /// For the materials with virtual textures. Until they are compiled the others show the
    /// coarse picture that is always there.
    tiled_material: Option<[&'a RenderPipeline; 4]>,
    bin_count: &'a ComputePipeline,
    bin_offsets: &'a ComputePipeline,
    bin_scatter: &'a ComputePipeline,
}

impl<'a> Pipelines<'a> {
    fn get(
        pipelines: &FacetPipelines,
        materials: &super::material::FacetMaterials,
        cache: &'a PipelineCache,
        format: Option<TextureFormat>,
    ) -> Option<Self> {
        let compute = |id| cache.get_compute_pipeline(id);
        let render = |id| cache.get_render_pipeline(id);
        let masks = |set: &TexturedPipelines| Some((render(set.raster)?, compute(set.raster_software)?, [render(set.shadow[0])?, render(set.shadow[1])?]));
        let surfaces = |set: &TexturedPipelines| {
            let [a, b, c, d] = set.material.map(render);
            Some([a?, b?, c?, d?])
        };
        let plain = &pipelines.textured;
        let tiled = pipelines.tiled.get();
        let (raster, raster_software, shadow) = tiled.filter(|_| materials.tiled_masks).and_then(masks).or_else(|| masks(plain))?;
        Some(Self {
            clear: compute(pipelines.clear)?,
            raster,
            raster_software,
            shadow,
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
            material: surfaces(plain)?,
            tiled_material: tiled.and_then(surfaces),
            bin_count: compute(pipelines.bin_count)?,
            bin_offsets: compute(pipelines.bin_offsets)?,
            bin_scatter: compute(pipelines.bin_scatter)?,
        })
    }
}

/// The instances a view examines, as `cull_instances` reads them: a list of blocks
/// `(first, count)`, one per workgroup.
///
/// One dispatch goes through all of them. With a dispatch for each range the GPU waited
/// between one and the next, and a landscape has thousands: the plants of every cell
/// and kind are a range of their own, and after a walk hardly any two are neighbours in
/// the buffer. The culling of the same view took 1.6 ms at the start and 4.4 after a
/// tour of the valley.
pub(crate) struct InstanceBlocks {
    buffer: Buffer,
    count: u32,
    instances: u32,
}

/// Instances of a block: the threads of a workgroup of `cull_instances`.
const BLOCK_INSTANCES: u32 = 64;

impl InstanceBlocks {
    fn new(device: &RenderDevice, ranges: &[(u32, u32)]) -> Self {
        let mut blocks = instance_blocks(ranges);
        let count = blocks.len() as u32;
        if blocks.is_empty() {
            // A binding cannot be empty.
            blocks.push([0; 2]);
        }
        let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_instance_blocks"),
            contents: bytemuck::cast_slice(&blocks),
            usage: BufferUsages::STORAGE,
        });
        Self { buffer, count, instances: ranges.iter().map(|(_, count)| count).sum() }
    }
}

/// The part of these instances that belongs to one piece of `of`. An instance is always
/// of the same piece, whatever else comes and goes between two frames.
fn piece_of(ranges: &[(u32, u32)], piece: u32, of: u32) -> Vec<(u32, u32)> {
    if of <= 1 {
        return ranges.to_vec();
    }
    let mut part = Vec::new();
    for &(first, count) in ranges {
        let (mut at, end) = (first, first + count);
        while at < end {
            let block = at / BLOCK_INSTANCES;
            let next = ((block + 1) * BLOCK_INSTANCES).min(end);
            if block % of == piece {
                part.push((at, next - at));
            }
            at = next;
        }
    }
    part
}

fn instance_blocks(ranges: &[(u32, u32)]) -> Vec<[u32; 2]> {
    ranges
        .iter()
        .flat_map(|&(first, count)| {
            (0..count.div_ceil(BLOCK_INSTANCES)).map(move |i| {
                let done = i * BLOCK_INSTANCES;
                [first + done, (count - done).min(BLOCK_INSTANCES)]
            })
        })
        .collect()
}

/// The culling of all the instances a view examines.
fn cull_all_instances(ctx: &mut RenderContext, bind_group: &BindGroup, offset: u32, pipeline: &ComputePipeline, blocks: &InstanceBlocks) {
    if blocks.count == 0 {
        return;
    }
    const MAX_PER_DISPATCH: u32 = 65535;
    let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("facet_cull"), timestamp_writes: None });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind_group, &[offset]);
    for first in (0..blocks.count).step_by(MAX_PER_DISPATCH as usize) {
        let count = (blocks.count - first).min(MAX_PER_DISPATCH);
        pass.set_immediates(0, bytemuck::bytes_of(&[first, count]));
        pass.dispatch_workgroups(count, 1, 1);
    }
}

/// A culling dispatch with its bind group.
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

/// The first pass of a view: what the pyramid of the previous frame lets see,
/// into the visibility buffer.
#[allow(clippy::too_many_arguments)]
fn first_pass(
    ctx: &mut RenderContext,
    p: &Pipelines,
    res: &FacetViewResources,
    groups: &FacetViewBindGroups,
    alpha: &BindGroup,
    bins: &[BinDraw],
    view_offset: u32,
    overdraw: u32,
    levels: u32,
    raster_choice: u32,
) {
    let sync = |ctx: &mut RenderContext| {
        ctx.command_encoder().copy_buffer_to_buffer(&res.args[0], 0, &res.indirect[0], 0, None);
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let timed = diagnostics.time_span(ctx.command_encoder(), "culling");
    if !res.cpu_cut {
        let g = &groups.cull[0];
        cull_all_instances(ctx, g, view_offset, p.cull_instances, &res.blocks);
        for level in 0..levels {
            sync(ctx);
            cull_dispatch(ctx, g, view_offset, p.cull_nodes, [level, 0], |pass| {
                pass.dispatch_workgroups_indirect(&res.indirect[0], level as u64 * 16);
            });
        }
        sync(ctx);
        cull_dispatch(ctx, g, view_offset, p.cull_clusters, [0, raster_choice], |pass| {
            pass.dispatch_workgroups_indirect(&res.indirect[0], ARGS_LEAVES as u64 * 4);
            pass.set_pipeline(p.cull_finish);
            pass.dispatch_workgroups(1, 1, 1);
        });
    }
    sync(ctx);
    {
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_clear"), timestamp_writes: None });
        pass.set_pipeline(p.clear);
        pass.set_immediates(0, bytemuck::bytes_of(&res.size));
        pass.set_bind_group(0, &groups.clear, &[]);
        pass.dispatch_workgroups(res.size.x.div_ceil(16), res.size.y.div_ceil(16), 1);
    }
    timed.end(ctx.command_encoder());
    raster(ctx, p, res, groups, alpha, bins, view_offset, overdraw, 0);
}

/// The first pass of a deferred view, before Bevy's prepass: its depth is already
/// there when the terrain and the other meshes are drawn, so what stands behind a
/// plant is never shaded. `main_pass` does the rest.
#[allow(clippy::too_many_arguments)]
pub(crate) fn early_pass(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewDepthStencilTexture,
        &ViewUniformOffset,
        &FacetViewResources,
        &FacetViewBindGroups,
        &ViewPrepassTextures,
    )>,
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    gpu: Res<FacetGpuMeshes>,
    debug: Res<FacetDebugView>,
    raster_choice: Res<RasterChoice>,
    materials: Res<super::material::FacetMaterials>,
    mut ctx: RenderContext,
) {
    let (camera, depth, view_offset, res, groups, prepass) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(p) = Pipelines::get(&pipelines, &materials, &pipeline_cache, Some(res.format)) else { return };
    let Some(alpha) = materials.alpha.as_ref() else { return };
    if prepass.deferred.is_none() || prepass.deferred_lighting_pass_id.is_none() {
        return;
    }
    let bins = bin_draws(&materials, &pipeline_cache);
    ctx.command_encoder().push_debug_group("facet_early");
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "facet_early");
    let overdraw = (*debug == FacetDebugView::Overdraw) as u32;
    first_pass(&mut ctx, &p, res, groups, alpha, &bins, view_offset.offset, overdraw, gpu.depth.min(MAX_LEVELS), raster_choice.0);
    resolve_depth(&mut ctx, &p, camera, depth, groups, view_offset.offset);
    span.end(ctx.command_encoder());
    ctx.command_encoder().pop_debug_group();
}

#[allow(clippy::too_many_arguments)]
/// Facet for a view. With `DEFERRED` it runs in the prepass and writes the G-buffer
/// (only views with `DeferredPrepass`, after `early_pass`); without it, after the opaque pass with
/// the provisional shading (forward views) or for the debug views.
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
    mut feedback: ResMut<super::texture_feedback::TextureFeedback>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, res, groups, prepass) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    let Some(p) = Pipelines::get(&pipelines, &materials, &pipeline_cache, Some(res.format)) else { return };
    let Some(alpha) = materials.alpha.as_ref() else { return };
    let offset = view_offset.offset;
    let gbuffer = prepass.and_then(|t| Some((t.deferred.as_ref()?, t.deferred_lighting_pass_id.as_ref()?, t)));
    if gbuffer.is_some() != DEFERRED {
        // Deferred view, system after the opaque pass: only the debug views,
        // drawn over the light with the depth already written by Facet.
        if !DEFERRED && *debug != FacetDebugView::Shaded {
            resolve_color(&mut ctx, &p, camera, target, depth, groups, alpha, offset, debug.mode());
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
    // GPU time of all of Facet for the profiler (culling, raster, resolve, HZB).
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "facet");
    // And of its stages, `facet/…`: the profiler leaves them out of the total.
    let stage = |ctx: &mut RenderContext, name: &'static str| diagnostics.time_span(ctx.command_encoder(), name);

    // Pass 1. A deferred view has done it before Bevy's prepass (`early_pass`).
    if !DEFERRED {
        first_pass(&mut ctx, &p, res, groups, alpha, &bins, offset, overdraw, levels, raster_choice.0);
    }

    // Pass 2: pyramid of the current depth (Bevy + pass 1), then what
    // pass 1 deferred is retested.
    if !res.cpu_cut {
        let timed = stage(&mut ctx, "culling of what was hidden");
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
        timed.end(ctx.command_encoder());
        raster(&mut ctx, &p, res, groups, alpha, &bins, offset, overdraw, 1);
    }

    if let Some(group) = feedback.bind_group.clone()
        && let Some(pipeline) = pipeline_cache.get_compute_pipeline(pipelines.texture_feedback)
    {
        feedback.clear(&mut ctx);
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor { label: Some("facet_texture_feedback"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_immediates(0, bytemuck::bytes_of(&feedback.pixel()));
        pass.set_bind_group(0, &groups.resolve, &[offset]);
        pass.set_bind_group(1, &group, &[]);
        let square = crate::texture_streaming::FEEDBACK_STEP * 8;
        pass.dispatch_workgroups(res.size.x.div_ceil(square), res.size.y.div_ceil(square), 1);
        drop(pass);
        feedback.copy(&mut ctx);
    }

    let timed = stage(&mut ctx, "materials");
    match gbuffer {
        None => resolve_color(&mut ctx, &p, camera, target, depth, groups, alpha, offset, debug.mode()),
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
            // Bevy copies the view's depth into the prepass one after its
            // deferred prepass: the deferred light reads that one, so we
            // copy it again with Facet inside.
            if let Some(prepass_depth) = &prepass.depth {
                ctx.command_encoder().copy_texture_to_texture(
                    depth.texture().as_image_copy(),
                    prepass_depth.texture.texture.as_image_copy(),
                    prepass.size,
                );
            }
        }
    }

    timed.end(ctx.command_encoder());

    // Pyramid for the next frame, from the final depth.
    if !res.cpu_cut {
        let timed = stage(&mut ctx, "depth pyramid");
        build_hzb(&mut ctx, &p, res, groups, false);
        timed.end(ctx.command_encoder());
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

/// The edges of Facet's triangles, for the Wireframe views: redraws from the
/// visibility buffer the pixels where Facet is in front.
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
    materials: Res<super::material::FacetMaterials>,
    mut ctx: RenderContext,
) {
    let (camera, target, depth, view_offset, res, groups, style) = view.into_inner();
    let Some(pipelines) = pipelines else { return };
    if *style == ViewStyle::Wireframe
        && let Some(p) = Pipelines::get(&pipelines, &materials, &pipeline_cache, Some(res.format))
        && let Some(alpha) = materials.alpha.as_ref()
    {
        resolve_color(&mut ctx, &p, camera, target, depth, groups, alpha, view_offset.offset, MODE_WIREFRAME);
    }
}

/// A Masked graph raster group ready to be drawn.
struct BinDraw<'a> {
    /// The group, as `raster_bin` in the materials.
    bin: u32,
    /// View, perspective shadows, orthographic shadows.
    pipelines: [&'a RenderPipeline; 3],
    /// The graph's group 1.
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

/// Groups the clusters of the Masked graphs just chosen by the culling
/// (`bins.wesl`) and copies the arguments of their draws.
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

/// Software and hardware raster of the clusters of pass `pass`, then the groups
/// of the Masked graphs with their pipelines.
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
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let [small, large] = [["small triangles", "large triangles"], ["small triangles, second pass", "large triangles, second pass"]][pass_index];
    let timed = diagnostics.time_span(ctx.command_encoder(), small);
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
    timed.end(ctx.command_encoder());
    if !bins.is_empty() {
        bin_clusters(ctx, p, &res.bins, &res.bin_indirect, &groups.bins[pass_index], alpha);
    }
    let timed = diagnostics.time_span(ctx.command_encoder(), large);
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
    drop(pass);
    timed.end(ctx.command_encoder());
}

/// Pyramid of this frame from the depth of the view (and, at mid-frame,
/// from the visibility buffer of pass 1).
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
        assert_eq!(size_of::<super::GpuOcclusion>(), 144);
        assert!(super::ARGS_WORDS as u32 > super::ARGS_TRIANGLES);
    }

    #[test]
    fn an_instance_that_rests_goes_back_among_those_that_stand_still() {
        use super::*;
        let (mut instances, mut bulk) = (ExtractedInstances { keeps_moved: true, ..default() }, crate::facet::bulk::BulkInstances::default());
        let entity = Entity::from_raw_u32(1).unwrap();
        // A frame: where it is written, if it is. Whether it is among those that stand still
        // then, and what changed there: gone, appeared.
        let mut frame = |at: Option<f32>| {
            instances.frame += 1;
            if let Some(x) = at {
                let world_from_local = Affine3A::from_translation(Vec3::new(x, 0.0, 0.0));
                let instance = ExtractedInstance {
                    entity,
                    asset: AssetId::default(),
                    mesh: 0,
                    world_from_local,
                    previous_world_from_local: world_from_local,
                    moving: false,
                    moved: false,
                    material: crate::facet::material::InstanceMaterial::Fallback,
                    layers: RenderLayers::default(),
                    paint: None,
                };
                instances.look_at(instance, &mut bulk, true);
            }
            instances.rest(&mut bulk, true);
            let changes = std::mem::take(&mut instances.changes);
            let appeared = changes.iter().filter(|change| change.appeared).count();
            (bulk.settled.get(entity).is_some(), changes.len() - appeared, appeared)
        };
        assert_eq!(frame(Some(310.0)), (true, 0, 1));
        // The last digit is not a move.
        assert_eq!(frame(Some(310.0f32.next_up())), (true, 0, 0));
        assert_eq!(frame(Some(311.0)), (false, 1, 0));
        let wait = |frame: &mut dyn FnMut(Option<f32>) -> (bool, usize, usize)| {
            (1..10_000)
                .find(|_| match frame(None) {
                    (true, 0, 1) => true,
                    (false, 0, 0) => false,
                    other => panic!("{other:?}"),
                })
                .unwrap()
        };
        let first = wait(&mut frame);
        assert_eq!(first, Rest::default().frames());
        // Again at once: it waits twice as long. After a long time it is as the first time.
        assert_eq!(frame(Some(312.0)), (false, 1, 0));
        assert_eq!(wait(&mut frame), 2 * first);
        (0..20 * first).for_each(|_| assert_eq!(frame(None), (true, 0, 0)));
        assert_eq!(frame(Some(313.0)), (false, 1, 0));
        assert_eq!(wait(&mut frame), first);
    }

    #[test]
    fn every_instance_is_in_one_piece() {
        let ranges = [(3, 200), (300, 1), (640, 64), (1000, 700)];
        let of = |piece| super::piece_of(&ranges, piece, 4).into_iter().flat_map(|(first, count)| first..first + count).collect::<Vec<_>>();
        let mut all: Vec<u32> = (0..4).flat_map(of).collect();
        all.sort_unstable();
        assert_eq!(all, ranges.iter().flat_map(|&(first, count)| first..first + count).collect::<Vec<_>>());
        // Whatever goes away, the others stay where they were.
        let fewer = super::piece_of(&ranges[2..], 1, 4).into_iter().flat_map(|(first, count)| first..first + count);
        assert!(fewer.into_iter().all(|instance| of(1).contains(&instance)));
        assert_eq!(super::piece_of(&ranges, 0, 1), ranges);
    }

    #[test]
    fn every_instance_is_in_one_block() {
        let blocks = super::instance_blocks(&[(10, 3), (100, 130), (500, 0), (600, 64)]);
        assert_eq!(blocks, [[10, 3], [100, 64], [164, 64], [228, 2], [600, 64]]);
        assert!(super::instance_blocks(&[]).is_empty());
    }

    #[test]
    fn view_passes_have_compatible_access() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::early_pass).initialize(&mut World::new());
        IntoSystem::into_system(super::main_pass::<true>).initialize(&mut World::new());
        IntoSystem::into_system(super::main_pass::<false>).initialize(&mut World::new());
    }

    #[test]
    fn shadow_systems_have_compatible_access() {
        use bevy::prelude::*;
        IntoSystem::into_system(super::prepare_views).initialize(&mut World::new());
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
// Counters read from the GPU.

/// GPU counters of the last frame read (of the first view with Facet).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FacetCounters {
    /// Clusters to the software and hardware raster, per pass.
    pub software: [u32; 2],
    pub hardware: [u32; 2],
    /// Triangles of the chosen clusters, per pass.
    pub triangles: [u32; 2],
    /// Nodes of the hierarchy examined, per pass.
    pub nodes: [u32; 2],
    /// Hierarchy leaves examined, per pass.
    pub leaves: [u32; 2],
    /// Deferred by pass 1 because hidden in the previous pyramid.
    pub post_instances: u32,
    pub post_slots: u32,
    pub post_clusters: u32,
    /// Queue overflows: nodes, leaves, visible, post lists.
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
            nodes: [first, second].map(|args| (0..MAX_LEVELS).map(|level| at(args, level * 4 + 3)).sum()),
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
    /// Page requests and usage for the streaming, and their size in bytes.
    streaming: Option<(super::readback::ReadbackRing, u64)>,
    /// One copy per frame is enough (the requests are common to all views).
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

/// After the frame submission: starts the reads and collects those that arrived.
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
    mut last_log: Local<Option<Instant>>,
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
        *last_log = Some(Instant::now());
        let c = *counters;
        info!(
            "Facet: clusters sw {}+{} hw {}+{} (pass 1+2), triangles {}, examined: instances {} in {} blocks, nodes {}+{}, leaves {}+{}, retested in pass 2: instances {} slots {} clusters {}, overflows {:?}",
            c.software[0],
            c.software[1],
            c.hardware[0],
            c.hardware[1],
            c.total_triangles(),
            frame_stats.instances,
            frame_stats.blocks,
            c.nodes[0],
            c.nodes[1],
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
                "Facet streaming: pool {}/{} slots, requested {}, installed {}, evicted {}, no room {}, reading {}, prefetch {}/{}, worst frame {:.2} ms, total misses {}",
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

/// The pass of a material in the G-buffer: full-screen triangle at the
/// material's depth (`material_vertex`), Equal test, the fragment
/// `entry` of `fragment_shader`. `variant`: bit 0 normal prepass, bit 1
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
            // Like Bevy's prepass: G-buffer, light pass id,
            // normal and motion vector if the view asks for them.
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
    /// A material has virtual textures: the pipelines that read them, if they are not there yet.
    pub(crate) fn queue_tiled(&self, cache: &PipelineCache) {
        self.tiled.get_or_init(|| {
            let layouts = [&self.raster_layout, &self.resolve_layout, &self.alpha_layout, &self.material_layout];
            TexturedPipelines::queue(cache, &self.shader, layouts, true)
        });
    }

    pub(crate) fn material_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.material_layout
    }

    pub(crate) fn graph_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.graph_layout
    }

    /// The pipelines of the materials pass for the shader of a graph
    /// (`facet/graph.rs`), one per G-buffer variant.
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

    /// The raster pipelines for the shader of a Masked graph: view, perspective
    /// and orthographic shadows (like [`Self::raster`] and [`Self::shadow`],
    /// with the graph's group 1 in place of the alpha mask one).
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

/// Color resolve (forward views and debug views): depth and color of
/// Facet into the view where it wins.
#[allow(clippy::too_many_arguments)]
fn resolve_color(
    ctx: &mut RenderContext,
    p: &Pipelines,
    camera: &ExtractedCamera,
    target: &ViewTarget,
    depth: &ViewDepthStencilTexture,
    groups: &FacetViewBindGroups,
    alpha: &BindGroup,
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
    pass.set_bind_group(1, alpha, &[]);
    pass.draw(0..3, 0..1);
}

/// Facet's depth into the depth of the view, where it is the nearest.
fn resolve_depth(
    ctx: &mut RenderContext,
    p: &Pipelines,
    camera: &ExtractedCamera,
    depth: &ViewDepthStencilTexture,
    groups: &FacetViewBindGroups,
    view_offset: u32,
) {
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("facet_resolve_depth"),
        color_attachments: &[],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = camera.viewport.as_ref() {
        pass.set_camera_viewport(viewport);
    }
    pass.set_render_pipeline(p.resolve_depth);
    pass.set_bind_group(0, &groups.resolve, &[view_offset]);
    pass.draw(0..3, 0..1);
}

/// Deferred G-buffer: Facet's depth into the view, material index
/// per pixel, then one pass per material that writes Bevy's G-buffer.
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
    resolve_depth(ctx, p, camera, depth, groups, view_offset);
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
    // Normal and motion vector of the prepass, if the view has them: needed by
    // TAA, SSAO and the other effects that read them also on Facet pixels.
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
        // A graph with its pipeline; until it is ready, the fallback material.
        let graph = draw.graph.as_ref().and_then(|g| Some((cache.get_render_pipeline(g.pipelines[variant])?, g)));
        match graph {
            Some((pipeline, g)) => {
                pass.set_render_pipeline(pipeline);
                pass.set_immediates(0, bytemuck::bytes_of(&[index as u32, g.flags]));
                pass.set_bind_group(1, &g.bind_group, &[]);
            }
            None => {
                let materials = p.tiled_material.as_ref().filter(|_| draw.tiled).unwrap_or(&p.material);
                pass.set_render_pipeline(materials[variant]);
                pass.set_immediates(0, bytemuck::bytes_of(&[index as u32, 0u32]));
                pass.set_bind_group(1, &draw.bind_group, &[]);
            }
        }
        pass.draw(0..3, 0..1);
    }
}

/// Pixels of error the cameras allow (`r.facet.pixel_error`).
#[derive(Resource, Clone, Copy)]
pub(crate) struct PixelError(pub f32);

impl Default for PixelError {
    fn default() -> Self {
        Self(1.0)
    }
}

/// The values of `r.facet.*`.
pub(crate) fn extract_scalability(
    scalability: Extract<Option<Res<crate::scalability::RenderScalability>>>,
    mut error: ResMut<PixelError>,
    mut shadows: ResMut<ShadowOptions>,
    mut log: ResMut<super::plugin::LogCounters>,
) {
    let Some(scalability) = scalability.as_ref() else { return };
    error.0 = scalability.facet.pixel_error.clamp(0.1, 100.0);
    shadows.texel_error = scalability.facet.shadow_error.clamp(0.1, 100.0);
    shadows.plant_reach = scalability.shadows.plant_reach.max(0.0);
    log.0 = scalability.facet.stats;
}

/// Camera position and LOD scale (`0.5 · P[1][1] · height`), over the pixels of error
/// allowed.
fn lod_camera(view: &ExtractedView, pixel_error: f32) -> [f32; 4] {
    let camera = view.world_from_view.translation();
    let lod_scale = 0.5 * view.clip_from_view.y_axis.y * view.viewport.w as f32 / pixel_error;
    // Orthographic: negative scale, the shaders do not divide by distance.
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
/// auto|sw|hw`).
#[derive(Resource, Clone, Copy)]
pub(crate) struct ShadowOptions {
    /// LOD of the main camera instead of the light view's (the behaviour before
    /// shadows had their own LOD).
    pub camera_lod: bool,
    /// As [`RasterChoice`]: 0 automatic, 1 software only (where possible), 2
    /// hardware only; [`SHADOW_RASTER_BY_CONTENT`] is the default.
    pub raster: u32,
    /// Largest error allowed in a shadow map, in its texels
    /// (`r.facet.shadow_error`). Shadows are filtered over a few texels: half a
    /// texel of error drew trees into the shadow maps at a detail no one can see,
    /// and in a wood that was the largest cost of the frame.
    pub texel_error: f32,
    /// How far from the camera a plant casts a shadow, in times its height
    /// (`r.shadows.plant_reach`; 0: as far as it is seen). At 150 times the shadow is some
    /// seven pixels tall in a window 1080 high: the grass of a meadow casts for some tens of
    /// metres, in the cascades that have texels for it, and a wood as far as it is seen.
    pub plant_reach: f32,
}

impl Default for ShadowOptions {
    fn default() -> Self {
        Self { camera_lod: false, raster: SHADOW_RASTER_BY_CONTENT, texel_error: crate::scalability::FacetScalability::default().shadow_error, plant_reach: crate::scalability::ShadowsScalability::default().plant_reach }
    }
}

/// Of [`ShadowOptions::raster`]: the software raster takes the small clusters of the
/// light views with more than [`MANY_CASTERS`] instances. The hardware draws 128
/// triangles for every cluster, those it does not have too, and the trees of a far slope
/// have a dozen each; with few of them the full-screen copy costs more than it saves.
pub(crate) const SHADOW_RASTER_BY_CONTENT: u32 = 3;
const MANY_CASTERS: u32 = 20_000;

/// LOD of a light view: as [`lod_camera`], with the scale divided by the
/// error allowed in texels.
fn lod_light(view: &ExtractedView, texel_error: f32) -> [f32; 4] {
    lod_camera(view, texel_error.max(1e-3))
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
    /// Dummy pyramid: shadows do not use occlusion but the layout wants it.
    dummy_hzb: TextureView,
    /// Dummy post lists: without occlusion they are never written.
    dummy_post: Buffer,
    /// Depth of the software raster (R32, bits of a float), as large as the
    /// largest light view. Always zero between two light views: the resolve
    /// clears what it copies.
    depth: Option<(UVec2, TextureView)>,
    /// It is as large as every light view of this frame: the software raster can write in it.
    software: bool,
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
            software: false,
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
    /// Per light view: culling with its own LOD, counter slot (`u32::MAX`: not recorded),
    /// and the instances to examine for that light view.
    cull: HashMap<Entity, (BindGroup, u32, InstanceBlocks)>,
    /// Per far cascade: what is to be drawn of it in this frame, into its own map.
    far: HashMap<Entity, FarPiece>,
    raster: BindGroup,
    /// With the views of the far cascades.
    far_raster: Option<BindGroup>,
    bins: BindGroup,
    /// Software depth into the shadow map.
    resolve: BindGroup,
}

struct FarPiece {
    cull: BindGroup,
    blocks: InstanceBlocks,
    /// Its view among those of the far cascades.
    view: u32,
    /// Which piece, of how many.
    piece: (u32, u32),
    /// Of the counters.
    slot: u32,
}

/// The light view a far cascade is drawn with: the one shown in this frame, or the one
/// of the map being made.
fn far_light_view(next: Option<&bevy::light::cascade::Cascade>, shown: &ExtractedView) -> ExtractedView {
    let (clip_from_view, world_from_view, clip_from_world) = match next {
        Some(cascade) => (cascade.clip_from_cascade, cascade.world_from_cascade.into(), Some(cascade.clip_from_world)),
        None => (shown.clip_from_view, shown.world_from_view, shown.clip_from_world),
    };
    ExtractedView {
        retained_view_entity: shown.retained_view_entity,
        clip_from_view,
        world_from_view,
        clip_from_world,
        target_format: shown.target_format,
        viewport: shown.viewport,
        color_grading: shown.color_grading.clone(),
        invert_culling: shown.invert_culling,
    }
}

/// The uniform of a light view, as Bevy makes it.
fn light_view_uniform(view: &ExtractedView, camera: Vec3) -> ViewUniform {
    let world_from_view = view.world_from_view.to_matrix();
    let view_from_world = world_from_view.inverse();
    let clip_from_world = view.clip_from_world.unwrap_or_else(|| view.clip_from_view * view_from_world);
    let view_from_clip = view.clip_from_view.inverse();
    let viewport = view.viewport.as_vec4();
    ViewUniform {
        clip_from_world,
        unjittered_clip_from_world: clip_from_world,
        world_from_clip: world_from_view * view_from_clip,
        world_from_view,
        view_from_world,
        clip_from_view: view.clip_from_view,
        view_from_clip,
        world_position: view.world_from_view.translation(),
        exposure: bevy::camera::Exposure::default().exposure(),
        viewport,
        main_pass_viewport: viewport,
        frustum: bevy::shape::ViewFrustum::from_clip_from_world(&clip_from_world).half_spaces.map(|space| space.normal_d()),
        lod_view_world_position: camera,
        color_grading: view.color_grading.clone().into(),
        mip_bias: 0.0,
        frame_count: 0,
    }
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
    (gpu, paint): (Res<FacetGpuMeshes>, Res<super::paint::PaintBuffers>),
    bulk: Res<super::bulk::BulkInstances>,
    shadow: Option<ResMut<FacetShadowBuffers>>,
    far_cascades: Res<FarCascades>,
    mut far_maps: ResMut<FarShadowMaps>,
    (options, pixel_error, virtual_shadows): (Res<ShadowOptions>, Res<PixelError>, Res<crate::virtual_shadows::VirtualShadows>),
    pipelines: Option<Res<FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    (view_uniforms, ground, tiles): (Res<ViewUniforms>, Option<Res<GroundBindings>>, Option<Res<VirtualTextureBindings>>),
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut far_views: Local<DynamicUniformBuffer<ViewUniform>>,
    mut created: Local<bool>,
) {
    let Some(mut shadow) = shadow else {
        if !*created {
            *created = true;
            commands.insert_resource(FacetShadowBuffers::new(&device));
        }
        return;
    };
    let (Some(pipelines), Some(mesh), Some(view_binding), Some(ground), Some(tiles), Some((paint_rows, paint_tables))) =
        (pipelines, gpu.buffers.as_ref(), view_uniforms.uniforms.binding(), ground, tiles, paint.buffers())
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
    // With a virtual shadow map the cascades of the sun are squares of pages that Bevy draws
    // its meshes into (`virtual_shadows::windows`): Facet draws into the pages themselves.
    let mut cameras: Vec<_> = views
        .iter()
        .map(|(entity, view, res, lights_of)| {
            let mut light_views = shadow_light_views(&lights, lights_of);
            light_views.retain(|(light_view, _)| !virtual_shadows.is_square(*light_view));
            // What the camera had for its cascades goes at once: when nothing else has a
            // shadow map this returns before it gets to it, and Facet went on drawing the
            // trees of the cascades of before into the squares.
            if light_views.is_empty() {
                commands.entity(entity).try_remove::<FacetShadowBindGroups>();
            }
            (entity, view, res, light_views)
        })
        .collect();
    cameras.sort_by_key(|(entity, ..)| *entity);
    let largest = cameras
        .iter()
        .flat_map(|(.., light_views)| light_views.iter().copied())
        .chain(shared.iter().copied())
        .fold(UVec2::ZERO, |size, (_, light)| size.max(light.viewport.zw()));
    if largest == UVec2::ZERO {
        far_maps.clear();
        return;
    }
    // Without the software raster the texture is only bound, never written.
    shadow.software = match options.raster {
        2 => false,
        // No light can see more than there are.
        SHADOW_RASTER_BY_CONTENT => cameras.iter().any(|(_, _, res, _)| res.dynamic_range.0 + res.dynamic_range.1 > MANY_CASTERS),
        _ => true,
    };
    let size = if shadow.software { largest } else { UVec2::ONE };
    shadow.ensure_depth(&device, size);
    let shadow = &*shadow;
    let Some((_, depth)) = shadow.depth.as_ref() else { return };
    let b = &shadow.buffers;
    let layout = |l: &BindGroupLayoutDescriptor| pipeline_cache.get_bind_group_layout(l);
    let cull_group = |res: &FacetViewResources, camera: [f32; 4], light_view: &ExtractedView, blocks: &InstanceBlocks, view_binding: &BindingResource| {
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
                plant_reach: options.plant_reach,
                moving_first: 0,
                moving_count: 0,
                _pad: 0.0,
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
                (36, blocks.buffer.as_entire_binding()),
            )),
        )
    };
    let shadow_ranges = |res: &FacetViewResources, camera_pos: Vec3, light_view: &ExtractedView| {
        let light_clip = light_view.clip_from_view * light_view.world_from_view.to_matrix().inverse();
        let mut ranges = if res.uses_bulk {
            bulk.visible_ranges(light_clip, 4, camera_pos, true)
        } else {
            Vec::new()
        };
        let still = res.dynamic_range.1 - res.moving;
        if still > 0 {
            ranges.push((res.dynamic_range.0, still));
        }
        ranges
    };
    let moving = |res: &FacetViewResources| (res.dynamic_range.0 + res.dynamic_range.1 - res.moving, res.moving);
    let shadow_blocks = |res: &FacetViewResources, camera_pos: Vec3, light_view: &ExtractedView| {
        let mut ranges = shadow_ranges(res, camera_pos, light_view);
        if res.moving > 0 {
            ranges.push(moving(res));
        }
        InstanceBlocks::new(&device, &ranges)
    };
    let raster_group = |res: &FacetViewResources, view_binding: &BindingResource| {
        device.create_bind_group(
            "facet_shadow_raster",
            &layout(&pipelines.raster_layout),
            &[&BindGroupEntries::with_indices((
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
                (56, paint_rows.as_entire_binding()),
                (57, paint_tables.as_entire_binding()),
                (50, ground.params.as_entire_binding()),
                (51, &ground.sampler),
                (52, &ground.relief),
            ))[..], &tiles.entries(FIRST_FACET_BINDING)[..]].concat(),
        )
    };
    let groups = |res: &FacetViewResources,
                  cull: HashMap<Entity, (BindGroup, u32, InstanceBlocks)>,
                  far: HashMap<Entity, FarPiece>,
                  far_views: Option<&BindingResource>| {
        let raster = raster_group(res, &view_binding);
        let far_raster = far_views.filter(|_| !far.is_empty()).map(|views| raster_group(res, views));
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
        FacetShadowBindGroups { cull, far, raster, far_raster, bins, resolve }
    };
    far_maps.begin();
    let far_layout = layout(&pipelines.far_shadow_layout);
    // What there is to draw of the far cascades, with the view of each: it is not the one
    // of the shadow map while the next map is being made.
    far_views.clear();
    let mut far_pieces = HashMap::new();
    for (_, view, _, light_views) in &cameras {
        let camera_pos = view.world_from_view.translation();
        for &(light, light_view) in light_views {
            let size = light_view.viewport.zw();
            let Some(piece) = far_maps.prepare(light_view.retained_view_entity, size, &far_cascades, &device, &far_layout) else { continue };
            let piece = piece.map(|(piece, of)| {
                let work = far_cascades.work(&light_view.retained_view_entity).flatten().filter(|_| of > 1);
                let far_view = far_light_view(work.map(|work| &work.cascade), light_view);
                let offset = far_views.push(&light_view_uniform(&far_view, camera_pos));
                (far_view, work.map_or(camera_pos, |work| work.eye), offset, (piece, of))
            });
            far_pieces.insert(light, piece);
        }
    }
    far_views.write_buffer(&device, &queue);
    let far_binding = far_views.binding();
    // Counter slots: the cascades of the first camera, then the shared views.
    let mut next_slot = 0u32;
    for (index, (entity, view, res, light_views)) in cameras.iter().enumerate() {
        let camera = lod_camera(view, pixel_error.0);
        let camera_pos = view.world_from_view.translation();
        let (mut cull, mut far) = (HashMap::new(), HashMap::new());
        for &(light, light_view) in light_views {
            let slot = if index == 0 { next_slot } else { u32::MAX };
            next_slot += (index == 0) as u32;
            let blocks = match far_pieces.remove(&light) {
                Some(piece) => {
                    if let (Some((far_view, eye, offset, piece)), Some(binding)) = (piece, far_binding.as_ref()) {
                        let ranges = piece_of(&shadow_ranges(res, eye, &far_view), piece.0, piece.1);
                        let blocks = InstanceBlocks::new(&device, &ranges);
                        let cull = cull_group(res, camera, &far_view, &blocks, binding);
                        far.insert(light, FarPiece { cull, blocks, view: offset, piece, slot });
                    }
                    if res.moving == 0 {
                        continue;
                    }
                    // What moves is drawn at every frame, on top of the map that stays.
                    InstanceBlocks::new(&device, &[moving(res)])
                }
                None => shadow_blocks(res, camera_pos, light_view),
            };
            cull.insert(light, (cull_group(res, camera, light_view, &blocks, &view_binding), slot, blocks));
        }
        // The first camera keeps its groups with shared lights alone: its
        // shadow pass copies the counters of all the light views.
        if light_views.is_empty() && cull.is_empty() && far.is_empty() && (index > 0 || shared.is_empty()) {
            commands.entity(*entity).remove::<FacetShadowBindGroups>();
        } else {
            commands.entity(*entity).insert(groups(res, cull, far, far_binding.as_ref()));
        }
    }
    far_maps.finish();
    let Some((_, view, res, _)) = cameras.first() else { return };
    let camera = lod_camera(view, pixel_error.0);
    let camera_pos = view.world_from_view.translation();
    for (light, light_view) in shared {
        let blocks = shadow_blocks(res, camera_pos, light_view);
        let cull = HashMap::from([(light, (cull_group(res, camera, light_view, &blocks, &view_binding), next_slot, blocks))]);
        next_slot += 1;
        commands.entity(light).insert(groups(res, cull, HashMap::new(), None));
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
    mut far_maps: ResMut<FarShadowMaps>,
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
    s.draw(&mut ctx, groups, &light_views, Some(&mut far_maps), readbacks.shadows.is_some(), "facet_shadows");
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
    s.draw(&mut ctx, groups, &views, None, readbacks.shadows.is_some(), "facet_shadows_shared");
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

/// A list of instances to draw into a depth.
struct ShadowPart<'a> {
    cull: &'a BindGroup,
    raster: &'a BindGroup,
    blocks: &'a InstanceBlocks,
    /// The instances of the whole, when this is a piece of it.
    casters: u32,
    /// Offset of the light view in its uniforms.
    view: u32,
    orthographic: bool,
    target: ShadowTarget<'a>,
    /// Of the counters (`u32::MAX`: not recorded).
    slot: u32,
}

#[derive(Clone, Copy)]
enum ShadowTarget<'a> {
    Map(&'a bevy::pbr::ShadowView),
    /// The depth of a far cascade, that stays.
    Far { depth: &'a TextureView, clear: bool },
}

impl ShadowContext<'_> {
    /// Culling and raster of each light view, one after another (they share
    /// the buffers). With `record`, each view's arguments go to its counter slot.
    /// The far cascades (`far_maps`) are drawn into their own depth, a piece at a time,
    /// and copied into the shadow map at every frame, with what moves on top.
    fn draw(
        &self,
        ctx: &mut RenderContext,
        groups: &FacetShadowBindGroups,
        light_views: &[(Entity, &bevy::pbr::ShadowView, &ExtractedView, u32)],
        mut far_maps: Option<&mut FarShadowMaps>,
        record: bool,
        span_name: &'static str,
    ) {
        let Some(alpha) = self.materials.alpha.as_ref() else { return };
        let Some(p) = Pipelines::get(self.pipelines, self.materials, self.cache, None) else { return };
        let [perspective, orthographic] = p.shadow;
        // Software raster for the small clusters when asked for (and once its
        // resolve is compiled: until then everything goes to the hardware).
        let resolve = self.cache.get_render_pipeline(self.pipelines.shadow_resolve).filter(|_| self.shadow.software);
        let Some(far_copy) = self.cache.get_render_pipeline(self.pipelines.far_shadow) else { return };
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
        // One list of instances, into the depth that `target` gives (for the first pass, and
        // for those after it).
        let draw = |ctx: &mut RenderContext, part: &ShadowPart| {
            let (g, offset) = (part.cull, part.view);
            let target = |first: bool| match part.target {
                ShadowTarget::Map(shadow_view) => shadow_view.depth_attachment.get_attachment(StoreOp::Store),
                ShadowTarget::Far { depth, clear } => RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(Operations { load: if first && clear { LoadOp::Clear(0.0) } else { LoadOp::Load }, store: StoreOp::Store }),
                    stencil_ops: None,
                },
            };
            let resolve = resolve.filter(|_| self.options.raster != SHADOW_RASTER_BY_CONTENT || part.casters > MANY_CASTERS);
            let raster_choice = match (resolve.is_some(), self.options.raster) {
                (false, _) => 2,
                (true, SHADOW_RASTER_BY_CONTENT) => 0,
                (true, chosen) => chosen,
            };
            ctx.command_encoder().copy_buffer_to_buffer(&shadow.initial_args, 0, &b.args[0], 0, Some(ARGS_BYTES));
            cull_all_instances(ctx, g, offset, p.cull_instances, part.blocks);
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
            if record && (part.slot as u64) < MAX_SHADOW_STATS {
                let at = part.slot as u64 * ARGS_BYTES;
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
                pass.set_bind_group(0, part.raster, &[offset]);
                pass.set_bind_group(1, alpha, &[]);
                pass.dispatch_workgroups_indirect(&b.indirect[0], ARGS_SOFTWARE as u64 * 4);
            }
            let orthographic_view = part.orthographic;
            let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("facet_shadow"),
                color_attachments: &[],
                depth_stencil_attachment: Some(target(true)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_render_pipeline(if orthographic_view { orthographic } else { perspective });
            pass.set_immediates(0, bytemuck::bytes_of(&[0u32, 0u32]));
            pass.set_bind_group(0, part.raster, &[offset]);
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
                    depth_stencil_attachment: Some(target(false)),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_render_pipeline(resolve);
                pass.set_bind_group(0, &groups.resolve, &[]);
                pass.draw(0..3, 0..1);
            }
        };
        for &(light, shadow_view, light_view, offset) in light_views {
            let orthographic = light_view.clip_from_view.w_axis.w == 1.0;
            let far = far_maps.as_deref_mut().filter(|maps| maps.get(&light_view.retained_view_entity).is_some());
            if let Some(maps) = far {
                let key = &light_view.retained_view_entity;
                if let (Some(piece), Some(raster), Some(map)) = (groups.far.get(&light), groups.far_raster.as_ref(), maps.get(key)) {
                    draw(ctx, &ShadowPart {
                        cull: &piece.cull,
                        raster,
                        blocks: &piece.blocks,
                        casters: piece.blocks.instances * piece.piece.1,
                        view: piece.view,
                        orthographic,
                        target: ShadowTarget::Far { depth: map.target(), clear: piece.piece.0 == 0 },
                        slot: groups.cull.get(&light).map_or(piece.slot, |_| u32::MAX),
                    });
                    maps.mark_drawn(key, piece.piece);
                }
                if let Some(copy) = maps.get(key).and_then(|map| map.copy()) {
                    copy_far_shadow(ctx, far_copy, copy, shadow_view);
                }
            }
            let Some((cull, slot, blocks)) = groups.cull.get(&light) else { continue };
            draw(ctx, &ShadowPart {
                cull,
                raster: &groups.raster,
                blocks,
                casters: blocks.instances,
                view: offset,
                orthographic,
                target: ShadowTarget::Map(shadow_view),
                slot: *slot,
            });
        }
        span.end(ctx.command_encoder());
        ctx.command_encoder().pop_debug_group();
    }
}

/// The depth of a far cascade, drawn in this frame or in an earlier one, into the shadow
/// map: what is nearer to the light stays.
fn copy_far_shadow(ctx: &mut RenderContext, pipeline: &RenderPipeline, far: &BindGroup, shadow_view: &bevy::pbr::ShadowView) {
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("facet_far_shadow_copy"),
        color_attachments: &[],
        depth_stencil_attachment: Some(shadow_view.depth_attachment.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_render_pipeline(pipeline);
    pass.set_bind_group(0, far, &[]);
    pass.draw(0..3, 0..1);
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
