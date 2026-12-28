//! Virtual textures in the `StandardMaterial` of the ordinary meshes: the ones Facet does not
//! draw, as skinned, transparent and very small ones.
//!
//! Bevy's shader does not know about tiles. A material with virtual textures has a twin, the
//! same material with the virtual ones moved to an extension ([`VirtualStandard`]) whose
//! shader (`standard.wesl`) reads them from the tiles. Only the renderer sees it: the entity
//! keeps its `MeshMaterial3d<StandardMaterial>`, that Patina, the editor and the scripts
//! read, and the render world draws it with the twin ([`draw_the_twins`]).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use bevy::asset::UntypedAssetId;
use bevy::ecs::system::SystemParamItem;
use bevy::ecs::system::lifetimeless::SRes;
use bevy::mesh::{MeshVertexBufferLayoutRef, UvChannel};
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, RenderMaterialInstances,
};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::shader::{ShaderDefVal, ShaderRef};

use super::stream::{FIRST_MATERIAL_BINDING, LoadedVirtualTextures, VirtualFile, VirtualTextureBindings, VirtualTextures, pack};

/// The twin of a `StandardMaterial` with virtual textures.
pub type VirtualMaterial = ExtendedMaterial<StandardMaterial, VirtualStandard>;

/// The binding of the parameters; the five textures and their sampler follow.
const FIRST_BINDING: u32 = 160;
/// Where the materials share their bind group ("bindless"), the places of the parameters, of
/// the five textures and of the sampler: after the ones of the `StandardMaterial`, before the
/// bindings of the atlases, that are the same for all.
const INDEX_TABLE: Range<u32> = 50..57;
const TWO_COMPONENTS: u32 = 32;

/// The virtual textures of a material: colour, metallic and roughness, normal, emissive,
/// occlusion.
#[derive(Asset, TypePath, Clone, Debug, Default)]
pub struct VirtualStandard {
    /// The small levels of each one, `None` if it is not virtual.
    textures: [Option<Handle<Image>>; 5],
    numbers: [u32; 5],
    /// `VirtualStandard::flags` in `standard.wesl`.
    flags: u32,
    /// No pixel is thrown away.
    opaque: bool,
}

/// `VirtualStandard` in `standard.wesl`.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuVirtualStandard {
    textures: [u32; 2],
    flags: u32,
    _pad: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct VirtualStandardKey {
    opaque: bool,
}

/// The twin of a material, if some of its textures are virtual.
fn twin_of(material: &StandardMaterial, loaded: &HashMap<AssetId<Image>, Arc<VirtualFile>>) -> Option<VirtualMaterial> {
    let file = |texture: &Option<Handle<Image>>| texture.as_ref().and_then(|texture| loaded.get(&texture.id()));
    let mut base = material.clone();
    let slots = [
        (&mut base.base_color_texture, &material.base_color_channel),
        (&mut base.metallic_roughness_texture, &material.metallic_roughness_channel),
        (&mut base.normal_map_texture, &material.normal_map_channel),
        (&mut base.emissive_texture, &material.emissive_channel),
        (&mut base.occlusion_texture, &material.occlusion_channel),
    ];
    let mut extension = VirtualStandard { opaque: material.alpha_mode == AlphaMode::Opaque, ..default() };
    for (k, (texture, channel)) in slots.into_iter().enumerate() {
        let Some(file) = file(texture) else { continue };
        extension.numbers[k] = file.index;
        extension.flags |= u32::from(*channel == UvChannel::Uv1) << k;
        if k == 2 && file.has_two_components() {
            extension.flags |= TWO_COMPONENTS;
        }
        extension.textures[k] = texture.clone();
        // The depth and shadow passes of Bevy cut the mask out of the small texture.
        if k != 0 || extension.opaque {
            *texture = None;
        }
    }
    (extension.numbers != [0; 5]).then_some(VirtualMaterial { base, extension })
}

/// The twins, by the material they are drawn in place of.
#[derive(Resource, Default)]
pub(crate) struct VirtualTwins(HashMap<AssetId<StandardMaterial>, Handle<VirtualMaterial>>);

/// Makes the twins, and makes them again when their material, their textures or the atlases
/// change.
#[allow(clippy::too_many_arguments)]
pub(crate) fn make_twins(
    mut events: MessageReader<AssetEvent<StandardMaterial>>,
    loaded: Res<LoadedVirtualTextures>,
    textures: Res<VirtualTextures>,
    standard: Option<Res<Assets<StandardMaterial>>>,
    twins: Option<ResMut<Assets<VirtualMaterial>>>,
    mut known: ResMut<VirtualTwins>,
    mut users: Query<&mut MeshMaterial3d<StandardMaterial>>,
    mut generation: Local<u32>,
) {
    let (Some(standard), Some(mut twins)) = (standard, twins) else { return };
    if loaded.0.is_empty() && known.0.is_empty() {
        events.clear();
        return;
    }
    let mut changed: HashSet<AssetId<StandardMaterial>> = events
        .read()
        .filter_map(|event| match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::Removed { id } => Some(*id),
            _ => None,
        })
        .collect();
    if loaded.is_changed() {
        changed.extend(standard.iter().map(|(id, _)| id));
        changed.extend(known.0.keys());
    }
    changed.retain(|id| match (standard.get(*id).and_then(|material| twin_of(material, &loaded.0)), known.0.get(id)) {
        (Some(twin), Some(handle)) => twins.insert(handle.id(), twin).is_ok(),
        (Some(twin), None) => {
            known.0.insert(*id, twins.add(twin));
            true
        }
        (None, Some(_)) => known.0.remove(id).is_some(),
        (None, None) => false,
    });
    // Others are the atlases: the bind groups are to be made again.
    if std::mem::replace(&mut *generation, textures.generation()) != textures.generation() {
        for (id, handle) in &known.0 {
            if changed.insert(*id) {
                // Writing is what marks an asset as changed.
                twins.get_mut(handle).map(bevy::asset::AssetMut::into_inner);
            }
        }
    }
    if changed.is_empty() {
        return;
    }
    for mut material in &mut users {
        if changed.contains(&material.id()) {
            material.set_changed();
        }
    }
}

/// In the render world, after Bevy says which material draws each mesh: the ones that have a
/// twin are drawn with it.
#[allow(clippy::type_complexity)]
pub(crate) fn draw_the_twins(
    mut instances: ResMut<RenderMaterialInstances>,
    twins: Extract<Res<VirtualTwins>>,
    changed: Extract<
        Query<(Entity, &MeshMaterial3d<StandardMaterial>), Or<(Changed<ViewVisibility>, Changed<MeshMaterial3d<StandardMaterial>>)>>,
    >,
) {
    if twins.0.is_empty() {
        return;
    }
    for (entity, material) in &changed {
        if let Some(twin) = twins.0.get(&material.id())
            && let Some(instance) = instances.instances.get_mut(&MainEntity::from(entity))
            && instance.asset_id == UntypedAssetId::from(material.id())
        {
            instance.asset_id = twin.id().untyped();
        }
    }
}

impl AsBindGroup for VirtualStandard {
    type Data = VirtualStandardKey;
    type Param = (SRes<RenderAssets<GpuImage>>, SRes<FallbackImage>, SRes<VirtualTextureBindings>);

    fn label() -> &'static str {
        "virtual_standard"
    }

    fn bind_group_data(&self) -> Self::Data {
        VirtualStandardKey { opaque: self.opaque }
    }

    fn bindless_slot_count() -> Option<BindlessSlabResourceLimit> {
        StandardMaterial::bindless_slot_count()
    }

    fn bindless_supported(device: &RenderDevice) -> bool {
        StandardMaterial::bindless_supported(device)
    }

    fn bindless_descriptor() -> Option<BindlessDescriptor> {
        let mut resources = vec![BindlessResourceType::None; INDEX_TABLE.start as usize];
        resources.push(BindlessResourceType::DataBuffer);
        resources.extend([BindlessResourceType::Texture2d; 5]);
        resources.push(BindlessResourceType::SamplerFiltering);
        Some(BindlessDescriptor {
            resources: Cow::Owned(resources),
            buffers: Cow::Owned(vec![BindlessBufferDescriptor {
                binding_number: BindingNumber(FIRST_BINDING + 1),
                bindless_index: BindlessIndex(INDEX_TABLE.start),
                size: Some(size_of::<GpuVirtualStandard>()),
            }]),
            index_tables: Cow::Owned(vec![BindlessIndexTableDescriptor {
                indices: BindlessIndex(INDEX_TABLE.start)..BindlessIndex(INDEX_TABLE.end),
                binding_number: BindingNumber(FIRST_BINDING),
            }]),
        })
    }

    fn build_bind_group(
        &self,
        _layout: &BindGroupLayout,
        device: &RenderDevice,
        (images, fallback, tiles): &mut SystemParamItem<'_, '_, Self::Param>,
        force_no_bindless: bool,
        output: &mut BindGroupBuilder,
    ) -> Result<(), AsBindGroupError> {
        let gpu = GpuVirtualStandard { textures: pack(self.numbers), flags: self.flags, _pad: 0 };
        let first = if Self::bindless_supported(device) && !force_no_bindless {
            let start = output.data_buffer.len() as u32;
            output.data_buffer.extend_from_slice(bytemuck::bytes_of(&gpu));
            let end = output.data_buffer.len() as u32;
            output.push((INDEX_TABLE.start, UnpreparedBindingResource::Data(start..end)));
            INDEX_TABLE.start
        } else {
            output.push((
                FIRST_BINDING,
                UnpreparedBindingResource::Buffer(device.create_buffer_with_data(&BufferInitDescriptor {
                    label: Some("virtual_standard"),
                    contents: bytemuck::bytes_of(&gpu),
                    usage: BufferUsages::UNIFORM,
                })),
            ));
            FIRST_BINDING
        };
        let mut how = None;
        for (binding, handle) in (first + 1..).zip(&self.textures) {
            let image = match handle {
                Some(handle) => images.get(handle).ok_or(AsBindGroupError::RetryNextUpdate)?,
                None => &fallback.d2,
            };
            if handle.is_some() {
                how.get_or_insert(&image.sampler);
            }
            output.push((binding, UnpreparedBindingResource::TextureView(TextureViewDimension::D2, image.texture_view.clone())));
        }
        let how = how.unwrap_or(&fallback.d2.sampler).clone();
        output.push((first + 6, UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, how)));
        output.extend(tiles.unprepared());
        Ok(())
    }

    fn bind_group_layout_entries(device: &RenderDevice, force_no_bindless: bool) -> Vec<BindGroupLayoutEntry> {
        let shared = VirtualTextureBindings::layout(FIRST_MATERIAL_BINDING, ShaderStages::FRAGMENT);
        if Self::bindless_supported(device) && !force_no_bindless {
            // The arrays of textures and samplers are the ones of the `StandardMaterial`.
            let own = BindGroupLayoutEntries::with_indices(
                ShaderStages::FRAGMENT,
                (
                    (FIRST_BINDING, storage_buffer_read_only_sized(false, None)),
                    (FIRST_BINDING + 1, storage_buffer_read_only_sized(false, None)),
                ),
            );
            return [own.to_vec(), shared].concat();
        }
        let texture = || texture_2d(TextureSampleType::Float { filterable: true });
        let own = BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            (
                (FIRST_BINDING, uniform_buffer_sized(false, std::num::NonZero::new(size_of::<GpuVirtualStandard>() as u64))),
                (FIRST_BINDING + 1, texture()),
                (FIRST_BINDING + 2, texture()),
                (FIRST_BINDING + 3, texture()),
                (FIRST_BINDING + 4, texture()),
                (FIRST_BINDING + 5, texture()),
                (FIRST_BINDING + 6, sampler(SamplerBindingType::Filtering)),
            ),
        );
        [own.to_vec(), shared].concat()
    }
}

impl MaterialExtension for VirtualStandard {
    fn fragment_shader() -> ShaderRef {
        "embedded://oxide_render/virtual_texture/standard.wesl".into()
    }

    fn deferred_fragment_shader() -> ShaderRef {
        Self::fragment_shader()
    }

    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(fragment) = descriptor.fragment.as_mut() else { return Ok(()) };
        // The meshes that fade into one another throw pixels away.
        let fades = fragment.shader_defs.iter().any(|def| matches!(def, ShaderDefVal::Bool(name, true) if name == "VISIBILITY_RANGE_DITHER"));
        fragment.shader_defs.push("VIRTUAL_TEXTURE_IN_MATERIAL".into());
        if key.bind_group_data.opaque && !fades {
            fragment.shader_defs.push("VIRTUAL_OPAQUE".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture_files::ktx2::tests::sample;
    use crate::texture_files::tiles::{Set, TileFile};

    fn loaded(images: &[(Handle<Image>, u32, u32)]) -> HashMap<AssetId<Image>, Arc<VirtualFile>> {
        images
            .iter()
            .map(|(image, index, format)| {
                let bytes = Set::one(sample(1024, 1024, *format)).cut().unwrap().unwrap().tiles;
                let tiles = TileFile::open(|offset, len| Ok(bytes[offset as usize..(offset + len) as usize].to_vec())).unwrap();
                (image.id(), Arc::new(VirtualFile { path: format!("{index}.stream.ktx2"), index: *index, tiles }))
            })
            .collect()
    }

    #[test]
    fn the_twin_has_the_virtual_textures_apart() {
        let mut images = Assets::<Image>::default();
        let [wall, bumps, plain] = [0; 3].map(|_| images.add(Image::default()));
        let files = loaded(&[(wall.clone(), 3, 146), (bumps.clone(), 7, 141)]);
        let material = StandardMaterial {
            base_color_texture: Some(wall.clone()),
            normal_map_texture: Some(bumps),
            emissive_texture: Some(plain.clone()),
            emissive_channel: UvChannel::Uv1,
            ..default()
        };
        let twin = twin_of(&material, &files).unwrap();
        assert_eq!(twin.extension.numbers, [3, 0, 7, 0, 0]);
        assert_eq!(twin.extension.flags, TWO_COMPONENTS, "the emissive is an ordinary texture");
        assert!(twin.base.base_color_texture.is_none() && twin.base.normal_map_texture.is_none());
        assert_eq!(twin.base.emissive_texture, Some(plain.clone()));
        // The mask is cut out of the small levels in the shadows.
        let leaves = StandardMaterial { alpha_mode: AlphaMode::Mask(0.5), ..material };
        let twin = twin_of(&leaves, &files).unwrap();
        assert_eq!(twin.base.base_color_texture, Some(wall));
        assert!(!twin.extension.opaque);
        assert!(twin_of(&StandardMaterial { base_color_texture: Some(plain), ..default() }, &files).is_none());
    }

    #[test]
    fn a_material_follows_its_textures() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .init_asset::<VirtualMaterial>()
            .init_resource::<LoadedVirtualTextures>()
            .init_resource::<VirtualTextures>()
            .init_resource::<VirtualTwins>()
            .add_systems(PreUpdate, make_twins);
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(Image::default());
        let material = StandardMaterial { base_color_texture: Some(image.clone()), ..default() };
        let material = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(material);
        app.world_mut().spawn(MeshMaterial3d(material.clone()));
        app.update();
        assert!(app.world().resource::<VirtualTwins>().0.is_empty());
        app.world_mut().resource_mut::<LoadedVirtualTextures>().0 = loaded(&[(image, 1, 146)]);
        app.update();
        let twin = app.world().resource::<VirtualTwins>().0[&material.id()].clone();
        assert!(app.world().resource::<Assets<VirtualMaterial>>().get(&twin).is_some());
        app.world_mut().resource_mut::<LoadedVirtualTextures>().0.clear();
        app.update();
        assert!(app.world().resource::<VirtualTwins>().0.is_empty(), "an ordinary material again");
    }

    #[test]
    fn the_systems_start() {
        let mut world = World::new();
        world.init_resource::<bevy::render::MainWorld>();
        IntoSystem::into_system(draw_the_twins).initialize(&mut world);
    }
}
