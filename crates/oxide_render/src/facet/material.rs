//! Materiali di Facet: i `StandardMaterial` delle istanze in GPU, per le
//! passate che scrivono il G-buffer deferred di Bevy (M7).
//!
//! Un materiale è un uniform con i parametri e cinque texture (colore,
//! metallic/roughness, normal, emissive, occlusion); se una texture manca si
//! lega quella bianca di ripiego e il bit corrispondente resta spento.
//!
//! Alpha mask: il raster (che non ha i bind group dei materiali) scarta i
//! pixel sotto soglia leggendo [`GpuAlphaMaterial`] per slot e la texture del
//! colore da una binding array di [`MAX_ALPHA_TEXTURES`] elementi.
//!
//! Materiali a grafo (opachi, senza World Position Offset): lo slot ha anche
//! la pipeline del suo shader (`facet/graph.rs`) e un bind group con i
//! parametri, le otto texture e i due sampler del grafo. Finché la pipeline
//! non è pronta, o se non compila, lo slot si disegna con il materiale di
//! ripiego.

use std::collections::{HashMap, HashSet};

use bevy::asset::AssetId;
use bevy::image::Image;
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

/// `Material` in `facet.wesl` (80 byte).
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
    _pad: [u32; 2],
}

/// Texture di colore distinte dei materiali con alpha mask in un frame
/// (`binding_array` nel raster): oltre, l'alpha viene solo dal colore base.
pub(crate) const MAX_ALPHA_TEXTURES: u32 = 256;

/// Nessuna texture (per [`GpuAlphaMaterial::texture`]).
const NO_TEXTURE: u32 = u32::MAX;

/// `AlphaMaterial` in `facet.wesl` (48 byte): ciò che serve al raster per il test alpha.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuAlphaMaterial {
    uv_x: [f32; 2],
    uv_y: [f32; 2],
    uv_offset: [f32; 2],
    /// Zero o negativa: materiale opaco, nessun test.
    cutoff: f32,
    base_alpha: f32,
    /// Indice nella binding array, o [`NO_TEXTURE`].
    texture: u32,
    _pad: [u32; 3],
}

/// Ciò che serve di un `StandardMaterial`, estratto nel render world.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedMaterial {
    params: GpuMaterial,
    /// Colore, metallic/roughness, normal, emissive, occlusion.
    textures: [Option<AssetId<Image>>; 5],
    /// Soglia dell'alpha mask (`AlphaMode::Mask`).
    alpha_cutoff: Option<f32>,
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
                _pad: [0; 2],
            },
            textures: [
                m.base_color_texture.as_ref().map(|h| h.id()),
                m.metallic_roughness_texture.as_ref().map(|h| h.id()),
                m.normal_map_texture.as_ref().map(|h| h.id()),
                m.emissive_texture.as_ref().map(|h| h.id()),
                m.occlusion_texture.as_ref().map(|h| h.id()),
            ],
            // Facet non disegna trasparenze: chi arriva fin qui con un
            // materiale trasparente (`alpha_blend_as_mask` all'import) è un
            // ritaglio, disegnato come alpha mask a 0,5.
            alpha_cutoff: match m.alpha_mode {
                AlphaMode::Opaque => None,
                AlphaMode::Mask(cutoff) => Some(cutoff),
                _ => Some(0.5),
            },
        }
    }

    fn fallback() -> Self {
        Self::new(&StandardMaterial::default())
    }
}

/// Materiale di ogni istanza Facet nel main world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum InstanceMaterial {
    /// Nessun materiale: quello di ripiego (`StandardMaterial::default()`).
    Fallback,
    Standard(AssetId<StandardMaterial>),
    Graph(AssetId<GraphMaterialAsset>),
}

/// Bit di `immediates.b` nella passata di un grafo (`OXMAT_FACET_*` in `graph.rs`).
const GRAPH_UNLIT: u32 = 1;
const GRAPH_FOG: u32 = 2;

/// Ciò che serve di un materiale a grafo che Facet può disegnare.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedGraphMaterial {
    /// Lo shader della passata dei materiali di Facet (`graph::module`).
    shader: Handle<Shader>,
    params: [Vec4; MAX_PARAMS],
    textures: [Option<AssetId<Image>>; MAX_TEXTURES],
    flags: u32,
}

impl ExtractedGraphMaterial {
    /// `None` per i grafi che Facet non disegna (mascherati, trasparenti, con
    /// World Position Offset): l'istanza usa il materiale di ripiego finché la
    /// primitiva non torna una mesh normale.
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
            textures: [&g.texture0, &g.texture1, &g.texture2, &g.texture3, &g.texture4, &g.texture5, &g.texture6, &g.texture7]
                .map(|t| t.as_ref().map(|h| h.id())),
            flags,
        })
    }
}

#[derive(Resource, Default)]
pub(crate) struct ExtractedMaterials {
    standard: HashMap<AssetId<StandardMaterial>, ExtractedMaterial>,
    graph: HashMap<AssetId<GraphMaterialAsset>, ExtractedGraphMaterial>,
}

pub(crate) fn extract_materials(
    instances: Extract<Query<&MeshMaterial3d<StandardMaterial>, With<super::FacetMesh3d>>>,
    graph_instances: Extract<Query<&MeshMaterial3d<GraphMaterialAsset>, With<super::FacetMesh3d>>>,
    bulk: Extract<Query<&super::FacetInstances>>,
    assets: Extract<Res<Assets<StandardMaterial>>>,
    graph_assets: Extract<Option<Res<Assets<GraphMaterialAsset>>>>,
    mut materials: ResMut<ExtractedMaterials>,
) {
    materials.standard.clear();
    materials.graph.clear();
    for id in instances.iter().map(|h| h.id()).chain(bulk.iter().map(|b| b.material.id())) {
        if let Some(material) = assets.get(id) {
            materials.standard.entry(id).or_insert_with(|| ExtractedMaterial::new(material));
        }
    }
    if let Some(graph_assets) = graph_assets.as_deref() {
        for id in graph_instances.iter().map(|h| h.id()) {
            if !materials.graph.contains_key(&id)
                && let Some(material) = graph_assets.get(id).and_then(ExtractedGraphMaterial::new)
            {
                materials.graph.insert(id, material);
            }
        }
    }
}

/// Il materiale di un'istanza: quello a grafo se c'è (lo mette chi risolve il
/// `GraphMaterial` al posto di quello standard).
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

/// La passata di uno slot nel G-buffer.
pub(crate) struct MaterialDraw {
    /// Il materiale standard, o quello di ripiego per i grafi.
    pub(crate) bind_group: BindGroup,
    pub(crate) graph: Option<GraphDraw>,
}

/// Uno slot con un materiale a grafo.
pub(crate) struct GraphDraw {
    /// Una per variante del G-buffer, come `FacetPipelines::material`.
    pub(crate) pipelines: [CachedRenderPipelineId; 4],
    pub(crate) bind_group: BindGroup,
    /// `immediates.b`: senza luce, nebbia.
    pub(crate) flags: u32,
}

/// Materiali in uso in questo frame, nell'ordine degli indici che gli shader
/// trovano nelle istanze.
#[derive(Resource, Default)]
pub(crate) struct FacetMaterials {
    slots: Vec<InstanceMaterial>,
    index: HashMap<InstanceMaterial, u32>,
    pub(crate) draws: Vec<MaterialDraw>,
    sampler: Option<Sampler>,
    /// I due sampler dei grafi: ripetuto e bloccato al bordo.
    graph_samplers: Option<(Sampler, Sampler)>,
    /// Le pipeline per shader di grafo, create alla prima istanza che lo usa.
    graph_pipelines: HashMap<AssetId<Shader>, [CachedRenderPipelineId; 4]>,
    /// Shader di grafo che non compilano in Facet (già nel log).
    graph_failures: HashSet<AssetId<Shader>>,
    /// Gruppo 1 del raster: test alpha per slot e texture del colore (sempre
    /// [`MAX_ALPHA_TEXTURES`], le libere con quella di ripiego).
    pub(crate) alpha: Option<BindGroup>,
}

impl FacetMaterials {
    pub(crate) fn clear(&mut self) {
        self.slots.clear();
        self.index.clear();
    }

    /// Indice del materiale, assegnato alla prima istanza che lo usa.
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

/// Gruppo 1 della passata di un materiale a grafo: i binding che `codegen`
/// dichiara (uniform dei parametri, otto texture, due sampler).
pub(crate) fn graph_layout() -> BindGroupLayoutDescriptor {
    let texture = || texture_2d(TextureSampleType::Float { filterable: true });
    let params = std::num::NonZero::new((MAX_PARAMS * size_of::<Vec4>()) as u64).unwrap();
    BindGroupLayoutDescriptor::new(
        "facet_graph_layout",
        &BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            (
                (110, uniform_buffer_sized(false, Some(params))),
                (111, texture()),
                (112, texture()),
                (113, texture()),
                (114, texture()),
                (115, texture()),
                (116, texture()),
                (117, texture()),
                (118, texture()),
                (120, sampler(SamplerBindingType::Filtering)),
                (122, sampler(SamplerBindingType::Filtering)),
            ),
        ),
    )
}

/// Gruppo 1 del raster (hardware, software, ombre): alpha mask.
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

/// Bind group dei materiali in uso (dopo `prepare_views`, che assegna gli indici).
pub(crate) fn prepare_material_bind_groups(
    mut materials: ResMut<FacetMaterials>,
    extracted: Res<ExtractedMaterials>,
    images: Res<RenderAssets<GpuImage>>,
    fallback: Res<FallbackImage>,
    pipelines: Option<Res<super::render::FacetPipelines>>,
    pipeline_cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
) {
    let Some(pipelines) = pipelines else { return };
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

    // Test alpha del raster: un elemento per slot (almeno uno), texture distinte.
    let mut alpha_views: Vec<TextureView> = Vec::new();
    let mut alpha_index: HashMap<AssetId<Image>, u32> = HashMap::new();
    let mut overflow = false;
    let mut alpha: Vec<GpuAlphaMaterial> = materials
        .slots
        .iter()
        .map(|slot| {
            let material = match slot {
                InstanceMaterial::Standard(id) => extracted.standard.get(id),
                InstanceMaterial::Fallback | InstanceMaterial::Graph(_) => None,
            };
            let opaque = GpuAlphaMaterial {
                uv_x: [1.0, 0.0],
                uv_y: [0.0, 1.0],
                uv_offset: [0.0; 2],
                cutoff: -1.0,
                base_alpha: 1.0,
                texture: NO_TEXTURE,
                _pad: [0; 3],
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
                _pad: [0; 3],
            }
        })
        .collect();
    if overflow {
        warn_once!("Facet: more than {MAX_ALPHA_TEXTURES} alpha-masked textures in a frame, the others only use the base color");
    }
    if alpha.is_empty() {
        alpha.push(bytemuck::Zeroable::zeroed());
    }
    alpha_views.resize(MAX_ALPHA_TEXTURES as usize, fallback.d2.texture_view.clone());
    let alpha_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("facet_alpha_materials"),
        contents: bytemuck::cast_slice(&alpha),
        usage: BufferUsages::STORAGE,
    });
    let alpha_views: Vec<&WgpuTextureView> = alpha_views.iter().map(|v| &**v).collect();
    materials.alpha = Some(device.create_bind_group(
        "facet_alpha",
        &pipeline_cache.get_bind_group_layout(pipelines.alpha_layout()),
        &BindGroupEntries::with_indices((
            (30, alpha_buffer.as_entire_binding()),
            (31, &alpha_views[..]),
            (32, &sampler),
        )),
    ));

    // I grafi nuovi: le loro pipeline (una per variante del G-buffer).
    for slot in &materials.slots {
        let InstanceMaterial::Graph(id) = slot else { continue };
        let Some(graph) = extracted.graph.get(id) else { continue };
        materials
            .graph_pipelines
            .entry(graph.shader.id())
            .or_insert_with(|| pipelines.queue_graph(&pipeline_cache, graph.shader.clone()));
    }
    let graph_layout = pipeline_cache.get_bind_group_layout(pipelines.graph_layout());
    let graph_draw = |id: &AssetId<GraphMaterialAsset>, failures: &mut HashSet<AssetId<Shader>>| -> Option<GraphDraw> {
        let graph = extracted.graph.get(id)?;
        let shader = graph.shader.id();
        let ids = *materials.graph_pipelines.get(&shader)?;
        if let Some(CachedPipelineState::Err(error)) = ids.iter().map(|&id| pipeline_cache.get_render_pipeline_state(id)).find(|s| matches!(s, CachedPipelineState::Err(_))) {
            if failures.insert(shader) {
                error!("Facet: a graph material does not compile in Facet's material pass, drawing it with the default material:\n{error}");
            }
            return None;
        }
        let views: Vec<&TextureView> = graph
            .textures
            .iter()
            .map(|texture| texture.and_then(|id| images.get(id)).map_or(&fallback.d2.texture_view, |image| &image.texture_view))
            .collect();
        let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("facet_graph_params"),
            contents: bytemuck::cast_slice(&graph.params),
            usage: BufferUsages::UNIFORM,
        });
        let bind_group = device.create_bind_group(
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
                (120, &graph_samplers.0),
                (122, &graph_samplers.1),
            )),
        );
        Some(GraphDraw { pipelines: ids, bind_group, flags: graph.flags })
    };
    let mut failures = std::mem::take(&mut materials.graph_failures);
    let graphs: Vec<Option<GraphDraw>> = materials
        .slots
        .iter()
        .map(|slot| match slot {
            InstanceMaterial::Graph(id) => graph_draw(id, &mut failures),
            _ => None,
        })
        .collect();
    materials.graph_failures = failures;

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
            let bits = [BASE_TEXTURE, METALLIC_ROUGHNESS_TEXTURE, NORMAL_TEXTURE, EMISSIVE_TEXTURE, OCCLUSION_TEXTURE];
            let views: Vec<&TextureView> = material
                .textures
                .iter()
                .zip(bits)
                .map(|(texture, bit)| match texture.and_then(|id| images.get(id)) {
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
                })
                .collect();
            let uniform = device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("facet_material"),
                contents: bytemuck::bytes_of(&material.params),
                usage: BufferUsages::UNIFORM,
            });
            let bind_group = device.create_bind_group(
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
            );
            MaterialDraw { bind_group, graph }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    #[test]
    fn dimensione_del_materiale() {
        assert_eq!(size_of::<super::GpuMaterial>(), 80);
        assert_eq!(size_of::<super::GpuAlphaMaterial>(), 48);
    }
}
