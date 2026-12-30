//! Facet materials: the `StandardMaterial`s of the instances on the GPU, for the
//! passes that write Bevy's deferred G-buffer (M7).
//!
//! A material is a uniform with the parameters and five textures (color,
//! metallic/roughness, normal, emissive, occlusion); if a texture is missing the
//! white fallback one is bound and the corresponding bit stays off.
//!
//! Alpha mask: the raster (which has no material bind groups) discards
//! pixels below the threshold by reading [`GpuAlphaMaterial`] per slot and the color
//! texture from a binding array of [`MAX_ALPHA_TEXTURES`] elements.
//!
//! Graph materials (opaque or Masked, also with World Position Offset): the slot
//! also has the pipeline of its shader (`facet/graph.rs`) and a bind group with
//! the parameters, the eight textures and the two samplers of the graph. Until the pipeline
//! is ready, or if it does not compile, the slot is drawn with the fallback
//! material.
//!
//! Masked graphs or those with World Position Offset also have the raster
//! pipelines (view and shadows): when they are ready the slot takes a raster
//! group ([`RasterBin`], `raster_bin` in [`GpuAlphaMaterial`]) and the common
//! raster leaves its clusters to those. Until they are, a Masked graph
//! is drawn without the mask; one with the offset with the fallback material
//! and without the offset, because the graph's materials pass
//! rebuilds the moved triangles and would not match the common raster.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::math::Affine2;
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::{FallbackImage, GpuImage};

use crate::material_graph::GraphMaterialAsset;
use crate::material_graph::core::codegen::{MAX_PARAMS, MAX_TEXTURES};

const BASE_TEXTURE: u32 = 1;
const METALLIC_ROUGHNESS_TEXTURE: u32 = 2;
const NORMAL_TEXTURE: u32 = 4;
const EMISSIVE_TEXTURE: u32 = 8;
const OCCLUSION_TEXTURE: u32 = 16;
const UNLIT: u32 = 32;
const FLIP_NORMAL_Y: u32 = 64;
const TWO_COMPONENT_NORMAL: u32 = 128;
const FOG: u32 = 256;
/// The alpha of the vertex colors is ambient occlusion (opaque materials only).
const VERTEX_OCCLUSION: u32 = 512;

/// `Material` in `facet.wesl` (80 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuMaterial {
    base_color: [f32; 4],
    emissive: [f32; 4],
    uv_x: [f32; 2],
    uv_y: [f32; 2],
    uv_offset: [f32; 2],
    metallic: f32,
    roughness: f32,
    reflectance: f32,
    flags: u32,
    /// The numbers of the textures that are virtual ([`crate::virtual_texture::stream::pack`]).
    virtual_textures: [u32; 2],
}

/// Distinct color textures of the materials with alpha mask in a frame
/// (`binding_array` in the raster): beyond that, alpha comes only from the base color.
pub(crate) const MAX_ALPHA_TEXTURES: u32 = 256;

/// No texture (for [`GpuAlphaMaterial::texture`]).
const NO_TEXTURE: u32 = u32::MAX;

/// `AlphaMaterial` in `facet.wesl` (48 bytes): what the raster needs for the alpha test.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuAlphaMaterial {
    uv_x: [f32; 2],
    uv_y: [f32; 2],
    uv_offset: [f32; 2],
    /// Zero or negative: opaque material, no test.
    cutoff: f32,
    base_alpha: f32,
    /// Index in the binding array, or [`NO_TEXTURE`].
    texture: u32,
    /// Raster group of the Masked graphs (1 + index in
    /// [`FacetMaterials::bins`]), 0 = common raster.
    raster_bin: u32,
    /// The estimated cost of the material, as a fraction of the Shader
    /// Complexity scale (`crate::shader_complexity`).
    complexity: f32,
    /// The number of the texture if it is a virtual one.
    virtual_texture: u32,
}

/// Raster groups per frame (`MAX_BINS` in `bins.wesl`), the first is not used.
pub(crate) const MAX_RASTER_BINS: usize = 64;

/// What is needed of a `StandardMaterial`, extracted into the render world.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedMaterial {
    params: GpuMaterial,
    /// Color, metallic/roughness, normal, emissive, occlusion.
    textures: [Option<AssetId<Image>>; 5],
    /// Alpha mask threshold (`AlphaMode::Mask`).
    alpha_cutoff: Option<f32>,
    /// The estimated cost (fraction of the Shader Complexity scale).
    complexity: f32,
}

impl ExtractedMaterial {
    fn new(m: &StandardMaterial) -> Self {
        let mut flags = 0;
        if m.unlit {
            flags |= UNLIT;
        }
        if m.flip_normal_map_y {
            flags |= FLIP_NORMAL_Y;
        }
        if m.fog_enabled {
            flags |= FOG;
        }
        if matches!(m.alpha_mode, AlphaMode::Opaque) {
            flags |= VERTEX_OCCLUSION;
        }
        let t = m.uv_transform;
        Self {
            params: GpuMaterial {
                base_color: LinearRgba::from(m.base_color).to_f32_array(),
                emissive: m.emissive.to_f32_array(),
                uv_x: t.matrix2.x_axis.to_array(),
                uv_y: t.matrix2.y_axis.to_array(),
                uv_offset: t.translation.to_array(),
                metallic: m.metallic,
                roughness: m.perceptual_roughness,
                reflectance: m.reflectance,
                flags,
                virtual_textures: [0; 2],
            },
            textures: [
                m.base_color_texture.as_ref().map(|h| h.id()),
                m.metallic_roughness_texture.as_ref().map(|h| h.id()),
                m.normal_map_texture.as_ref().map(|h| h.id()),
                m.emissive_texture.as_ref().map(|h| h.id()),
                m.occlusion_texture.as_ref().map(|h| h.id()),
            ],
            // Facet does not draw transparency: whoever gets here with a
            // transparent material (`alpha_blend_as_mask` at import) is a
            // cutout, drawn as an alpha mask at 0.5.
            alpha_cutoff: match m.alpha_mode {
                AlphaMode::Opaque => None,
                AlphaMode::Mask(cutoff) => Some(cutoff),
                _ => Some(0.5),
            },
            complexity: crate::shader_complexity::standard_material_cost(m).0.normalized(),
        }
    }

    fn fallback() -> Self {
        Self::new(&StandardMaterial::default())
    }
}

/// Material of each Facet instance in the main world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InstanceMaterial {
    /// No material: the fallback one (`StandardMaterial::default()`).
    Fallback,
    Standard(AssetId<StandardMaterial>),
    Graph(AssetId<GraphMaterialAsset>),
}

/// Bits of `immediates.b` in the pass of a graph (`OXMAT_FACET_*` in `graph.rs`).
const GRAPH_UNLIT: u32 = 1;
const GRAPH_FOG: u32 = 2;

/// What is needed of a graph material that Facet can draw.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedGraphMaterial {
    /// The shader of the Facet materials pass (`graph::module`).
    shader: Handle<Shader>,
    params: [Vec4; MAX_PARAMS],
    textures: [Option<AssetId<Image>>; MAX_TEXTURES],
    /// The numbers of the ones that are virtual.
    virtual_textures: [u32; MAX_TEXTURES],
    flags: u32,
    /// Masked or with World Position Offset: mask and offset are
    /// evaluated in the graph's raster.
    own_raster: bool,
    /// World Position Offset: without the graph's raster it is not drawn.
    displaced: bool,
    /// By how much the culling widens the cluster bounds, in meters.
    margin: f32,
    /// The outline of what it covers changes by itself, with the time or the weather.
    moves_itself: bool,
    /// The estimated cost (fraction of the Shader Complexity scale).
    complexity: f32,
}

impl ExtractedGraphMaterial {
    /// `None` for graphs that Facet does not draw (translucent): the instance uses
    /// the fallback material until the primitive goes back to being a normal mesh.
    fn new(m: &GraphMaterialAsset) -> Option<Self> {
        let g = &m.extension;
        let mut flags = 0;
        if m.base.unlit {
            flags |= GRAPH_UNLIT;
        }
        if m.base.fog_enabled {
            flags |= GRAPH_FOG;
        }
        Some(Self {
            shader: g.facet_shader.clone()?,
            params: g.params.v,
            textures: std::array::from_fn(|slot| g.textures[slot].as_ref().map(|h| h.id())),
            virtual_textures: g.virtual_textures,
            flags,
            own_raster: matches!(m.base.alpha_mode, AlphaMode::Mask(_)) || g.uses_wpo,
            displaced: g.uses_wpo,
            margin: if g.uses_wpo { g.facet_wpo_margin } else { 0.0 },
            moves_itself: g.moving_outline,
            complexity: crate::shader_complexity::graph_material_cost(m).0.normalized(),
        })
    }
}

#[derive(Resource, Default)]
pub(crate) struct ExtractedMaterials {
    standard: HashMap<AssetId<StandardMaterial>, ExtractedMaterial>,
    graph: HashMap<AssetId<GraphMaterialAsset>, ExtractedGraphMaterial>,
}

impl ExtractedMaterials {
    pub(crate) fn motion(&self, material: &InstanceMaterial) -> Motion {
        let InstanceMaterial::Graph(id) = material else { return Motion::default() };
        self.graph.get(id).map_or_else(Motion::default, |graph| Motion { margin: graph.margin, by_itself: graph.moves_itself })
    }
}

/// How a material moves what it covers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Motion {
    /// By how much the culling widens the clusters of an instance (World Position Offset), in
    /// metres.
    pub margin: f32,
    /// The outline changes by itself: vertices moved or holes cut with the time or the weather.
    pub by_itself: bool,
}

/// The materials of the instances, as they are now. After `extract_instances` and
/// `extract_bulk`, that know which are in use: a hundred for twenty thousand instances, and
/// asking each of these took a millisecond at every frame.
pub(crate) fn extract_materials(
    instances: Res<super::render::ExtractedInstances>,
    bulk: Res<super::bulk::BulkInstances>,
    assets: Extract<Res<Assets<StandardMaterial>>>,
    graph_assets: Extract<Option<Res<Assets<GraphMaterialAsset>>>>,
    mut materials: ResMut<ExtractedMaterials>,
) {
    materials.standard.clear();
    materials.graph.clear();
    for material in instances.materials().chain(bulk.materials()) {
        match material {
            InstanceMaterial::Fallback => {}
            InstanceMaterial::Standard(id) => {
                if let Entry::Vacant(new) = materials.standard.entry(id)
                    && let Some(material) = assets.get(id)
                {
                    new.insert(ExtractedMaterial::new(material));
                }
            }
            InstanceMaterial::Graph(id) => {
                if let Entry::Vacant(new) = materials.graph.entry(id)
                    && let Some(material) = graph_assets.as_deref().and_then(|assets| assets.get(id)).and_then(ExtractedGraphMaterial::new)
                {
                    new.insert(material);
                }
            }
        }
    }
}

/// The material of an instance: the graph one if there is one (set by whoever resolves the
/// `GraphMaterial` in place of the standard one).
pub(crate) fn instance_material(
    standard: Option<&MeshMaterial3d<StandardMaterial>>,
    graph: Option<&MeshMaterial3d<GraphMaterialAsset>>,
) -> InstanceMaterial {
    match (graph, standard) {
        (Some(graph), _) => InstanceMaterial::Graph(graph.id()),
        (None, Some(standard)) => InstanceMaterial::Standard(standard.id()),
        (None, None) => InstanceMaterial::Fallback,
    }
}

/// The pass of a slot in the G-buffer.
pub(crate) struct MaterialDraw {
    /// The standard material, or the fallback one for graphs.
    pub(crate) bind_group: BindGroup,
    pub(crate) graph: Option<GraphDraw>,
    /// Some of its textures are virtual.
    pub(crate) tiled: bool,
}

/// A slot with a graph material.
pub(crate) struct GraphDraw {
    /// One per G-buffer variant, like `FacetPipelines::material`.
    pub(crate) pipelines: [CachedRenderPipelineId; 4],
    pub(crate) bind_group: BindGroup,
    /// `immediates.b`: unlit, fog.
    pub(crate) flags: u32,
    /// Masked or with offset: raster of the view and of the shadows
    /// (perspective, orthographic).
    raster: Option<[CachedRenderPipelineId; 3]>,
    pages: Option<CachedRenderPipelineId>,
    /// World Position Offset: without a raster group it goes back to the fallback.
    displaced: bool,
}

/// The pipelines of a graph shader.
#[derive(Clone, Copy)]
struct GraphPipelines {
    material: [CachedRenderPipelineId; 4],
    raster: Option<[CachedRenderPipelineId; 3]>,
    /// Of those with a raster of their own, into the pages of a virtual shadow map: from the
    /// first frame that has one.
    pages: Option<CachedRenderPipelineId>,
    /// That pipeline is there: what the pages drew before has nothing of this graph.
    in_pages: bool,
}

/// A raster group: the slots of a Masked graph or one with offset, drawn by its
/// pipelines with the bind group of the slot (`draws[slot].graph`).
pub(crate) struct RasterBin {
    pub(crate) slot: usize,
    /// View, perspective shadows, orthographic shadows.
    pub(crate) pipelines: [CachedRenderPipelineId; 3],
    /// The pages of a virtual shadow map.
    pub(crate) pages: Option<CachedRenderPipelineId>,
}

/// What the bind group of a standard material is made with.
type StandardParts = (GpuMaterial, [TextureViewId; 5]);

/// What that of a graph material is made with: its own textures and that of the weather, the
/// buffers of the weather.
type GraphParts = ([Vec4; MAX_PARAMS], [u32; MAX_TEXTURES], [TextureViewId; MAX_TEXTURES + 1], [BufferId; 2]);

/// Bind groups, each with what it was made with.
type Made<I, W> = HashMap<I, (W, BindGroup)>;

/// The bind group of `id`: the one there was, if it was made with the same things.
fn made_with<I: Eq + std::hash::Hash, W: PartialEq>(made: &mut Made<I, W>, id: I, with: W, make: impl FnOnce(&W) -> BindGroup) -> BindGroup {
    if let Some((_, there)) = made.get(&id).filter(|(was, _)| *was == with) {
        return there.clone();
    }
    let bind_group = make(&with);
    made.insert(id, (with, bind_group.clone()));
    bind_group
}

/// Materials in use in this frame, in the order of the indices that the shaders
/// find in the instances.
#[derive(Resource, Default)]
pub(crate) struct FacetMaterials {
    slots: Vec<InstanceMaterial>,
    index: HashMap<InstanceMaterial, u32>,
    pub(crate) draws: Vec<MaterialDraw>,
    sampler: Option<Sampler>,
    /// The two graph samplers: repeating and clamped to the edge.
    graph_samplers: Option<(Sampler, Sampler)>,
    /// The pipelines per graph shader, created at the first instance that uses it.
    graph_pipelines: HashMap<AssetId<Shader>, GraphPipelines>,
    /// Graph shaders that do not compile in Facet (already in the log).
    graph_failures: HashSet<AssetId<Shader>>,
    /// The bind groups of the materials of the last frame: most are the same.
    made: Made<InstanceMaterial, StandardParts>,
    made_graphs: Made<AssetId<GraphMaterialAsset>, GraphParts>,
    made_alpha: Made<(), (Vec<GpuAlphaMaterial>, Vec<TextureViewId>)>,
    /// Group 1 of the raster: alpha test per slot and color texture (always
    /// [`MAX_ALPHA_TEXTURES`], the free ones with the fallback one).
    pub(crate) alpha: Option<BindGroup>,
    /// Some of the masks are virtual textures.
    pub(crate) tiled_masks: bool,
    /// The raster groups of this frame: group `i + 1` is `bins[i]`.
    pub(crate) bins: Vec<RasterBin>,
}

impl FacetMaterials {
    pub(crate) fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
    }

    /// The transform of the UVs and the textures of each slot; nothing for a graph material,
    /// that asks for its textures by itself.
    pub(crate) fn standard_textures<'a>(
        &'a self,
        extracted: &'a ExtractedMaterials,
    ) -> impl Iterator<Item = (Affine2, [Option<AssetId<Image>>; 5])> + 'a {
        self.slots.iter().map(|slot| match slot {
            InstanceMaterial::Standard(id) => extracted.standard.get(id).map_or_else(Default::default, |material| {
                let params = &material.params;
                let matrix = Mat2::from_cols(params.uv_x.into(), params.uv_y.into());
                (Affine2::from_mat2_translation(matrix, params.uv_offset.into()), material.textures)
            }),
            _ => Default::default(),
        })
    }

    /// Index of the material, assigned at the first instance that uses it.
    pub(crate) fn slot(&mut self, material: InstanceMaterial) -> u32 {
        *self.index.entry(material).or_insert_with(|| {
            self.slots.push(material);
            self.slots.len() as u32 - 1
        })
    }
}

pub(crate) fn material_layout() -> BindGroupLayoutDescriptor {
    let texture = || texture_2d(TextureSampleType::Float { filterable: true });
    BindGroupLayoutDescriptor::new(
        "facet_material_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, Some(std::num::NonZero::new(size_of::<GpuMaterial>() as u64).unwrap())),
                texture(),
                texture(),
                texture(),
                texture(),
                texture(),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    )
}

/// Group 1 of the pass of a graph material: the bindings that `codegen`
/// declares (parameters uniform, eight textures, two samplers, the weather). The
/// vertex sees them too: in the graph's raster the World Position Offset reads them.
pub(crate) fn graph_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor { label: "facet_graph_layout".into(), entries: graph_layout_entries() }
}

/// The bindings 110–125 of a graph material, the same in Bevy's pipelines and here.
pub(crate) fn graph_layout_entries() -> Vec<BindGroupLayoutEntry> {
    let texture = || texture_2d(TextureSampleType::Float { filterable: true });
    let size = |bytes: usize| std::num::NonZero::new(bytes as u64);
    BindGroupLayoutEntries::with_indices(
        ShaderStages::VERTEX_FRAGMENT,
        (
            (110, uniform_buffer_sized(false, size(MAX_PARAMS * size_of::<Vec4>()))),
            (111, texture()),
            (112, texture()),
            (113, texture()),
            (114, texture()),
            (115, texture()),
            (116, texture()),
            (117, texture()),
            (118, texture()),
            // The numbers of the textures that are virtual.
            (119, uniform_buffer_sized(false, size(MAX_TEXTURES * size_of::<u32>()))),
            (120, sampler(SamplerBindingType::Filtering)),
            (122, sampler(SamplerBindingType::Filtering)),
            (123, uniform_buffer_sized(false, size(size_of::<crate::weather::gpu::GpuWeatherData>()))),
            (124, texture_2d(TextureSampleType::Float { filterable: false })),
            (125, uniform_buffer_sized(false, size(size_of::<crate::weather::depth_map::GpuPrecipitationMap>()))),
        ),
    )
    .to_vec()
}

/// Group 1 of the raster (hardware, software, shadows): alpha mask.
pub(crate) fn alpha_layout() -> BindGroupLayoutDescriptor {
    BindGroupLayoutDescriptor::new(
        "facet_alpha_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::VERTEX_FRAGMENT.union(ShaderStages::COMPUTE),
            (
                (30, storage_buffer_read_only_sized(false, None)),
                (
                    31,
                    texture_2d(TextureSampleType::Float { filterable: true })
                        .count(std::num::NonZero::new(MAX_ALPHA_TEXTURES).unwrap()),
                ),
                (32, sampler(SamplerBindingType::Filtering)),
            ),
        ),
    )
}

/// Bind group of the materials in use (after `prepare_views`, which assigns the indices).
pub(crate) fn prepare_material_bind_groups(
    mut materials: ResMut<FacetMaterials>,
    extracted: Res<ExtractedMaterials>,
    images: Res<RenderAssets<GpuImage>>,
    fallback: Res<FallbackImage>,
    pipelines: Option<Res<super::render::FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    weather: Option<Res<crate::weather::gpu::WeatherDataGpu>>,
    weather_map: Option<Res<crate::weather::depth_map::PrecipitationMapGpu>>,
    streamer: Option<Res<crate::virtual_texture::stream::TileStreamer>>,
    (virtual_shadows, mut shadow_changes): (Res<crate::virtual_shadows::VirtualShadowSettings>, ResMut<crate::virtual_shadows::ShadowChanges>),
) {
    let Some(pipelines) = pipelines else { return };
    let number = |id: AssetId<Image>| streamer.as_ref().map_or(0, |streamer| streamer.index(id));
    let materials = &mut *materials;
    let sampler = materials
        .sampler
        .get_or_insert_with(|| {
            device.create_sampler(&SamplerDescriptor {
                label: Some("facet_material_sampler"),
                address_mode_u: AddressMode::Repeat,
                address_mode_v: AddressMode::Repeat,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                anisotropy_clamp: 8,
                ..default()
            })
        })
        .clone();
    let layout = pipeline_cache.get_bind_group_layout(pipelines.material_layout());
    let graph_samplers = materials
        .graph_samplers
        .get_or_insert_with(|| {
            let graph_sampler = |label, address_mode| {
                device.create_sampler(&SamplerDescriptor {
                    label: Some(label),
                    address_mode_u: address_mode,
                    address_mode_v: address_mode,
                    address_mode_w: address_mode,
                    mag_filter: FilterMode::Linear,
                    min_filter: FilterMode::Linear,
                    mipmap_filter: MipmapFilterMode::Linear,
                    anisotropy_clamp: 8,
                    ..default()
                })
            };
            (
                graph_sampler("facet_graph_sampler_repeat", AddressMode::Repeat),
                graph_sampler("facet_graph_sampler_clamp", AddressMode::ClampToEdge),
            )
        })
        .clone();

    // The new graphs: their pipelines (one per G-buffer variant).
    for slot in &materials.slots {
        let InstanceMaterial::Graph(id) = slot else { continue };
        let Some(graph) = extracted.graph.get(id) else { continue };
        let made = materials.graph_pipelines.entry(graph.shader.id()).or_insert_with(|| GraphPipelines {
            material: pipelines.queue_graph(&pipeline_cache, graph.shader.clone()),
            raster: graph.own_raster.then(|| pipelines.queue_graph_raster(&pipeline_cache, graph.shader.clone())),
            pages: None,
            in_pages: false,
        });
        if virtual_shadows.enabled && graph.own_raster {
            let pages = *made.pages.get_or_insert_with(|| pipelines.queue_graph_pages(&pipeline_cache, graph.shader.clone()));
            let there = pipeline_cache.get_render_pipeline(pages).is_some();
            if there && !made.in_pages {
                shadow_changes.everywhere();
            }
            made.in_pages = there;
        }
    }
    let graph_layout = pipeline_cache.get_bind_group_layout(pipelines.graph_layout());
    let mut made_graphs = std::mem::take(&mut materials.made_graphs);
    let mut graph_draw = |id: &AssetId<GraphMaterialAsset>, failures: &mut HashSet<AssetId<Shader>>| -> Option<GraphDraw> {
        let graph = extracted.graph.get(id)?;
        let (weather, weather_map) = (weather.as_ref()?, weather_map.as_ref()?);
        let shader = graph.shader.id();
        let ids = *materials.graph_pipelines.get(&shader)?;
        if let Some(CachedPipelineState::Err(error)) = ids
            .material
            .iter()
            .chain(ids.raster.iter().flatten())
            .map(|&id| pipeline_cache.get_render_pipeline_state(id))
            .find(|s| matches!(s, CachedPipelineState::Err(_)))
        {
            if failures.insert(shader) {
                error!("Facet: a graph material does not compile in Facet, drawing it with the default material:\n{error}");
            }
            return None;
        }
        let views: [&TextureView; MAX_TEXTURES] =
            graph.textures.map(|texture| texture.and_then(|id| images.get(id)).map_or(&fallback.d2.texture_view, |image| &image.texture_view));
        let of_views = std::array::from_fn(|slot| views.get(slot).copied().unwrap_or(&weather_map.view).id());
        let with = (graph.params, graph.virtual_textures, of_views, [weather.buffer.id(), weather_map.uniform.id()]);
        let bind_group = made_with(&mut made_graphs, *id, with, |_| {
            let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("facet_graph_params"),
                contents: bytemuck::cast_slice(&graph.params),
                usage: BufferUsages::UNIFORM,
            });
            let virtual_textures = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("facet_graph_virtual_textures"),
                contents: bytemuck::cast_slice(&graph.virtual_textures),
                usage: BufferUsages::UNIFORM,
            });
            device.create_bind_group(
                "facet_graph_material",
                &graph_layout,
                &BindGroupEntries::with_indices((
                    (110, uniform.as_entire_binding()),
                    (111, views[0]),
                    (112, views[1]),
                    (113, views[2]),
                    (114, views[3]),
                    (115, views[4]),
                    (116, views[5]),
                    (117, views[6]),
                    (118, views[7]),
                    (119, virtual_textures.as_entire_binding()),
                    (120, &graph_samplers.0),
                    (122, &graph_samplers.1),
                    (123, weather.buffer.as_entire_binding()),
                    (124, &weather_map.view),
                    (125, weather_map.uniform.as_entire_binding()),
                )),
            )
        });
        Some(GraphDraw { pipelines: ids.material, bind_group, flags: graph.flags, raster: ids.raster, pages: ids.pages, displaced: graph.displaced })
    };
    let mut failures = std::mem::take(&mut materials.graph_failures);
    let mut graphs: Vec<Option<GraphDraw>> = materials
        .slots
        .iter()
        .map(|slot| match slot {
            InstanceMaterial::Graph(id) => graph_draw(id, &mut failures),
            _ => None,
        })
        .collect();
    materials.graph_failures = failures;
    made_graphs.retain(|id, _| materials.index.contains_key(&InstanceMaterial::Graph(*id)));
    materials.made_graphs = made_graphs;

    // Masked graphs or those with offset with the raster pipelines ready: one group per slot.
    materials.bins.clear();
    let mut raster_bins = vec![0u32; materials.slots.len()];
    for (slot, graph) in graphs.iter().enumerate() {
        let Some((pipelines, pages)) = graph.as_ref().and_then(|g| Some((g.raster?, g.pages))) else { continue };
        if !pipelines.iter().all(|&id| pipeline_cache.get_render_pipeline(id).is_some()) {
            continue;
        }
        if materials.bins.len() + 1 >= MAX_RASTER_BINS {
            warn_once!(
                "Facet: more than {} masked or World Position Offset graph materials in a frame, the others are drawn without their mask or offset",
                MAX_RASTER_BINS - 1
            );
            break;
        }
        materials.bins.push(RasterBin { slot, pipelines, pages });
        raster_bins[slot] = materials.bins.len() as u32;
    }
    // The offset without its raster does not match: fallback material.
    for (slot, graph) in graphs.iter_mut().enumerate() {
        if graph.as_ref().is_some_and(|graph| graph.displaced) && raster_bins[slot] == 0 {
            *graph = None;
        }
    }

    // Alpha test of the raster: one element per slot (at least one), distinct textures.
    let mut alpha_views: Vec<TextureView> = Vec::new();
    let mut alpha_index: HashMap<AssetId<Image>, u32> = HashMap::new();
    let mut overflow = false;
    let mut alpha: Vec<GpuAlphaMaterial> = materials
        .slots
        .iter()
        .zip(&raster_bins)
        .map(|(slot, &raster_bin)| {
            let material = match slot {
                InstanceMaterial::Standard(id) => extracted.standard.get(id),
                InstanceMaterial::Fallback | InstanceMaterial::Graph(_) => None,
            };
            let complexity = match slot {
                InstanceMaterial::Standard(id) => extracted.standard.get(id).map(|m| m.complexity),
                InstanceMaterial::Graph(id) => extracted.graph.get(id).map(|m| m.complexity),
                InstanceMaterial::Fallback => None,
            }
            .unwrap_or_else(|| crate::shader_complexity::standard_material_cost(&StandardMaterial::default()).0.normalized());
            let opaque = GpuAlphaMaterial {
                uv_x: [1.0, 0.0],
                uv_y: [0.0, 1.0],
                uv_offset: [0.0; 2],
                cutoff: -1.0,
                base_alpha: 1.0,
                texture: NO_TEXTURE,
                raster_bin,
                complexity,
                virtual_texture: 0,
            };
            let Some((m, cutoff)) = material.and_then(|m| Some((m, m.alpha_cutoff?))) else { return opaque };
            let texture = match m.textures[0].and_then(|id| Some((id, images.get(id)?))) {
                Some((id, image)) => match alpha_index.get(&id) {
                    Some(&i) => i,
                    None if (alpha_views.len() as u32) < MAX_ALPHA_TEXTURES => {
                        alpha_views.push(image.texture_view.clone());
                        alpha_index.insert(id, alpha_views.len() as u32 - 1);
                        alpha_views.len() as u32 - 1
                    }
                    None => {
                        overflow = true;
                        NO_TEXTURE
                    }
                },
                None => NO_TEXTURE,
            };
            GpuAlphaMaterial {
                uv_x: m.params.uv_x,
                uv_y: m.params.uv_y,
                uv_offset: m.params.uv_offset,
                cutoff,
                base_alpha: m.params.base_color[3],
                texture,
                raster_bin,
                complexity,
                virtual_texture: m.textures[0].map_or(0, number),
            }
        })
        .collect();
    if overflow {
        warn_once!("Facet: more than {MAX_ALPHA_TEXTURES} alpha-masked textures in a frame, the others only use the base color");
    }
    materials.tiled_masks = alpha.iter().any(|material| material.virtual_texture != 0);
    if alpha.is_empty() {
        alpha.push(bytemuck::Zeroable::zeroed());
    }
    alpha_views.resize(MAX_ALPHA_TEXTURES as usize, fallback.d2.texture_view.clone());
    let with = (alpha, alpha_views.iter().map(TextureView::id).collect());
    materials.alpha = Some(made_with(&mut materials.made_alpha, (), with, |(alpha, _)| {
        let alpha_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_alpha_materials"),
            contents: bytemuck::cast_slice(alpha),
            usage: BufferUsages::STORAGE,
        });
        let alpha_views: Vec<&WgpuTextureView> = alpha_views.iter().map(|v| &**v).collect();
        device.create_bind_group(
            "facet_alpha",
            &pipeline_cache.get_bind_group_layout(pipelines.alpha_layout()),
            &BindGroupEntries::with_indices((
                (30, alpha_buffer.as_entire_binding()),
                (31, &alpha_views[..]),
                (32, &sampler),
            )),
        )
    }));

    let mut made = std::mem::take(&mut materials.made);
    materials.draws = materials
        .slots
        .iter()
        .zip(graphs)
        .map(|(slot, graph)| {
            let mut material = match slot {
                InstanceMaterial::Standard(id) => extracted.standard.get(id).cloned(),
                InstanceMaterial::Fallback | InstanceMaterial::Graph(_) => None,
            }
            .unwrap_or_else(ExtractedMaterial::fallback);
            let numbers = material.textures.map(|texture| texture.map_or(0, number));
            material.params.virtual_textures = crate::virtual_texture::stream::pack(numbers);
            let bits = [BASE_TEXTURE, METALLIC_ROUGHNESS_TEXTURE, NORMAL_TEXTURE, EMISSIVE_TEXTURE, OCCLUSION_TEXTURE];
            let mut of_texture = |place: usize| {
                let bit = bits[place];
                match material.textures[place].and_then(|id| images.get(id)) {
                    Some(image) => {
                        material.params.flags |= bit;
                        if bit == NORMAL_TEXTURE
                            && matches!(
                                image.texture_descriptor.format,
                                TextureFormat::Bc5RgUnorm | TextureFormat::Rg8Unorm | TextureFormat::Rg16Unorm
                            )
                        {
                            material.params.flags |= TWO_COMPONENT_NORMAL;
                        }
                        &image.texture_view
                    }
                    None => &fallback.d2.texture_view,
                }
            };
            let views: [&TextureView; 5] = std::array::from_fn(&mut of_texture);
            let bind_group = made_with(&mut made, *slot, (material.params, views.map(TextureView::id)), |_| {
                let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
                    label: Some("facet_material"),
                    contents: bytemuck::bytes_of(&material.params),
                    usage: BufferUsages::UNIFORM,
                });
                device.create_bind_group(
                    "facet_material",
                    &layout,
                    &BindGroupEntries::sequential((
                        uniform.as_entire_binding(),
                        views[0],
                        views[1],
                        views[2],
                        views[3],
                        views[4],
                        &sampler,
                    )),
                )
            });
            let tiled = numbers.iter().any(|&number| number != 0);
            if tiled {
                pipelines.queue_tiled(&pipeline_cache);
            }
            MaterialDraw { bind_group, graph, tiled }
        })
        .collect();
    made.retain(|slot, _| materials.index.contains_key(slot));
    materials.made = made;
}

#[cfg(test)]
mod tests {
    #[test]
    fn dimensione_del_materiale() {
        assert_eq!(size_of::<super::GpuMaterial>(), 80);
        assert_eq!(size_of::<super::GpuAlphaMaterial>(), 48);
    }
}
