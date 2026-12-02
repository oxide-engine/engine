//! Materiali di Facet: i `StandardMaterial` delle istanze in GPU, per le
//! passate che scrivono il G-buffer deferred di Bevy (M7).
//!
//! Un materiale è un uniform con i parametri e cinque texture (colore,
//! metallic/roughness, normal, emissive, occlusion); se una texture manca si
//! lega quella bianca di ripiego e il bit corrispondente resta spento.

use std::collections::HashMap;

use bevy::asset::AssetId;
use bevy::image::Image;
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::{FallbackImage, GpuImage};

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

/// Ciò che serve di un `StandardMaterial`, estratto nel render world.
#[derive(Clone, Debug)]
pub(crate) struct ExtractedMaterial {
    params: GpuMaterial,
    /// Colore, metallic/roughness, normal, emissive, occlusion.
    textures: [Option<AssetId<Image>>; 5],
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
        }
    }

    fn fallback() -> Self {
        Self::new(&StandardMaterial::default())
    }
}

/// Materiale di ogni istanza Facet nel main world (`None` = di ripiego).
pub(crate) type InstanceMaterial = Option<AssetId<StandardMaterial>>;

#[derive(Resource, Default)]
pub(crate) struct ExtractedMaterials(HashMap<AssetId<StandardMaterial>, ExtractedMaterial>);

pub(crate) fn extract_materials(
    instances: Extract<Query<&MeshMaterial3d<StandardMaterial>, With<super::FacetMesh3d>>>,
    assets: Extract<Res<Assets<StandardMaterial>>>,
    mut materials: ResMut<ExtractedMaterials>,
) {
    materials.0.clear();
    for handle in &instances {
        let id = handle.id();
        if let Some(material) = assets.get(id) {
            materials.0.entry(id).or_insert_with(|| ExtractedMaterial::new(material));
        }
    }
}

pub(crate) fn instance_material(entity_material: Option<&MeshMaterial3d<StandardMaterial>>) -> InstanceMaterial {
    entity_material.map(|m| m.id())
}

/// Materiali in uso in questo frame, nell'ordine degli indici che gli shader
/// trovano nelle istanze.
#[derive(Resource, Default)]
pub(crate) struct FacetMaterials {
    slots: Vec<InstanceMaterial>,
    index: HashMap<InstanceMaterial, u32>,
    pub(crate) bind_groups: Vec<BindGroup>,
    sampler: Option<Sampler>,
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
    materials.bind_groups = materials
        .slots
        .iter()
        .map(|slot| {
            let mut material = slot
                .and_then(|id| extracted.0.get(&id).cloned())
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
        })
        .collect();
}

#[cfg(test)]
mod tests {
    #[test]
    fn dimensione_del_materiale() {
        assert_eq!(size_of::<super::GpuMaterial>(), 80);
    }
}
