//! The graph materials in the game.
//!
//! - [`MaterialGraphAsset`] (`.oxmat`, `.oxmatfn`) and [`MaterialInstanceAsset`]
//!   (`.oxmatinst`): the Content files, hot-reloaded.
//! - [`GraphMaterial`]: the data component saved in the scene, on
//!   an entity with `Mesh3d`. It indicates a material or an instance and, if needed, the
//!   parameters changed for that entity (by gameplay).
//! - Bevy's material is an `ExtendedMaterial<StandardMaterial,
//!   GraphShader>`: the generated shader replaces that of `StandardMaterial`
//!   in all the passes (forward, deferred G-buffer, prepass, shadows), so
//!   Patina, the rendering settings and the motion vectors all apply. Blend,
//!   shading and two-sidedness become the fields of the base material.
//!
//! The graph is compiled here, on load (`core::compile`): whoever has the same
//! WESL uses the same `Shader` and therefore the same pipeline, and changing a
//! parameter rewrites only the uniform. Instances use the parent's shader;
//! with a different static switch they have a variant of their own.
//!
//! **Facet**: an opaque or Masked graph without World Position Offset also has a
//! shader for Facet (`crate::facet::graph`: mask raster and material
//! pass), and its primitives stay in Facet. The others
//! (translucent, with the offset) Facet does not draw: a glTF primitive with one of these
//! stays the glTF mesh; if the material arrives later, the primitive leaves
//! Facet and is drawn with its fallback mesh. The log says so.
//!
//! Until the files are loaded the mesh keeps the material it had. If
//! the graph has errors, the shader does not compile or a file is missing, the mesh takes
//! the error material (magenta) and the error goes to the log, with the node that
//! causes it; [`GraphMaterials::status`] reports it to the editor.

use super::core::codegen::{CompileOptions, INTERNAL_PREFIX, Compiled, Diagnostic, MAX_PARAMS, MAX_TEXTURES, Severity};
use super::core::graph::{BlendMode, MaterialGraph, PinRef, ShadingModel};
use super::core::instance::{self, InstanceError, MaterialInstance};
use super::core::types::Value;
use crate::ground::{GroundReaders, GroundTexture};
use crate::materials::{error_material, pipelines_ready, shader_by_index, shader_failure, shader_index};
use bevy::asset::io::Reader;
use bevy::asset::{AssetMut, AssetLoadFailedEvent, AssetLoader, LoadContext, LoadState, RenderAssetUsages};
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::camera::primitives::Aabb;
use bevy::mesh::{MeshAttributeCompressionFlags, MeshTag, MeshVertexBufferLayoutRef};
use bevy::material::OpaqueRendererMethod;
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin, ScreenSpaceTransmission,
    ScreenSpaceTransmissionQuality,
};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::shader::ShaderDefVal;
use bevy::ecs::system::{SystemParam, SystemParamItem};
use bevy::ecs::system::lifetimeless::SRes;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, storage_buffer_read_only_sized, texture_2d_array};
use bevy::render::render_resource::{
    AsBindGroup, AsBindGroupError, BindGroupBuilder, BindGroupLayout, BindGroupLayoutEntries, BindGroupLayoutEntry, Buffer, BufferInitDescriptor,
    BufferUsages, Extent3d, Face, RenderPipelineDescriptor, SamplerBindingType, ShaderStages, ShaderType, SpecializedMeshPipelineError,
    TextureDimension, TextureFormat, TextureSampleType, TextureView, TextureViewDimension, UnpreparedBindingResource,
};
use bevy::render::RenderApp;
use bevy::render::storage::GpuShaderBuffer;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::{FallbackImage, GpuImage};
use crate::virtual_texture::stream::{FIRST_MATERIAL_BINDING, NoVirtualTextures, VirtualTextureBindings, VirtualTextures};
use oxide_platform::time::Instant;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The complete material: `StandardMaterial` plus the graph's shader.
pub type GraphMaterialAsset = ExtendedMaterial<StandardMaterial, GraphShader>;

/// A Content graph: a material (`.oxmat`) or a function (`.oxmatfn`).
#[derive(Asset, TypePath, Debug, Clone)]
pub struct MaterialGraphAsset(pub MaterialGraph);

/// A Content material instance (`.oxmatinst`).
#[derive(Asset, TypePath, Debug, Clone)]
pub struct MaterialInstanceAsset(pub MaterialInstance);

#[derive(Default, TypePath)]
pub struct MaterialGraphLoader;

impl AssetLoader for MaterialGraphLoader {
    type Asset = MaterialGraphAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        MaterialGraph::from_ron(&text).map(MaterialGraphAsset).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &["oxmat", "oxmatfn"]
    }
}

#[derive(Default, TypePath)]
pub struct MaterialInstanceLoader;

impl AssetLoader for MaterialInstanceLoader {
    type Asset = MaterialInstanceAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        MaterialInstance::from_ron(&text).map(MaterialInstanceAsset).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &["oxmatinst"]
    }
}

/// A numeric parameter changed for a single entity.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct MaterialParameter {
    pub name: String,
    /// The components the parameter uses (a scalar reads `x`).
    pub value: Vec4,
}

/// A texture changed for a single entity.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct MaterialTexture {
    pub name: String,
    /// Path of the texture in the Content.
    pub texture: String,
}

/// A graph material on a mesh.
#[derive(Component, Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct GraphMaterial {
    /// Content material (`.oxmat`) or instance (`.oxmatinst`).
    pub material: String,
    /// Parameters changed only for this entity (on top of the instance's).
    pub parameters: Vec<MaterialParameter>,
    /// Textures changed only for this entity.
    pub textures: Vec<MaterialTexture>,
}

impl GraphMaterial {
    pub fn new(material: impl Into<String>) -> Self {
        Self { material: material.into(), parameters: Vec::new(), textures: Vec::new() }
    }

    /// Sets a numeric parameter for this entity.
    pub fn set(&mut self, name: &str, value: Vec4) {
        match self.parameters.iter_mut().find(|p| p.name == name) {
            Some(parameter) => parameter.value = value,
            None => self.parameters.push(MaterialParameter { name: name.to_owned(), value }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, ShaderType, Reflect)]
pub struct GraphParams {
    pub v: [Vec4; MAX_PARAMS],
}

impl Default for GraphParams {
    fn default() -> Self {
        Self { v: [Vec4::ZERO; MAX_PARAMS] }
    }
}

/// The extension of `StandardMaterial` with the graph's shader and data. The
/// bindings are those declared by `core::codegen` (110–122) and, for the Weather
/// nodes, the weather of the view (123–125), which is the renderer's own: its buffers
/// change every frame without touching the materials. The nodes that read the ground have
/// the bindings of `ground_pages.wesl` (145–151), the same as the terrain.
#[derive(Asset, Reflect, Debug, Clone, Default)]
pub struct GraphShader {
    #[reflect(ignore)]
    pub params: GraphParams,
    /// Bindings 111–118.
    pub textures: [Option<Handle<Image>>; MAX_TEXTURES],
    /// The numbers of the textures that are virtual (`crate::virtual_texture::stream`), 0
    /// for the others: `textures` has only their small levels. Binding 119, and with one of
    /// them the bindings of `virtual_texture.wesl` (152–157).
    pub virtual_textures: [u32; MAX_TEXTURES],
    /// 1×1 images that carry the two shared samplers (repeat, clamped to the edge).
    pub sampler_repeat: Option<Handle<Image>>,
    pub sampler_clamp: Option<Handle<Image>>,
    #[reflect(ignore)]
    pub shader: Option<Handle<Shader>>,
    /// The shader of Facet's material pass, if Facet can draw
    /// the graph (opaque or Masked, also with World Position Offset).
    #[reflect(ignore)]
    pub facet_shader: Option<Handle<Shader>>,
    /// The estimated cost of the pixel shader (`crate::shader_cost`), for the
    /// Shader Complexity view; `None` if naga could not read it.
    #[reflect(ignore)]
    pub cost: Option<crate::shader_cost::ShaderCost>,
    /// The graph moves the vertices (World Position Offset or Displacement):
    /// the vertex is also the generated one.
    pub uses_wpo: bool,
    /// The graph has Displacement: the vertex reads the normal in every pass
    /// (shadows too), and meshes are subdivided to `tessellation_edge`.
    pub uses_displacement: bool,
    /// With Displacement, the longest edge (metres of the mesh) that meshes
    /// drawn without Facet are subdivided to; 0 = as they are.
    pub tessellation_edge: f32,
    /// With Displacement, how far from the camera it goes (metres); 0 = as the quality level.
    pub displacement_distance: f32,
    /// By how much Facet widens the cluster bounds for the moved vertices
    /// (Max WPO Displacement plus the reach of Displacement), in metres.
    pub facet_wpo_margin: f32,
    /// The outline of what it covers changes by itself (vertices moved or holes cut with
    /// the time or the weather): its shadow too.
    pub moving_outline: bool,
    /// Two-sided foliage light transmission is active (`Subsurface` pin connected or > 0).
    pub uses_subsurface: bool,
    /// The ground, for a graph with nodes that read its virtual texture ([`follow_ground`]).
    #[reflect(ignore)]
    pub ground: Option<GroundTexture>,
    #[reflect(ignore)]
    pub uses_ground: bool,
}

/// The pipeline key: the shader (index in the registry of
/// `crate::materials`, 0 = none) and whether it also replaces the vertex.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphShaderKey {
    shader: u32,
    uses_wpo: bool,
    uses_displacement: bool,
}

impl From<&GraphShader> for GraphShaderKey {
    fn from(material: &GraphShader) -> Self {
        Self { shader: material.shader.as_ref().map_or(0, shader_index), uses_wpo: material.uses_wpo, uses_displacement: material.uses_displacement }
    }
}

impl AsBindGroup for GraphShader {
    type Data = GraphShaderKey;
    type Param = (
        SRes<RenderAssets<GpuImage>>,
        SRes<FallbackImage>,
        Option<SRes<crate::weather::gpu::WeatherDataGpu>>,
        Option<SRes<crate::weather::depth_map::PrecipitationMapGpu>>,
        SRes<RenderAssets<GpuShaderBuffer>>,
        Option<SRes<NoGround>>,
        (Option<SRes<VirtualTextureBindings>>, Option<SRes<NoVirtualTextures>>),
        Option<SRes<super::relief::ReliefEyes>>,
    );

    fn label() -> &'static str {
        "graph_shader"
    }

    fn bind_group_data(&self) -> Self::Data {
        self.into()
    }

    fn build_bind_group(
        &self,
        _layout: &BindGroupLayout,
        device: &RenderDevice,
        (images, fallback, weather, map, buffers, no_ground, (tiles, no_tiles), eyes): &mut SystemParamItem<'_, '_, Self::Param>,
        _force_no_bindless: bool,
        output: &mut BindGroupBuilder,
    ) -> Result<(), AsBindGroupError> {
        let (Some(weather), Some(map), Some(no_ground), Some(tiles), Some(no_tiles), Some(eyes)) = (weather, map, no_ground, tiles, no_tiles, eyes) else {
            return Err(AsBindGroupError::RetryNextUpdate);
        };
        let image = |handle: &Option<Handle<Image>>| match handle {
            Some(handle) => images.get(handle).ok_or(AsBindGroupError::RetryNextUpdate),
            None => Ok(&fallback.d2),
        };
        let texture = |view: &TextureView| UnpreparedBindingResource::TextureView(TextureViewDimension::D2, view.clone());
        let params = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("graph_shader_params"),
            contents: bytemuck::cast_slice(&self.params.v),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        output.push((110, UnpreparedBindingResource::Buffer(params)));
        for (binding, handle) in (111..).zip(&self.textures) {
            output.push((binding, texture(&image(handle)?.texture_view)));
        }
        output.push((
            119,
            UnpreparedBindingResource::Buffer(device.create_buffer_with_data(&BufferInitDescriptor {
                label: Some("graph_shader_virtual_textures"),
                contents: bytemuck::cast_slice(&self.virtual_textures),
                usage: BufferUsages::UNIFORM,
            })),
        ));
        let tiles = if self.virtual_textures == [0; MAX_TEXTURES] { &no_tiles.0 } else { &**tiles };
        output.extend(tiles.unprepared());
        for (binding, handle) in [(120, &self.sampler_repeat), (122, &self.sampler_clamp)] {
            output.push((binding, UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, image(handle)?.sampler.clone())));
        }
        output.push((123, UnpreparedBindingResource::Buffer(weather.buffer.clone())));
        output.push((124, texture(&map.view)));
        output.push((125, UnpreparedBindingResource::Buffer(map.uniform.clone())));
        output.push((126, UnpreparedBindingResource::Buffer(eyes.0.clone())));
        let layers = |view: &TextureView| UnpreparedBindingResource::TextureView(TextureViewDimension::D2Array, view.clone());
        match &self.ground {
            Some(ground) => {
                let image = |handle| images.get(handle).ok_or(AsBindGroupError::RetryNextUpdate);
                let params = buffers.get(&ground.params).ok_or(AsBindGroupError::RetryNextUpdate)?;
                let color = image(&ground.color)?;
                output.push((145, UnpreparedBindingResource::Buffer(params.buffer.clone())));
                output.push((147, layers(&color.texture_view)));
                output.push((148, UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, color.sampler.clone())));
                output.push((149, layers(&image(&ground.normal)?.texture_view)));
                output.push((150, layers(&image(&ground.surface)?.texture_view)));
                output.push((151, layers(&image(&ground.height)?.texture_view)));
            }
            None => {
                let nothing = &fallback.d2_array;
                output.push((145, UnpreparedBindingResource::Buffer(no_ground.0.clone())));
                output.push((148, UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, nothing.sampler.clone())));
                output.extend([147, 149, 150, 151].map(|binding| (binding, layers(&nothing.texture_view))));
            }
        }
        Ok(())
    }

    fn bind_group_layout_entries(_device: &RenderDevice, _force_no_bindless: bool) -> Vec<BindGroupLayoutEntry> {
        let layers = |filterable| texture_2d_array(TextureSampleType::Float { filterable });
        let ground = BindGroupLayoutEntries::with_indices(
            ShaderStages::FRAGMENT,
            (
                (145, storage_buffer_read_only_sized(false, None)),
                (147, layers(true)),
                (148, sampler(SamplerBindingType::Filtering)),
                (149, layers(true)),
                (150, layers(true)),
                (151, layers(false)),
            ),
        );
        let eyes = BindGroupLayoutEntries::with_indices(ShaderStages::VERTEX_FRAGMENT, ((126, storage_buffer_read_only_sized(false, None)),));
        let mut entries = crate::facet::graph_layout_entries();
        entries.extend_from_slice(&eyes);
        entries.extend_from_slice(&ground);
        entries.extend(VirtualTextureBindings::layout(FIRST_MATERIAL_BINDING, ShaderStages::FRAGMENT));
        entries
    }
}

/// What the graphs that do not read the ground bind in its place.
#[derive(Resource)]
pub struct NoGround(Buffer);

impl FromWorld for NoGround {
    fn from_world(world: &mut World) -> Self {
        let mut bytes = bytemuck::bytes_of(&crate::ground::GpuGround::NONE).to_vec();
        bytes.extend([0; 16]);
        Self(world.resource::<RenderDevice>().create_buffer_with_data(&BufferInitDescriptor {
            label: Some("no_ground"),
            contents: &bytes,
            usage: BufferUsages::STORAGE,
        }))
    }
}

/// The textures of the ground are others when its size or its memory change.
fn follow_ground(
    ground: Option<Res<GroundTexture>>,
    readers: Option<ResMut<GroundReaders>>,
    mut materials: ResMut<Assets<GraphMaterialAsset>>,
) {
    let (Some(ground), Some(mut readers)) = (ground, readers) else { return };
    let any = materials.iter().any(|(_, material)| material.extension.uses_ground);
    readers.set_if_neq(GroundReaders(any));
    let same = |material: &GraphMaterialAsset| {
        !material.extension.uses_ground || material.extension.ground.as_ref().is_some_and(|had| had.color == ground.color && had.height == ground.height)
    };
    let others: Vec<_> = materials.iter().filter(|(_, material)| !same(material)).map(|(id, _)| id).collect();
    for id in others {
        if let Some(mut material) = materials.get_mut(id) {
            material.extension.ground = Some(ground.clone());
        }
    }
}

/// The atlases of the virtual textures are others when their memory changes.
fn follow_virtual_textures(textures: Option<Res<VirtualTextures>>, mut materials: ResMut<Assets<GraphMaterialAsset>>, mut generation: Local<u32>) {
    let Some(now) = textures.map(|textures| textures.generation()) else { return };
    if std::mem::replace(&mut *generation, now) == now {
        return;
    }
    let users: Vec<_> = materials.iter().filter(|(_, material)| material.extension.virtual_textures != [0; MAX_TEXTURES]).map(|(id, _)| id).collect();
    for id in users {
        // Writing is what marks an asset as changed.
        materials.get_mut(id).map(AssetMut::into_inner);
    }
}

/// `true` if the pipeline's shader has the boolean def `name`.
fn has_def(defs: &[ShaderDefVal], name: &str) -> bool {
    defs.iter().any(|def| matches!(def, ShaderDefVal::Bool(def, true) if def == name))
}

/// Displacement moves the vertices along the normal in every pass, but Bevy's
/// depth-only prepass (shadows, depth prepass) does not read the normal: it is
/// added there, at location 3 with the defs of the normal prepass, which
/// `prepass::io` and the generated vertex follow.
fn add_prepass_normals(descriptor: &mut RenderPipelineDescriptor, layout: &MeshVertexBufferLayoutRef) -> Result<(), SpecializedMeshPipelineError> {
    let defs = &descriptor.vertex.shader_defs;
    if !has_def(defs, "PREPASS_PIPELINE") || has_def(defs, "NORMAL_PREPASS_OR_DEFERRED_PREPASS") || !layout.0.contains(Mesh::ATTRIBUTE_NORMAL) {
        return Ok(());
    }
    let mut added: Vec<ShaderDefVal> = vec!["NORMAL_PREPASS_OR_DEFERRED_PREPASS".into(), "VERTEX_NORMALS".into()];
    if layout.0.get_attribute_compression().contains(MeshAttributeCompressionFlags::COMPRESS_NORMAL) {
        added.push("VERTEX_NORMALS_COMPRESSED".into());
    }
    let normal = layout.0.get_layout(&[Mesh::ATTRIBUTE_NORMAL.at_shader_location(3)])?;
    let Some(buffer) = descriptor.vertex.buffers.first_mut() else { return Ok(()) };
    buffer.attributes.extend(normal.attributes);
    descriptor.vertex.shader_defs.extend(added.iter().cloned());
    if let Some(fragment) = descriptor.fragment.as_mut() {
        fragment.shader_defs.extend(added);
    }
    Ok(())
}

impl MaterialExtension for GraphShader {
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(shader) = shader_by_index(key.bind_group_data.shader) else { return Ok(()) };
        // The generated module has a fragment for each pass that has one:
        // forward, G-buffer, normal and motion vector prepass, and the
        // depth-only one (shadows too) when the mask discards pixels.
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = shader.clone();
            // Where `ground_pages.wesl` and `virtual_texture.wesl` find their bindings.
            fragment.shader_defs.extend(["GROUND_IN_MATERIAL".into(), "VIRTUAL_TEXTURE_IN_MATERIAL".into()]);
        }
        if key.bind_group_data.uses_wpo {
            descriptor.vertex.shader = shader;
            descriptor.vertex.shader_defs.extend(["GROUND_IN_MATERIAL".into(), "VIRTUAL_TEXTURE_IN_MATERIAL".into()]);
        }
        if key.bind_group_data.uses_displacement {
            add_prepass_normals(descriptor, layout)?;
        }
        Ok(())
    }
}

/// The state of a material, for the editor.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum MaterialState {
    /// The files are loading.
    #[default]
    Pending,
    Ready,
    /// Cannot be used: the mesh has the error material.
    Failed,
}

#[derive(Clone, Debug, Default)]
pub struct MaterialStatus {
    pub state: MaterialState,
    /// What is wrong (missing file, shader error).
    pub error: Option<String>,
    /// Errors and warnings of the graph, with the node.
    pub diagnostics: Vec<Diagnostic>,
    /// The shader in use (WESL hash), if compiled.
    pub shader_hash: Option<u64>,
    pub parameters: usize,
    pub textures: usize,
    pub uses_wpo: bool,
    /// Changes by itself over time.
    pub animated: bool,
    /// The estimated cost of the pixel shader (Shader Complexity).
    pub cost: Option<crate::shader_cost::ShaderCost>,
}

/// A graph being edited in the editor, not (yet) saved: it wins over the file.
#[derive(Clone, Debug)]
pub struct LiveGraph {
    pub graph: MaterialGraph,
    /// Thumbnails: the node outputs to show as unlit color.
    pub previews: Vec<PinRef>,
}

enum Variant {
    Ready(Arc<Compiled>, Handle<Shader>),
    Failed(Vec<Diagnostic>),
}

/// Everything the game knows about the graph materials: loaded files, compiled
/// shaders, shared materials.
#[derive(Resource, Default)]
pub struct GraphMaterials {
    graphs: HashMap<String, Handle<MaterialGraphAsset>>,
    instances: HashMap<String, Handle<MaterialInstanceAsset>>,
    live: HashMap<String, LiveGraph>,
    /// Instances being edited in the editor: like `live`, for the `.oxmatinst`.
    live_instances: HashMap<String, MaterialInstance>,
    /// Compiled shaders, per graph and values of the static switches.
    variants: HashMap<(String, Vec<(String, bool)>), Variant>,
    /// Shaders by WESL hash: the same code is the same pipeline.
    shaders: HashMap<u64, Handle<Shader>>,
    /// The ones for the materials with virtual textures.
    tiled_shaders: HashMap<u64, Handle<Shader>>,
    /// The shaders for Facet, by the graph's WESL hash, by the threshold of its mask and by
    /// whether some of the textures are virtual.
    facet_shaders: HashMap<(u64, u32, bool), Handle<Shader>>,
    /// Bevy materials shared among the entities with the same result.
    /// The generation is the last one in which someone used it.
    materials: HashMap<String, (Handle<GraphMaterialAsset>, u64)>,
    /// The game runs inside the editor: the graph values go into the uniform, and
    /// changing them does not recompile the shader.
    pub live_values: bool,
    /// The previews show the materials unlit.
    preview_unlit: bool,
    status: BTreeMap<String, MaterialStatus>,
    /// The files of graphs and instances that were asked for and were not there: the
    /// import may not have made them yet.
    absent: HashSet<String>,
    failed_textures: HashSet<String>,
    /// The handles of the failed textures, kept alive: when the import
    /// produces the file and the editor reloads it, the texture comes back.
    failed_handles: Vec<(String, Handle<Image>)>,
    samplers: Option<(Handle<Image>, Handle<Image>)>,
    /// The estimated cost of each compiled shader, by hash of the WESL.
    costs: HashMap<u64, Option<crate::shader_cost::ShaderCost>>,
    /// Grows with every change that forces rebuilding the materials.
    generation: u64,
}

impl GraphMaterials {
    /// Uses `graph` instead of the file `path` (live editor changes);
    /// `None` goes back to the file. The path may also not exist in the Content
    /// (previews).
    pub fn set_live(&mut self, path: &str, live: Option<LiveGraph>) {
        let path = normalize(path);
        // A function can be inside any material; a material cannot.
        let function = path.ends_with(".oxmatfn");
        match live {
            Some(live) => {
                self.live.insert(path.clone(), live);
            }
            None if self.live.remove(&path).is_none() => return,
            None => {}
        }
        // Only what has changed is redone: Bevy's materials stay and
        // receive the new values in place.
        self.variants.retain(|key, _| !function && key.0 != path);
        self.generation += 1;
    }

    /// Uses `instance` instead of the file `path` (an `.oxmatinst`); `None` goes back to the file.
    pub fn set_live_instance(&mut self, path: &str, instance: Option<MaterialInstance>) {
        let path = normalize(path);
        let changed = match instance {
            Some(instance) => self.live_instances.insert(path, instance.clone()) != Some(instance),
            None => self.live_instances.remove(&path).is_some(),
        };
        if changed {
            self.generation += 1;
        }
    }

    /// Unlit previews: it applies only to them, not to the scene.
    pub fn set_preview_unlit(&mut self, unlit: bool) {
        if self.preview_unlit != unlit {
            self.preview_unlit = unlit;
            self.generation += 1;
        }
    }

    /// Removes the preview graphs (the editor stopped asking for them). The
    /// scene materials are not touched.
    pub fn clear_previews(&mut self) {
        let scene = |path: &str| !path.starts_with(super::preview::PREVIEW_PREFIX);
        self.live.retain(|path, _| scene(path));
        self.status.retain(|path, _| scene(path));
        self.live_instances.retain(|path, _| scene(path));
        self.variants.retain(|key, _| scene(&key.0));
    }

    pub fn is_live(&self, path: &str) -> bool {
        let path = normalize(path);
        self.live.contains_key(&path) || self.live_instances.contains_key(&path)
    }

    /// The state of the material at the path `path` (as written in the component).
    pub fn status(&self, path: &str) -> Option<&MaterialStatus> {
        self.status.get(&normalize(path))
    }

    /// Whether the graphics card has all it needs to draw the material: its shader is not
    /// only written ([`MaterialState::Ready`]) but compiled, for a mesh in view.
    pub fn is_drawn(&self, path: &str) -> bool {
        let path = normalize(path);
        self.variants.iter().any(|(key, variant)| matches!(variant, Variant::Ready(_, shader) if key.0 == path && pipelines_ready(shader) == Some(true)))
    }

    /// Throws away compiled shaders and materials: the files have changed.
    pub fn invalidate(&mut self) {
        self.variants.clear();
        self.materials.clear();
        self.failed_textures.clear();
        self.failed_handles.clear();
        self.generation += 1;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The textures of the project are others (an ordinary one became virtual, or the
    /// opposite): the materials look for theirs again.
    pub fn textures_changed(&mut self) {
        self.generation += 1;
    }

    /// A file that was not there has come: what failed is tried again.
    fn try_again(&mut self) {
        self.absent.clear();
        self.variants.retain(|_, variant| !matches!(variant, Variant::Failed(_)));
        self.generation += 1;
    }
}

fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_owned()
}

/// The system that builds Bevy's materials from the [`GraphMaterial`]s.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct MaterialGraphSystems;

pub struct MaterialGraphPlugin;

impl Plugin for MaterialGraphPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<MaterialGraphAsset>()
            .init_asset::<MaterialInstanceAsset>()
            .init_asset_loader::<MaterialGraphLoader>()
            .init_asset_loader::<MaterialInstanceLoader>()
            .init_resource::<GraphMaterials>()
            .add_plugins(MaterialPlugin::<GraphMaterialAsset>::default())
            .register_type::<GraphMaterial>()
            .register_type::<MaterialParameter>()
            .register_type::<MaterialTexture>()
            .add_systems(
                PostUpdate,
                (
                    enable_camera_transmission,
                    (watch_files, build_graph_materials, follow_ground, follow_virtual_textures, measure_glass).chain().in_set(MaterialGraphSystems),
                ),
            );
        super::preview::build(app);
        super::clock::build(app);
        super::tessellation::build(app);
    }

    fn finish(&self, app: &mut App) {
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.init_resource::<NoGround>();
            super::relief::build(render_app);
            super::tessellation::give_memory_back(render_app);
        }
    }
}

/// How much material the light crosses in a mesh: its smallest side, in metres
/// of the world. For a ball it is the diameter, for a pane its thickness.
fn glass_thickness(bounds: &Aabb, transform: &GlobalTransform) -> f32 {
    let size = Vec3::from(bounds.half_extents) * 2.0 * transform.scale().abs();
    size.min_element()
}

/// Writes the thickness of the transparent meshes where their shader reads it
/// when the Thickness pin leaves it to the mesh: in the [`MeshTag`], which
/// nothing else uses on a mesh with a graph material.
#[allow(clippy::type_complexity)]
fn measure_glass(
    mut commands: Commands,
    materials: Res<Assets<GraphMaterialAsset>>,
    meshes: Query<
        (Entity, &MeshMaterial3d<GraphMaterialAsset>, &Aabb, &GlobalTransform, Option<&MeshTag>),
        Or<(Changed<MeshMaterial3d<GraphMaterialAsset>>, Changed<Aabb>, Changed<GlobalTransform>)>,
    >,
) {
    for (entity, material, bounds, transform, tag) in &meshes {
        if !materials.get(&material.0).is_some_and(|material| material.base.specular_transmission > 0.0) {
            continue;
        }
        let thickness = MeshTag::new(glass_thickness(bounds, transform).to_bits());
        if tag != Some(&thickness) {
            commands.entity(entity).insert(thickness);
        }
    }
}

/// Enables screen-space specular transmission on scene cameras so transmissive
/// materials (glass, lenses) render in Bevy's `Transmissive3d` pass instead of
/// being skipped when deferred rendering is active. Costs nothing when no
/// transmissive meshes are visible in the view.
fn enable_camera_transmission(
    mut commands: Commands,
    cameras: Query<
        Entity,
        (
            With<Camera3d>,
            Without<ScreenSpaceTransmission>,
            Without<crate::settings::RenderInternal>,
            Without<crate::patina::surface_cache::PatinaInternal>,
        ),
    >,
) {
    for camera in &cameras {
        commands
            .entity(camera)
            .insert(ScreenSpaceTransmission { steps: 2, quality: ScreenSpaceTransmissionQuality::Medium });
    }
}

/// A materials file changed (hot reload): everything is recompiled. One that was not
/// there when the level asked for it has been imported: the materials without it are
/// tried again.
fn watch_files(
    mut state: ResMut<GraphMaterials>,
    mut graph_events: MessageReader<AssetEvent<MaterialGraphAsset>>,
    mut instance_events: MessageReader<AssetEvent<MaterialInstanceAsset>>,
) {
    let (mut modified, mut arrived) = (false, false);
    for event in graph_events.read() {
        match event {
            AssetEvent::Modified { .. } => modified = true,
            AssetEvent::Added { id } => arrived |= state.absent.iter().any(|path| state.graphs.get(path).is_some_and(|handle| handle.id() == *id)),
            _ => {}
        }
    }
    for event in instance_events.read() {
        match event {
            AssetEvent::Modified { .. } => modified = true,
            AssetEvent::Added { id } => arrived |= state.absent.iter().any(|path| state.instances.get(path).is_some_and(|handle| handle.id() == *id)),
            _ => {}
        }
    }
    if modified {
        state.absent.clear();
        state.invalidate();
    } else if arrived {
        state.try_again();
    }
}

/// The outcome of resolving a material.
enum Resolved {
    Pending,
    Ready(Handle<GraphMaterialAsset>),
    Failed,
    /// A file of it is not there: not imported yet, or gone.
    Absent,
}

/// The material a mesh had before its graph material (the one of its glTF):
/// it comes back when the graph material is removed.
#[derive(Component, Clone)]
pub struct OriginalMaterial(pub Handle<StandardMaterial>);

struct Built {
    source: GraphMaterial,
    generation: u64,
    /// `false` while the files load: it is retried on every frame.
    settled: bool,
    /// The material's textures, to notice those that do not load.
    textures: Vec<(String, Handle<Image>)>,
    failed: bool,
    /// A new shader whose pipelines are compiling: the mesh keeps the old
    /// one in the meantime, and a twin of it with the new one makes Bevy
    /// compile them.
    warm: Option<Warm>,
}

/// A material waiting for its pipelines, on a hidden twin of the mesh.
#[derive(Clone)]
struct Warm {
    twin: Entity,
    material: Handle<GraphMaterialAsset>,
    since: Instant,
}

/// How long a mesh in view keeps the old shader at most, waiting for the
/// new one's pipelines.
const WARM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// How long to wait for the pipelines to show up at all: a mesh out of view
/// queues none, and nobody sees the change anyway.
const WARM_UNSEEN: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether a mesh that has `current` keeps it while `next` compiles: the
/// current shader is drawn and the new one has pipelines still compiling.
fn keep_while_compiling(current: Option<&Handle<Shader>>, next: Option<&Handle<Shader>>, waited: std::time::Duration) -> bool {
    let (Some(current), Some(next)) = (current, next) else { return false };
    if current == next || pipelines_ready(current) != Some(true) {
        return false;
    }
    match pipelines_ready(next) {
        Some(true) => false,
        Some(false) => waited < WARM_TIMEOUT,
        None => waited < WARM_UNSEEN,
    }
}

/// What tells [`build_graph_materials`] that it has something to do.
#[derive(SystemParam)]
struct MaterialNews<'w, 's> {
    /// The textures that are virtual.
    tiles: Option<Res<'w, VirtualTextures>>,
    changed: Query<'w, 's, (), Changed<GraphMaterial>>,
    removed: RemovedComponents<'w, 's, GraphMaterial>,
    failed_textures: MessageReader<'w, 's, AssetLoadFailedEvent<Image>>,
    /// The generation at which every mesh had its material.
    settled_at: Local<'s, Option<u64>>,
    /// The textures of some material were not looked at yet.
    built_some: Local<'s, bool>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn build_graph_materials(
    mut commands: Commands,
    entities: Query<(
        Entity,
        &GraphMaterial,
        Option<&crate::facet::FacetMesh3d>,
        Option<&MeshMaterial3d<StandardMaterial>>,
        Has<OriginalMaterial>,
        Option<&Mesh3d>,
        Option<&MeshMaterial3d<GraphMaterialAsset>>,
    )>,
    originals: Query<&OriginalMaterial>,
    facet_assets: Res<Assets<crate::facet::FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    assets: Res<AssetServer>,
    graphs: Res<Assets<MaterialGraphAsset>>,
    instances: Res<Assets<MaterialInstanceAsset>>,
    mut shaders: ResMut<Assets<Shader>>,
    mut materials: ResMut<Assets<GraphMaterialAsset>>,
    mut standard: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut state: ResMut<GraphMaterials>,
    mut built: Local<HashMap<Entity, Built>>,
    mut news: MaterialNews,
) {
    if state.samplers.is_none() {
        state.samplers = Some((images.add(sampler_image(ImageAddressMode::Repeat)), images.add(sampler_image(ImageAddressMode::ClampToEdge))));
    }
    // A texture that does not load would leave the material without a bind group
    // (invisible mesh): it is replaced with the white one and rebuilt.
    let mut newly_failed = Vec::new();
    let failed = news.failed_textures.read().count() > 0;
    // Those of the materials built in the last frame may have failed for another one before.
    if failed || std::mem::take(&mut *news.built_some) {
        for (path, handle) in built.values().flat_map(|entry| &entry.textures) {
            if !state.failed_textures.contains(path) && matches!(assets.get_load_state(handle.id()), Some(LoadState::Failed(_))) {
                newly_failed.push(path.clone());
            }
        }
    }
    if !newly_failed.is_empty() {
        for path in newly_failed {
            error!("Material graph: texture '{path}' not found or not imported, using white");
            let handle = built.values().flat_map(|entry| &entry.textures).find(|(texture, _)| *texture == path).map(|(_, handle)| handle.clone());
            state.failed_handles.extend(handle.map(|handle| (path.clone(), handle)));
            state.failed_textures.insert(path);
        }
        state.materials.clear();
        state.generation += 1;
    }
    // A texture that failed and has loaded since (imported later, reloaded).
    let back: Vec<String> = state
        .failed_handles
        .iter()
        .filter(|(_, handle)| matches!(assets.get_load_state(handle.id()), Some(LoadState::Loaded)))
        .map(|(path, _)| path.clone())
        .collect();
    if !back.is_empty() {
        for path in &back {
            info!("Material graph: texture '{path}' is there now");
            state.failed_textures.remove(path);
        }
        state.failed_handles.retain(|(path, _)| !back.contains(path));
        state.materials.clear();
        state.generation += 1;
    }

    // Nothing to do for the meshes that have their material, as long as nobody touches it: a
    // level has thousands.
    let removed = news.removed.read().count() > 0;
    let all_settled = *news.settled_at == Some(state.generation) && !removed && news.changed.is_empty();
    let mut unsettled = false;
    for (entity, source, facet, standard_material, has_original, mesh, current) in entities.iter().filter(|_| !all_settled) {
        // Only the first time: later the mesh may carry the error material.
        if !has_original && !built.contains_key(&entity) && let Some(original) = standard_material {
            commands.entity(entity).insert(OriginalMaterial(original.0.clone()));
        }
        if built.get(&entity).is_some_and(|b| b.settled && b.generation == state.generation && &b.source == source) {
            continue;
        }
        *news.built_some = true;
        let mut ctx = Resolver { state: &mut state, assets: &assets, graphs: &graphs, instances: &instances, shaders: &mut shaders, materials: &mut materials, tiles: news.tiles.as_deref() };
        let (resolved, textures) = ctx.resolve(entity, source);
        let was_failed = built.get(&entity).is_some_and(|b| b.failed);
        let warm = built.get_mut(&entity).and_then(|b| b.warm.take());
        match resolved {
            Resolved::Pending => {
                unsettled = true;
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: false, textures, failed: was_failed, warm });
            }
            Resolved::Ready(material) => {
                // A new shader takes seconds to compile, and Bevy does not draw
                // a mesh until it is: meanwhile the mesh keeps the old one
                // (edits in the Materia Editor stay visible) and a hidden
                // twin with the new material makes Bevy compile it.
                let since = warm.as_ref().filter(|w| w.material == material).map_or_else(Instant::now, |w| w.since);
                let shader_of = |handle: &Handle<GraphMaterialAsset>| materials.get(handle).and_then(|m| m.extension.shader.clone());
                let keep = facet.is_none()
                    && current.is_some_and(|current| current.0 != material)
                    && keep_while_compiling(current.and_then(|c| shader_of(&c.0)).as_ref(), shader_of(&material).as_ref(), since.elapsed());
                if keep && let Some(mesh) = mesh {
                    let twin = match warm.as_ref().filter(|w| commands.get_entity(w.twin).is_ok()) {
                        Some(w) => {
                            if w.material != material {
                                commands.entity(w.twin).insert(MeshMaterial3d(material.clone()));
                            }
                            w.twin
                        }
                        None => commands
                            .spawn((
                                Name::new("Material warm-up"),
                                Mesh3d(mesh.0.clone()),
                                MeshMaterial3d(material.clone()),
                                Transform::default(),
                                ChildOf(entity),
                                crate::settings::RenderInternal,
                            ))
                            .id(),
                    };
                    let warm = Some(Warm { twin, material, since });
                    unsettled = true;
                    built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: false, textures, failed: false, warm });
                    continue;
                }
                if let Some(w) = warm
                    && let Ok(mut twin) = commands.get_entity(w.twin)
                {
                    twin.despawn();
                }
                // A graph that Facet does not draw (translucent or with World
                // Position Offset): the primitive goes back to a normal mesh.
                // The original is gone (Facet removed it from memory): the
                // fallback mesh is used, less detailed, until the scene
                // reloads.
                if let Some(facet) = facet
                    && !materials.get(&material).is_some_and(|m| m.extension.facet_shader.is_some())
                    && let Some(asset) = facet_assets.get(&facet.asset)
                {
                    warn!(
                        "GraphMaterial '{}' on a Facet mesh: Facet draws opaque and masked graph materials without World Position Offset only, \
                         so this mesh is now drawn as a regular mesh (the low-detail fallback until the scene is reloaded; \
                         see docs/material-graph.md)",
                        source.material
                    );
                    commands
                        .entity(entity)
                        .remove::<crate::facet::FacetMesh3d>()
                        .insert(Mesh3d(meshes.add(asset.fallback_mesh(facet.mesh))));
                }
                commands.entity(entity).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(material));
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: true, textures, failed: false, warm: None });
            }
            Resolved::Failed | Resolved::Absent => {
                if let Some(w) = warm
                    && let Ok(mut twin) = commands.get_entity(w.twin)
                {
                    twin.despawn();
                }
                commands
                    .entity(entity)
                    .remove::<MeshMaterial3d<GraphMaterialAsset>>()
                    .insert(MeshMaterial3d(standard.add(if matches!(resolved, Resolved::Absent) { absent_material() } else { error_material() })));
                built.insert(entity, Built { source: source.clone(), generation: state.generation, settled: true, textures, failed: true, warm: None });
            }
        }
    }
    // Materials that nobody has used for some changes are let go.
    let generation = state.generation;
    *news.settled_at = (!unsettled).then_some(generation);
    state.materials.retain(|_, (_, used)| *used + 8 >= generation);
    // A shader that Bevy cannot compile is discovered a few frames later:
    // ready materials are rechecked as long as they stay in view.
    let broken: Vec<String> = state
        .variants
        .iter()
        .filter_map(|(key, variant)| match variant {
            Variant::Ready(compiled, shader) => {
                let tiled = state.tiled_shaders.get(&compiled.hash);
                [Some(shader), tiled].into_iter().flatten().any(|shader| shader_failure(shader).is_some()).then(|| key.0.clone())
            }
            _ => None,
        })
        .collect();
    if !broken.is_empty() {
        for path in broken {
            let keys: Vec<_> = state.variants.keys().filter(|k| k.0 == path).cloned().collect();
            for key in keys {
                if let Some(Variant::Ready(compiled, shader)) = state.variants.get(&key) {
                    let tiled = state.tiled_shaders.get(&compiled.hash);
                    let message = shader_failure(shader).or_else(|| shader_failure(tiled?)).unwrap_or_default();
                    error!("Material graph '{path}': the generated shader does not compile:\n{message}");
                    let diagnostic = Diagnostic { node: None, pin: None, severity: Severity::Error, message: format!("The generated shader does not compile: {message}") };
                    state.variants.insert(key, Variant::Failed(vec![diagnostic]));
                }
            }
        }
        state.materials.clear();
        state.generation += 1;
    }
    // With the component removed, the mesh goes back to the material it had
    // (that of its glTF), or to a default `StandardMaterial`.
    let gone: Vec<Entity> = if removed { built.keys().copied().filter(|e| !entities.contains(*e)).collect() } else { Vec::new() };
    for entity in gone {
        if let Some(twin) = built.remove(&entity).and_then(|b| b.warm).map(|w| w.twin)
            && let Ok(mut twin) = commands.get_entity(twin)
        {
            twin.despawn();
        }
        let material = originals.get(entity).map(|original| original.0.clone()).unwrap_or_else(|_| standard.add(StandardMaterial::default()));
        if let Ok(mut e) = commands.get_entity(entity) {
            e.remove::<(MeshMaterial3d<GraphMaterialAsset>, OriginalMaterial)>().insert(MeshMaterial3d(material));
        }
    }
}

/// The material of a mesh whose own is not there: plain and grey, it says neither that
/// something is broken nor that this is how it will look.
fn absent_material() -> StandardMaterial {
    StandardMaterial { base_color: Color::srgb(0.5, 0.5, 0.5), perceptual_roughness: 0.9, ..default() }
}

struct Resolver<'a> {
    state: &'a mut GraphMaterials,
    assets: &'a AssetServer,
    graphs: &'a Assets<MaterialGraphAsset>,
    instances: &'a Assets<MaterialInstanceAsset>,
    shaders: &'a mut Assets<Shader>,
    materials: &'a mut Assets<GraphMaterialAsset>,
    tiles: Option<&'a VirtualTextures>,
}

struct Evaluated {
    path: String,
    compiled: Arc<Compiled>,
    shader: Handle<Shader>,
    overrides: BTreeMap<String, Value>,
    /// The static switches of the variant.
    statics: Vec<(String, bool)>,
}

/// A graph material to use as a layer of another (the terrain).
#[derive(Clone)]
pub struct LayerMaterial {
    pub compiled: Arc<Compiled>,
    pub params: GraphParams,
    /// Texture paths in the Content, per slot (empty: white).
    pub textures: Vec<String>,
}

pub enum LayerState {
    Pending,
    Ready(LayerMaterial),
    Failed,
}

/// The graph materials for whoever mixes several in the same shader.
#[derive(bevy::ecs::system::SystemParam)]
pub struct LayerMaterials<'w> {
    state: ResMut<'w, GraphMaterials>,
    assets: Res<'w, AssetServer>,
    graphs: Res<'w, Assets<MaterialGraphAsset>>,
    instances: Res<'w, Assets<MaterialInstanceAsset>>,
    pub shaders: ResMut<'w, Assets<Shader>>,
    materials: ResMut<'w, Assets<GraphMaterialAsset>>,
    tiles: Option<Res<'w, VirtualTextures>>,
}

impl LayerMaterials<'_> {
    /// Grows when a material may have changed.
    pub fn generation(&self) -> u64 {
        self.state.generation
    }

    /// The material (`.oxmat`) or instance (`.oxmatinst`) at the path `path`.
    pub fn get(&mut self, path: &str) -> LayerState {
        let mut resolver = Resolver {
            state: self.state.bypass_change_detection(),
            assets: &self.assets,
            graphs: &self.graphs,
            instances: &self.instances,
            shaders: &mut self.shaders,
            materials: &mut self.materials,
            tiles: self.tiles.as_deref(),
        };
        match resolver.evaluate(&GraphMaterial::new(path)) {
            Ok(e) => LayerState::Ready(LayerMaterial {
                params: GraphParams { v: instance::uniform_values(&e.compiled, &e.overrides).map(Vec4::from_array) },
                textures: instance::texture_paths(&e.compiled, &e.overrides).into_iter().collect(),
                compiled: e.compiled,
            }),
            Err(Resolved::Failed | Resolved::Absent) => LayerState::Failed,
            Err(_) => LayerState::Pending,
        }
    }
}

/// A file requested from the asset server: loaded, arriving or missing.
enum Loaded<T> {
    Ready(T),
    Pending,
    Missing(String),
}

impl Resolver<'_> {
    fn fail(&mut self, path: &str, error: String, diagnostics: Vec<Diagnostic>) -> Resolved {
        let previous = self.state.status.get(path);
        if previous.is_none_or(|s| s.error.as_deref() != Some(error.as_str()) || s.diagnostics != diagnostics) {
            let details: String = diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| format!("\n  {d}")).collect();
            error!("Material graph '{path}' failed, showing the error material (magenta): {error}{details}");
        }
        self.state.status.insert(
            path.to_owned(),
            MaterialStatus { state: MaterialState::Failed, error: Some(error), diagnostics, ..default() },
        );
        Resolved::Failed
    }

    /// The file `file` of the material `path` is not there.
    fn absent(&mut self, path: &str, file: &str, error: &str) -> Resolved {
        let error = format!("cannot load '{file}': {error}");
        if self.state.status.get(path).is_none_or(|s| s.error.as_deref() != Some(error.as_str())) {
            warn!("Material graph '{path}' is not there yet, showing a plain material until it is: {error}");
        }
        self.state.absent.insert(file.to_owned());
        self.state.status.insert(path.to_owned(), MaterialStatus { state: MaterialState::Failed, error: Some(error), ..default() });
        Resolved::Absent
    }

    fn pending(&mut self, path: &str) -> Resolved {
        self.state.status.entry(path.to_owned()).or_default();
        Resolved::Pending
    }

    fn graph(&mut self, path: &str) -> Loaded<MaterialGraph> {
        if let Some(live) = self.state.live.get(path) {
            return Loaded::Ready(live.graph.clone());
        }
        // The preview keys are not files: without the live graph
        // (the editor changed document) it waits, it does not look on disk.
        if path.starts_with(super::preview::PREVIEW_PREFIX) {
            return Loaded::Pending;
        }
        let handle = self.state.graphs.entry(path.to_owned()).or_insert_with(|| self.assets.load(path.to_owned())).clone();
        match self.graphs.get(&handle) {
            Some(asset) => Loaded::Ready(asset.0.clone()),
            None => match self.assets.get_load_state(handle.id()) {
                Some(LoadState::Failed(error)) => Loaded::Missing(error.to_string()),
                _ => Loaded::Pending,
            },
        }
    }

    /// The compiled graph of a material or an instance, with the values to use.
    /// As an error comes the outcome to report: arriving or failed.
    fn evaluate(&mut self, source: &GraphMaterial) -> Result<Evaluated, Resolved> {
        let path = normalize(&source.material);
        if path.is_empty() {
            return Err(self.fail(&path, "no material assigned".to_owned(), Vec::new()));
        }
        // 1. The chain of instances, down to the graph.
        let pending = Cell::new(false);
        let missing: RefCell<Option<(String, String)>> = RefCell::new(None);
        let chain = {
            let live = &self.state.live_instances;
            let handles = RefCell::new(&mut self.state.instances);
            let load = |instance_path: &str| -> Option<MaterialInstance> {
                if let Some(instance) = live.get(instance_path) {
                    return Some(instance.clone());
                }
                if instance_path.starts_with(super::preview::PREVIEW_PREFIX) {
                    pending.set(true);
                    return None;
                }
                let handle = handles.borrow_mut().entry(instance_path.to_owned()).or_insert_with(|| self.assets.load(instance_path.to_owned())).clone();
                match self.instances.get(&handle) {
                    Some(asset) => Some(asset.0.clone()),
                    None => {
                        match self.assets.get_load_state(handle.id()) {
                            Some(LoadState::Failed(error)) => *missing.borrow_mut() = Some((instance_path.to_owned(), error.to_string())),
                            _ => pending.set(true),
                        }
                        None
                    }
                }
            };
            instance::resolve(&path, &load)
        };
        let chain = match chain {
            Ok(chain) => chain,
            Err(InstanceError::MissingParent(_)) if pending.get() => return Err(self.pending(&path)),
            Err(error) => {
                return Err(match missing.into_inner() {
                    Some((file, why)) => self.absent(&path, &file, &why),
                    None => self.fail(&path, error.to_string(), Vec::new()),
                });
            }
        };
        // 2. The graph.
        let graph = match self.graph(&chain.graph) {
            Loaded::Ready(graph) => graph,
            Loaded::Pending => return Err(self.pending(&path)),
            Loaded::Missing(error) => return Err(self.absent(&path, &chain.graph, &error)),
        };
        // 3. The overrides: those of the instances, then those of the entity.
        let mut overrides = chain.overrides.clone();
        for parameter in &source.parameters {
            overrides.insert(parameter.name.clone(), Value::Vec4(parameter.value.to_array()));
        }
        for texture in &source.textures {
            overrides.insert(texture.name.clone(), Value::Texture(texture.texture.clone()));
        }
        // 4. The shader: the variant for the values of the static switches.
        let statics = instance::static_overrides(&graph, &overrides);
        let key = (chain.graph.clone(), statics.iter().map(|(name, value)| (name.clone(), *value)).collect::<Vec<_>>());
        if !self.state.variants.contains_key(&key) {
            let functions_pending = Cell::new(false);
            let functions_absent = RefCell::new(Vec::new());
            let previews = self.state.live.get(&chain.graph).map(|live| live.previews.clone()).unwrap_or_default();
            let live_values = self.state.live_values;
            let result = {
                let live = &self.state.live;
                let handles = RefCell::new(&mut self.state.graphs);
                let library = |function_path: &str| -> Option<MaterialGraph> {
                    let function_path = normalize(function_path);
                    if let Some(live) = live.get(&function_path) {
                        return Some(live.graph.clone());
                    }
                    let handle = handles.borrow_mut().entry(function_path.clone()).or_insert_with(|| self.assets.load(function_path.clone())).clone();
                    match self.graphs.get(&handle) {
                        Some(asset) => Some(asset.0.clone()),
                        None => {
                            if matches!(self.assets.get_load_state(handle.id()), Some(LoadState::Failed(_))) {
                                functions_absent.borrow_mut().push(function_path);
                            } else {
                                functions_pending.set(true);
                            }
                            None
                        }
                    }
                };
                super::core::compile(&graph, &library, &CompileOptions { static_overrides: statics.clone(), previews, live_values })
            };
            self.state.absent.extend(functions_absent.into_inner());
            if functions_pending.get() {
                // A function is still arriving: retried on the next frame.
                return Err(self.pending(&path));
            }
            let variant = match result {
                Ok(compiled) => {
                    let hash = compiled.hash;
                    let shader = match self.state.shaders.get(&hash) {
                        Some(shader) => shader.clone(),
                        None => {
                            let shader = self.shaders.add(Shader::from_wesl(compiled.wesl.clone(), format!("oxide_material_graph/m{hash:016x}.wesl")));
                            self.state.shaders.insert(hash, shader.clone());
                            shader
                        }
                    };
                    Variant::Ready(Arc::new(compiled), shader)
                }
                Err(diagnostics) => Variant::Failed(diagnostics),
            };
            self.state.variants.insert(key.clone(), variant);
        }
        let (compiled, shader) = match self.state.variants.get(&key) {
            Some(Variant::Ready(compiled, shader)) => (compiled.clone(), shader.clone()),
            Some(Variant::Failed(diagnostics)) => {
                let diagnostics = diagnostics.clone();
                let count = diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
                return Err(self.fail(&path, format!("the graph has {count} error(s)"), diagnostics));
            }
            None => return Err(Resolved::Pending),
        };
        Ok(Evaluated { path, compiled, shader, overrides, statics: key.1 })
    }

    fn resolve(&mut self, entity: Entity, source: &GraphMaterial) -> (Resolved, Vec<(String, Handle<Image>)>) {
        let Evaluated { path, compiled, shader, overrides, statics } = match self.evaluate(source) {
            Ok(evaluated) => evaluated,
            Err(resolved) => return (resolved, Vec::new()),
        };
        // 5. Bevy's material, shared by whoever has the same result.
        let texture_paths = instance::texture_paths(&compiled, &overrides);
        let mut textures: [Option<Handle<Image>>; MAX_TEXTURES] = Default::default();
        let mut virtual_textures = [0; MAX_TEXTURES];
        let tiled_slots = compiled.tiled_slots();
        let mut watched = Vec::new();
        for (slot, texture_path) in texture_paths.iter().enumerate() {
            if texture_path.trim().is_empty() || self.state.failed_textures.contains(texture_path) {
                continue;
            }
            let mut file = crate::decals::content_texture_path(texture_path);
            // Of a virtual texture only the small levels, and its number in the shader. What
            // the graph does not simply sample is loaded whole.
            if let Some(tiles) = self.tiles.filter(|tiles| tiled_slots[slot] && tiles.is_tiled(&file)) {
                let small = crate::virtual_texture::stream::small_path(&file);
                virtual_textures[slot] = tiles.reserve(&small);
                if virtual_textures[slot] != 0 {
                    file = small;
                }
            }
            let handle: Handle<Image> = self.assets.load(file);
            watched.push((texture_path.clone(), handle.clone()));
            textures[slot] = Some(handle);
        }
        let values = instance::uniform_values(&compiled, &overrides);
        // The key does not include the values: when they change the uniform of the
        // existing material is rewritten, without touching the meshes. Entities with
        // parameters of their own have a material of their own.
        let owner = (!source.parameters.is_empty() || !source.textures.is_empty()).then_some(entity);
        let unlit = compiled.settings.shading == ShadingModel::Unlit || (self.state.preview_unlit && path.starts_with(super::preview::PREVIEW_PREFIX));
        // Transmission decides the pass the mesh is drawn in, and is not in the
        // shader when it is a value changed live.
        let glass = compiled.uses_transmission;
        let material_key =
            format!("{path}|{owner:?}|{unlit}|{glass}|{:?}|{:x}|{:?}|{texture_paths:?}|{virtual_textures:?}", statics, compiled.hash, compiled.settings);
        let generation = self.state.generation;
        let cost = *self.state.costs.entry(compiled.hash).or_insert_with(|| match crate::shader_cost::graph_cost(&compiled) {
            Ok(cost) => Some(cost),
            Err(error) => {
                warn!("Material graph '{path}': the cost of its shader cannot be estimated: {error}");
                None
            }
        });
        let params = GraphParams { v: values.map(Vec4::from_array) };
        let existing = self.state.materials.get_mut(&material_key).map(|(material, used)| {
            *used = generation;
            material.clone()
        });
        let material = match existing.filter(|material| self.materials.contains(material)) {
            Some(material) => {
                if self
                    .materials
                    .get(&material)
                    .is_some_and(|current| current.extension.params != params || current.extension.uses_subsurface != compiled.uses_subsurface)
                    && let Some(mut current) = self.materials.get_mut(&material)
                {
                    current.extension.params = params;
                    current.extension.uses_subsurface = compiled.uses_subsurface;
                }
                material
            }
            None => {
                let settings = &compiled.settings;
                let (repeat, clamp) = self.state.samplers.clone().unzip();
                let tiles = virtual_textures != [0; MAX_TEXTURES];
                let shader = if tiles {
                    let hash = compiled.hash;
                    self.state
                        .tiled_shaders
                        .entry(hash)
                        .or_insert_with(|| {
                            self.shaders.add(Shader::from_wesl(compiled.wesl_with_tiles(), format!("oxide_material_graph/t{hash:016x}.wesl")))
                        })
                        .clone()
                } else {
                    shader
                };
                let facet_shader = crate::facet::graph::compatible(&compiled).then(|| {
                    let hash = compiled.hash;
                    let cutoff = crate::facet::graph::cutoff(&compiled).to_bits();
                    self.state
                        .facet_shaders
                        .entry((hash, cutoff, tiles))
                        .or_insert_with(|| {
                            self.shaders.add(Shader::from_wesl(
                                crate::facet::graph::module(&compiled, tiles),
                                format!("oxide_material_graph/f{hash:016x}_{cutoff:08x}{}.wesl", if tiles { "_t" } else { "" }),
                            ))
                        })
                        .clone()
                });
                let material = self.materials.add(ExtendedMaterial {
                    base: StandardMaterial {
                        base_color: Color::WHITE,
                        alpha_mode: match settings.blend {
                            BlendMode::Opaque => AlphaMode::Opaque,
                            BlendMode::Masked => AlphaMode::Mask(settings.opacity_mask_threshold),
                            BlendMode::Translucent => AlphaMode::Blend,
                            BlendMode::Additive => AlphaMode::Add,
                        },
                        unlit,
                        double_sided: settings.two_sided,
                        cull_mode: if settings.two_sided { None } else { Some(Face::Back) },
                        specular_transmission: if compiled.uses_transmission { 1.0 } else { 0.0 },
                        opaque_render_method: if compiled.uses_transmission {
                            OpaqueRendererMethod::Forward
                        } else {
                            OpaqueRendererMethod::Auto
                        },
                        ..default()
                    },
                    extension: GraphShader {
                        params,
                        textures,
                        virtual_textures,
                        sampler_repeat: repeat,
                        sampler_clamp: clamp,
                        shader: Some(shader),
                        facet_shader,
                        cost,
                        uses_wpo: compiled.uses_wpo,
                        uses_displacement: compiled.uses_displacement,
                        tessellation_edge: if compiled.uses_displacement { settings.tessellation_edge.max(0.0) } else { 0.0 },
                        displacement_distance: settings.displacement_distance.max(0.0),
                        facet_wpo_margin: crate::facet::graph::wpo_margin(&compiled),
                        moving_outline: (compiled.uses_wpo || settings.blend != BlendMode::Opaque)
                            && (compiled.uses_weather || compiled.body.contains("in.time")),
                        uses_subsurface: compiled.uses_subsurface,
                        ground: None,
                        uses_ground: compiled.uses_ground,
                    },
                });
                self.state.materials.insert(material_key, (material.clone(), generation));
                material
            }
        };
        let previous = self.state.status.get(&path);
        if previous.is_some_and(|s| s.state == MaterialState::Failed) {
            info!("Material graph '{path}' compiled again");
        }
        self.state.status.insert(
            path,
            MaterialStatus {
                state: MaterialState::Ready,
                error: None,
                diagnostics: compiled.warnings.clone(),
                shader_hash: Some(compiled.hash),
                parameters: compiled.params.iter().filter(|slot| !slot.name.starts_with(INTERNAL_PREFIX)).count(),
                textures: compiled.textures.len(),
                uses_wpo: compiled.uses_wpo,
                animated: compiled.body.contains("in.time"),
                cost,
            },
        );
        (Resolved::Ready(material), watched)
    }
}

/// A white 1×1 image that carries a sampler: linear with mips, anisotropic.
fn sampler_image(address_mode: ImageAddressMode) -> Image {
    let mut image = Image::new_fill(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[255; 4],
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: address_mode,
        address_mode_v: address_mode,
        address_mode_w: address_mode,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    image
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;

    /// A level opened before the import made its material: the material comes later.
    #[test]
    fn a_material_that_arrives_later_is_taken() {
        use super::{GraphMaterial, GraphMaterialAsset, GraphMaterials, build_graph_materials, watch_files};
        use bevy::asset::io::memory::{Dir, MemoryAssetReader};
        use bevy::asset::io::{AssetSourceBuilder, AssetSourceId};

        let files = Dir::default();
        let mut app = App::new();
        let root = files.clone();
        app.register_asset_source(AssetSourceId::Default, AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: root.clone() })));
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset::<StandardMaterial>()
            .init_asset::<GraphMaterialAsset>()
            .init_asset::<crate::facet::FacetAsset>()
            .init_asset::<super::MaterialGraphAsset>()
            .init_asset::<super::MaterialInstanceAsset>()
            .init_asset_loader::<super::MaterialGraphLoader>()
            .init_asset_loader::<super::MaterialInstanceLoader>()
            .init_resource::<GraphMaterials>()
            .add_systems(PostUpdate, (watch_files, build_graph_materials).chain());
        let wall = app.world_mut().spawn(GraphMaterial::new("wall.oxmat")).id();
        let shown = |app: &App| {
            let plain = app.world().get::<MeshMaterial3d<StandardMaterial>>(wall);
            let plain = plain.and_then(|m| app.world().resource::<Assets<StandardMaterial>>().get(&m.0)).map(|m| m.base_color);
            (plain, app.world().get::<MeshMaterial3d<GraphMaterialAsset>>(wall).is_some())
        };
        let until = |app: &mut App, done: &dyn Fn(&App) -> bool| {
            for _ in 0..500 {
                app.update();
                if done(app) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("it never came: {:?}", shown(app));
        };
        until(&mut app, &|app| shown(app).0.is_some());
        assert_eq!(shown(&app), (Some(super::absent_material().base_color), false), "neutral, not the magenta of an error");

        let graph = super::super::core::MaterialGraph::default();
        files.insert_asset_text(std::path::Path::new("wall.oxmat"), &graph.to_ron());
        // What the editor asks of the game when an import ends.
        app.world().resource::<AssetServer>().reload("wall.oxmat");
        until(&mut app, &|app| shown(app).1);
        assert_eq!(shown(&app), (None, true));
    }

    #[test]
    fn a_mesh_gets_its_own_material_back() {
        use super::{GraphMaterial, GraphMaterialAsset, OriginalMaterial, build_graph_materials};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset::<StandardMaterial>()
            .init_asset::<GraphMaterialAsset>()
            .init_asset::<crate::facet::FacetAsset>()
            .init_asset::<super::MaterialGraphAsset>()
            .init_asset::<super::MaterialInstanceAsset>()
            .init_asset_loader::<super::MaterialGraphLoader>()
            .init_asset_loader::<super::MaterialInstanceLoader>()
            .init_resource::<super::GraphMaterials>()
            .add_systems(PostUpdate, build_graph_materials);
        let own = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial::default());
        let mesh = app.world_mut().spawn((MeshMaterial3d(own.clone()), GraphMaterial::new("nowhere.oxmat"))).id();
        for _ in 0..500 {
            app.update();
            if app.world().get::<MeshMaterial3d<StandardMaterial>>(mesh).is_some_and(|m| m.0 != own) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.world().get::<OriginalMaterial>(mesh).is_some());
        // Some frames in which nothing happens, and one that comes meanwhile.
        (0..3).for_each(|_| app.update());
        let late = app.world_mut().spawn(GraphMaterial::new("nowhere.oxmat")).id();
        (0..3).for_each(|_| app.update());
        assert!(app.world().get::<MeshMaterial3d<StandardMaterial>>(late).is_some());
        app.world_mut().entity_mut(mesh).remove::<GraphMaterial>();
        app.update();
        assert_eq!(app.world().get::<MeshMaterial3d<StandardMaterial>>(mesh).map(|m| m.0.id()), Some(own.id()));
        assert!(app.world().get::<OriginalMaterial>(mesh).is_none());
    }

    #[test]
    fn enable_camera_transmission_initializes() {
        IntoSystem::into_system(super::enable_camera_transmission).initialize(&mut World::new());
        IntoSystem::into_system(super::measure_glass).initialize(&mut World::new());
    }

    #[test]
    fn glass_is_as_thick_as_the_smallest_side_of_the_mesh() {
        let ball = super::Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5));
        let pane = super::Aabb::from_min_max(Vec3::new(-1.0, -0.01, 0.0), Vec3::new(1.0, 0.01, 2.0));
        let at = |scale: f32| GlobalTransform::from(Transform::from_xyz(4.0, 0.0, 1.0).with_scale(Vec3::splat(scale)));
        assert!((super::glass_thickness(&ball, &at(1.0)) - 1.0).abs() < 1e-5);
        assert!((super::glass_thickness(&ball, &at(3.0)) - 3.0).abs() < 1e-5);
        assert!((super::glass_thickness(&pane, &at(1.0)) - 0.02).abs() < 1e-5);
    }
}
