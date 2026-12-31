//! Drawing the terrain: data textures, material and chunks.
//!
//! Every chunk is an entity with a shared grid (one per level of
//! detail) and a number ([`MeshTag`]) that tells the shader which piece of the
//! heightmap to draw. The entities sit outside the scene hierarchy:
//! the editor does not show them and scene files do not save them.

use crate::core::data::TerrainData;
use crate::core::lod::{self, LODS};
use crate::core::near::{self, DIVIDED};
use crate::core::{Rect, Scale};
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use crate::virtual_texture::{CurrentGround, GroundEdits, choose_ground};
use crate::writers::collect_writers;
use bevy::asset::{AssetEventSystems, LoadState, RenderAssetUsages};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{NoAutoAabb, VisibilitySystems};
use bevy::ecs::entity::EntityHashMap;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, MeshTag, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AsBindGroup, CachedPipelineState, Extent3d, Origin3d, PipelineCache, PipelineDescriptor, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TexelCopyBufferLayout,
    TexelCopyTextureInfo, TextureAspect, TextureDimension, TextureFormat, TextureUsages,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::storage::ShaderBuffer;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::tasks::ComputeTaskPool;
use half::f16;
use oxide_axes::{UP, over_ground};
use oxide_protocol::terrain::{CHUNK_QUADS, MAX_LAYERS, TerrainDef, TerrainLayer};
use oxide_remote::EditorOnly;
use oxide_render::ground::GroundTexture;
use oxide_render::material_graph::{GraphParams, LayerMaterial, LayerMaterials, LayerState};
use oxide_render::materials::{shader_by_index, shader_index};
use oxide_render::patina::surface_cache::PatinaInternal;
use oxide_render::settings::RenderInternal;
use oxide_render::virtual_shadows::StillShadowChanged;
use std::sync::{Arc, Mutex};

/// Mip levels of the normals and weights.
const MIPS: u32 = 5;
/// Side of the tiles with which textures are uploaded.
const UPLOAD_TILE: u32 = 256;

/// At most this many textures across all layers (the shader's bindings).
pub const MAX_TEXTURES: usize = 32;

/// What makes the shader draw the patches.
const NEAR_DEF: &str = "TERRAIN_NEAR";

const SHADER: &str = include_str!("shaders/terrain.wesl");

pub type TerrainMaterial = ExtendedMaterial<StandardMaterial, TerrainShader>;

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct LayerUniform {
    color: Vec4,
    params: Vec4,
    textures: UVec4,
    canopy: Vec4,
    relief: Vec4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct TerrainUniform {
    size: UVec2,
    origin: Vec2,
    spacing: f32,
    min_height: f32,
    height_step: f32,
    layer_count: u32,
    shading: Vec4,
    layers: [LayerUniform; MAX_LAYERS],
}

const LAYER_PACKED: u32 = 1;
const LAYER_TRIPLANAR: u32 = 2;
const LAYER_GRAPH: u32 = 4;
const LAYER_ANTI_TILING: u32 = 8;
const NO_TEXTURE: u32 = 255;

/// The parameters of the graph materials, one per layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct GraphUniform {
    layers: [GraphParams; MAX_LAYERS],
}

/// The extension of `StandardMaterial` that draws the terrain. The bindings are
/// those of `shaders/terrain.wesl`.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone, Default)]
#[bind_group_data(TerrainKey)]
pub struct TerrainShader {
    #[uniform(100)]
    #[reflect(ignore)]
    uniform: TerrainUniform,
    #[texture(101, sample_type = "u_int")]
    heights: Handle<Image>,
    #[texture(102)]
    #[sampler(103)]
    slopes: Handle<Image>,
    #[texture(104)]
    weights_a: Handle<Image>,
    #[texture(105)]
    weights_b: Handle<Image>,
    #[texture(107)]
    #[sampler(106)]
    layer_sampler: Handle<Image>,
    #[texture(109)]
    #[sampler(108)]
    clamp_sampler: Handle<Image>,
    #[texture(110)]
    layer_0: Option<Handle<Image>>,
    #[texture(111)]
    layer_1: Option<Handle<Image>>,
    #[texture(112)]
    layer_2: Option<Handle<Image>>,
    #[texture(113)]
    layer_3: Option<Handle<Image>>,
    #[texture(114)]
    layer_4: Option<Handle<Image>>,
    #[texture(115)]
    layer_5: Option<Handle<Image>>,
    #[texture(116)]
    layer_6: Option<Handle<Image>>,
    #[texture(117)]
    layer_7: Option<Handle<Image>>,
    #[texture(118)]
    layer_8: Option<Handle<Image>>,
    #[texture(119)]
    layer_9: Option<Handle<Image>>,
    #[texture(120)]
    layer_10: Option<Handle<Image>>,
    #[texture(121)]
    layer_11: Option<Handle<Image>>,
    #[texture(122)]
    layer_12: Option<Handle<Image>>,
    #[texture(123)]
    layer_13: Option<Handle<Image>>,
    #[texture(124)]
    layer_14: Option<Handle<Image>>,
    #[texture(125)]
    layer_15: Option<Handle<Image>>,
    #[texture(126)]
    layer_16: Option<Handle<Image>>,
    #[texture(127)]
    layer_17: Option<Handle<Image>>,
    #[texture(128)]
    layer_18: Option<Handle<Image>>,
    #[texture(129)]
    layer_19: Option<Handle<Image>>,
    #[texture(130)]
    layer_20: Option<Handle<Image>>,
    #[texture(131)]
    layer_21: Option<Handle<Image>>,
    #[texture(132)]
    layer_22: Option<Handle<Image>>,
    #[texture(133)]
    layer_23: Option<Handle<Image>>,
    #[texture(134)]
    layer_24: Option<Handle<Image>>,
    #[texture(135)]
    layer_25: Option<Handle<Image>>,
    #[texture(136)]
    layer_26: Option<Handle<Image>>,
    #[texture(137)]
    layer_27: Option<Handle<Image>>,
    #[texture(138)]
    layer_28: Option<Handle<Image>>,
    #[texture(139)]
    layer_29: Option<Handle<Image>>,
    #[texture(140)]
    layer_30: Option<Handle<Image>>,
    #[texture(141)]
    layer_31: Option<Handle<Image>>,
    #[uniform(142)]
    #[reflect(ignore)]
    graph: GraphUniform,
    /// The relief of the ground around the camera, which only `near` reads: who draws it
    /// binds the other materials.
    #[texture(143, dimension = "2d_array")]
    #[sampler(144)]
    relief: Option<Handle<Image>>,
    #[storage(145, read_only)]
    ground: Handle<ShaderBuffer>,
    #[storage(146, read_only)]
    patches: Handle<ShaderBuffer>,
    /// The pages of the look of the ground (`ground_pages.wesl`).
    #[texture(147, dimension = "2d_array")]
    #[sampler(148)]
    page_color: Handle<Image>,
    #[texture(149, dimension = "2d_array")]
    page_normal: Handle<Image>,
    #[texture(150, dimension = "2d_array")]
    page_surface: Handle<Image>,
    #[reflect(ignore)]
    shader: Option<Handle<Shader>>,
    /// Draws a normal mesh (the stand-in for GI) instead of the chunks.
    proxy: bool,
    /// Draws the procedural distant horizon skirt using vertex normals and unclamped border UVs.
    horizon: bool,
    /// Draws the patches near the camera, with the relief.
    near: bool,
    /// Draws its cost (the base colour) for the Shader Complexity view.
    cost: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TerrainKey {
    proxy: bool,
    horizon: bool,
    near: bool,
    cost: bool,
    shader: u32,
}

impl From<&TerrainShader> for TerrainKey {
    fn from(shader: &TerrainShader) -> Self {
        Self {
            proxy: shader.proxy,
            horizon: shader.horizon,
            near: shader.near,
            cost: shader.cost,
            shader: shader.shader.as_ref().map_or(0, shader_index),
        }
    }
}

impl MaterialExtension for TerrainShader {
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(shader) = shader_by_index(key.bind_group_data.shader) else { return Ok(()) };
        let proxy = key.bind_group_data.proxy;
        // Where `ground_pages.wesl` finds its bindings.
        descriptor.vertex.shader_defs.push("GROUND_IN_MATERIAL".into());
        let horizon = key.bind_group_data.horizon;
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = shader.clone();
            fragment.shader_defs.push("GROUND_IN_MATERIAL".into());
            if proxy || horizon {
                fragment.shader_defs.push("TERRAIN_PROXY".into());
            }
            if horizon {
                fragment.shader_defs.push("TERRAIN_HORIZON".into());
            }
            if key.bind_group_data.cost {
                fragment.shader_defs.push("TERRAIN_COST".into());
            }
        }
        if !proxy && !horizon {
            descriptor.vertex.shader = shader;
            if key.bind_group_data.near {
                descriptor.vertex.shader_defs.push(NEAR_DEF.into());
            }
            descriptor.vertex.buffers = vec![layout.0.get_layout(&[Mesh::ATTRIBUTE_UV_0.at_shader_location(0)])?];
        }
        Ok(())
    }
}

/// A piece of texture to rewrite.
struct Upload {
    image: AssetId<Image>,
    mip: u32,
    origin: UVec2,
    size: UVec2,
    bytes_per_row: u32,
    data: Vec<u8>,
    /// The ground it changes, in metres in the space of the terrain.
    ground: Option<bevy::math::Rect>,
}

/// Queue shared with the render world.
#[derive(Resource, Clone, Default)]
struct TerrainUploads(Arc<Mutex<Vec<Upload>>>);

/// How far the pipelines that draw the patches are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pipelines {
    Compiling,
    Ready,
    Failed,
}

/// The pipelines of the patches by shader, as the render world saw them on its last frame.
/// Without patches in view a shader has none.
#[derive(Resource, Clone, Default)]
struct NearPipelines(Arc<Mutex<HashMap<AssetId<Shader>, Pipelines>>>);

impl NearPipelines {
    fn of(&self, shader: Option<&Handle<Shader>>) -> Pipelines {
        let all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        shader.and_then(|shader| all.get(&shader.id()).copied()).unwrap_or(Pipelines::Compiling)
    }
}

/// In the render world: looks at the pipelines of the patches.
fn watch_near_pipelines(cache: Res<PipelineCache>, near: Res<NearPipelines>) {
    let mut all = near.0.lock().unwrap_or_else(|e| e.into_inner());
    all.clear();
    for pipeline in cache.pipelines() {
        let PipelineDescriptor::RenderPipelineDescriptor(descriptor) = &pipeline.descriptor else { continue };
        if !descriptor.vertex.shader_defs.contains(&NEAR_DEF.into()) {
            continue;
        }
        let state = match &pipeline.state {
            CachedPipelineState::Ok(_) => Pipelines::Ready,
            CachedPipelineState::Err(_) => Pipelines::Failed,
            CachedPipelineState::Queued | CachedPipelineState::Creating(_) => Pipelines::Compiling,
        };
        let known = all.entry(descriptor.vertex.shader.id()).or_insert(state);
        *known = match (*known, state) {
            (Pipelines::Failed, _) | (_, Pipelines::Failed) => Pipelines::Failed,
            (Pipelines::Compiling, _) | (_, Pipelines::Compiling) => Pipelines::Compiling,
            _ => Pipelines::Ready,
        };
    }
}

/// What the GPU keeps of a terrain.
pub struct TerrainGpu {
    generation: u64,
    heights: Handle<Image>,
    slopes: Handle<Image>,
    weights: [Handle<Image>; 2],
    pub material: Handle<TerrainMaterial>,
    /// The same surface for normal meshes.
    pub proxy_material: Handle<TerrainMaterial>,
    /// The same surface for the distant horizon skirt (uses vertex normals and unclamped border UVs).
    pub horizon_material: Handle<TerrainMaterial>,
    /// The patches near the camera.
    near_material: Handle<TerrainMaterial>,
    pub(crate) shader: Option<Handle<Shader>>,
    /// Layer textures: path, handle, whether it is ready.
    textures: Vec<(String, Handle<Image>)>,
    waiting: bool,
    /// The textures that failed to load, one bit each.
    missing: u32,
    /// Graph materials of the layers, seen at this generation.
    graphs: u64,
    /// A layer changes by itself or gives off light: what it looks like cannot be drawn once
    /// in the virtual texture.
    pub(crate) changes: bool,
    /// The names of those layers.
    changing: Vec<String>,
}

#[derive(Resource, Default)]
pub struct TerrainGpus {
    pub terrains: HashMap<String, TerrainGpu>,
    samplers: [Handle<Image>; 2],
    /// One shader per set of graph materials (empty: none).
    shaders: HashMap<String, Handle<Shader>>,
    /// Grids per level of detail.
    grids: Vec<Handle<Mesh>>,
    /// The patches near the camera, for the shader.
    patches: Handle<ShaderBuffer>,
}

impl TerrainGpus {
    /// The layers of a terrain whose material changes by itself.
    pub(crate) fn changing_layers(&self, asset: &str) -> &[String] {
        self.terrains.get(&normalize(asset)).map(|gpu| gpu.changing.as_slice()).unwrap_or_default()
    }
}

/// The most patches near the camera.
const MAX_PATCHES: usize = 1024;

/// A piece of the ground near the camera ([`near`]).
#[derive(Component, Clone, Copy, Debug)]
struct TerrainPatch;

/// A drawn chunk of a terrain.
#[derive(Component, Clone, Copy, Debug)]
pub struct TerrainChunk {
    /// The entity with the [`Terrain`] component.
    pub terrain: Entity,
    pub coord: UVec2,
}

struct View {
    path: String,
    generation: u64,
    cast_shadows: bool,
    chunks: Vec<Entity>,
    lods: Vec<u8>,
    near: Near,
    /// Where the ground is and the box of the world it fills, while it casts a shadow: what the
    /// virtual shadow map of the sun is told when that changes.
    casts: Option<(GlobalTransform, (Vec3, Vec3))>,
}

/// The patches of a terrain: entity `i` draws the patch in slot `i`.
#[derive(Default)]
struct Near {
    entities: Vec<Entity>,
    slots: Vec<Option<near::Patch>>,
}

/// The chunks of every terrain in the scene.
#[derive(Resource, Default)]
pub(crate) struct Views(EntityHashMap<View>);

pub(crate) struct TerrainRenderPlugin;

impl Plugin for TerrainRenderPlugin {
    fn build(&self, app: &mut App) {
        let uploads = TerrainUploads::default();
        let near_pipelines = NearPipelines::default();
        use oxide_render::shader_complexity::ShaderComplexityAppExt;
        app.add_plugins(MaterialPlugin::<TerrainMaterial>::default())
            // The Shader Complexity view does not replace this material, which alone knows
            // the shape of the ground: the terrain draws its own cost (`update_materials`).
            .shader_complexity_cost::<TerrainMaterial>("terrain", |m| {
                let (cost, coverage) = terrain_cost(&m.base, m.extension.uniform.layer_count);
                (cost, coverage, Some(bevy::render::render_resource::Face::Back))
            })
            .skip_shader_complexity::<TerrainMaterial>()
            .insert_resource(uploads.clone())
            .insert_resource(near_pipelines.clone())
            .init_resource::<TerrainGpus>()
            .init_resource::<Views>()
            .add_systems(Startup, create_grids)
            .add_systems(PostUpdate, (update_textures, choose_ground, collect_writers, update_materials, update_chunks).chain().in_set(TerrainSystems::Render));
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .insert_resource(uploads)
                .insert_resource(near_pipelines)
                .add_systems(Render, (write_uploads.in_set(RenderSystems::PrepareResources), watch_near_pipelines.in_set(RenderSystems::Cleanup)));
        }
    }
}

/// An estimate for the Shader Complexity view: the lit base, the height, slope and
/// two weight textures, then each layer (colour, normal, roughness and the blend).
fn terrain_cost(base: &StandardMaterial, layers: u32) -> (oxide_render::shader_cost::ShaderCost, oxide_render::shader_cost::Coverage) {
    use oxide_render::shader_cost::ShaderCost;
    let (base, coverage) = oxide_render::shader_complexity::standard_material_cost(base);
    (base + ShaderCost::new(30.0, 4.0) + ShaderCost::new(14.0, 3.0) * layers as f32, coverage)
}

/// The steps of the terrain frame, in `PostUpdate`.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TerrainSystems {
    /// Gathers the frame's edits.
    Begin,
    /// Colliders, vegetation.
    Follow,
    /// Textures, materials and chunks.
    Render,
    /// What goes with the chunks: the horizon, and the stand-ins for indirect light.
    Around,
}

/// Puts the terrain in its place in the frame.
///
/// It follows the camera, so it comes after the transforms of the frame, and this is also after
/// Bevy has worked out what is visible: who shows or hides something here writes the result too
/// ([`shown`]). It comes before the changed assets are announced: what is written here, the
/// patches above all, reaches the GPU in the same frame as the entities that draw it.
pub(crate) fn order_systems(app: &mut App) {
    app.configure_sets(
        PostUpdate,
        (TerrainSystems::Begin, TerrainSystems::Follow, TerrainSystems::Render, TerrainSystems::Around)
            .chain()
            .after(TransformSystems::Propagate)
            .after(VisibilitySystems::VisibilityPropagate)
            .before(VisibilitySystems::CalculateBounds)
            .before(VisibilitySystems::CheckVisibility)
            .before(AssetEventSystems),
    );
}

/// What shows or hides an entity without a parent in this very frame: the second component
/// is the one that is read when it is drawn, and Bevy has already written it for this frame.
pub(crate) fn shown(visible: bool) -> (Visibility, InheritedVisibility) {
    if visible { (Visibility::Visible, InheritedVisibility::VISIBLE) } else { (Visibility::Hidden, InheritedVisibility::HIDDEN) }
}

fn create_grids(
    mut gpus: ResMut<TerrainGpus>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    gpus.patches = buffers.add(ShaderBuffer::new(vec![UVec4::ZERO; MAX_PATCHES], RenderAssetUsages::RENDER_WORLD));
    gpus.grids = (0..LODS)
        .map(|lod| {
            let (uvs, indices) = lod::grid(lod);
            // Only the UVs: without positions, picking, SDFs and automatic AABBs
            // ignore these meshes, which alone mean nothing. They also stay
            // in the main world: whoever reads the attributes of a mesh that exists only in the
            // render world (Patina's SDFs) would panic.
            meshes.add(
                Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
                    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
                    .with_inserted_indices(Indices::U16(indices)),
            )
        })
        .collect();
    gpus.samplers = [ImageAddressMode::Repeat, ImageAddressMode::ClampToEdge].map(|mode| images.add(sampler_image(mode, 8)));
}

fn sampler_image(address: ImageAddressMode, anisotropy: u16) -> Image {
    let size = Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
    let mut image =
        Image::new_fill(size, TextureDimension::D2, &[255; 4], TextureFormat::Rgba8Unorm, RenderAssetUsages::RENDER_WORLD);
    image.sampler = sampler(address, anisotropy);
    image
}

fn sampler(address: ImageAddressMode, anisotropy: u16) -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: address,
        address_mode_v: address,
        address_mode_w: address,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: anisotropy,
        ..default()
    })
}

/// An empty texture to fill with the [`Upload`]s.
fn data_image(size: UVec2, format: TextureFormat, mips: u32) -> Image {
    let extent = Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 };
    let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.texture_descriptor.mip_level_count = mips;
    image.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    image.sampler = sampler(ImageAddressMode::ClampToEdge, 1);
    image
}

fn update_textures(
    terrains: Res<Terrains>,
    scene: Query<&Terrain>,
    mut gpus: ResMut<TerrainGpus>,
    mut images: ResMut<Assets<Image>>,
    materials: ResMut<Assets<TerrainMaterial>>,
    uploads: Res<TerrainUploads>,
) {
    let used: Vec<String> = scene.iter().map(|t| normalize(&t.asset)).collect();
    if gpus.terrains.keys().any(|path| !used.contains(path)) {
        gpus.terrains.retain(|path, _| used.contains(path));
    }
    for path in used {
        let Some(state) = terrains.get(&path) else { continue };
        let size = state.data().size;
        let fresh = gpus.terrains.get(&path).is_none_or(|gpu| gpu.generation != state.generation);
        if fresh {
            let heights = images.add(data_image(size, TextureFormat::R16Uint, 1));
            let slopes = images.add(data_image(size, TextureFormat::Rg16Float, MIPS));
            let weights = [(); 2].map(|_| images.add(data_image(size, TextureFormat::Rgba8Unorm, MIPS)));
            let old = gpus.terrains.remove(&path);
            let gpu = TerrainGpu {
                generation: state.generation,
                heights,
                slopes,
                weights,
                // The same handle: the entities that use it stay valid.
                material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.material.clone()),
                proxy_material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.proxy_material.clone()),
                horizon_material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.horizon_material.clone()),
                near_material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.near_material.clone()),
                shader: old.as_ref().and_then(|old| old.shader.clone()),
                textures: old.map(|old| old.textures).unwrap_or_default(),
                waiting: true,
                missing: 0,
                graphs: 0,
                changes: false,
                changing: Vec::new(),
            };
            gpus.terrains.insert(path.clone(), gpu);
        }
        let gpu = &gpus.terrains[&path];
        let full = fresh.then(|| Rect::full(size));
        let heights = full.or(state.current.heights);
        let weights = full.or(state.current.weights);
        if heights.is_none() && weights.is_none() {
            continue;
        }
        let new = build_uploads(state.data(), state.scale(), heights, weights, gpu);
        uploads.0.lock().unwrap().extend(new);
    }
}

fn build_uploads(data: &TerrainData, scale: &Scale, heights: Option<Rect>, weights: Option<Rect>, gpu: &TerrainGpu) -> Vec<Upload> {
    // Slopes look at the neighbouring samples; mips want aligned tiles.
    let tiles = |rect: Option<Rect>, grow: u32| -> Vec<Rect> {
        let Some(rect) = rect else { return Vec::new() };
        let rect = rect.grown(grow, data.size);
        let align = 1 << (MIPS - 1);
        let min = rect.min / align * align;
        let max = (rect.max / align * align + UVec2::splat(align - 1)).min(data.size - UVec2::ONE);
        let mut out = Vec::new();
        for y in (min.y..=max.y).step_by(UPLOAD_TILE as usize) {
            for x in (min.x..=max.x).step_by(UPLOAD_TILE as usize) {
                let low = UVec2::new(x, y);
                out.push(Rect { min: low, max: (low + UVec2::splat(UPLOAD_TILE - 1)).min(max) });
            }
        }
        out
    };
    let ground = |rect: Rect| {
        let (a, b) = (scale.to_local(rect.min.as_vec2() - 1.0), scale.to_local(rect.max.as_vec2() + 1.0));
        Some(bevy::math::Rect::from_corners(a, b))
    };
    let height_tiles = tiles(heights, 1);
    let weight_tiles = tiles(weights, 0);
    let pool = ComputeTaskPool::get_or_init(Default::default);
    pool.scope(|scope| {
        for rect in height_tiles {
            scope.spawn(async move {
                let mut out = Vec::with_capacity(1 + MIPS as usize);
                let mut bytes = Vec::with_capacity((rect.size().x * rect.size().y * 2) as usize);
                let mut slopes = Vec::with_capacity((rect.size().x * rect.size().y) as usize);
                for y in rect.min.y..=rect.max.y {
                    let row = data.index(0, y);
                    for h in &data.heights[row + rect.min.x as usize..=row + rect.max.x as usize] {
                        bytes.extend(h.to_le_bytes());
                    }
                    slopes.extend((rect.min.x..=rect.max.x).map(|x| data.slope(scale, x, y).to_array()));
                }
                out.push(Upload {
                    image: gpu.heights.id(),
                    mip: 0,
                    origin: rect.min,
                    size: rect.size(),
                    bytes_per_row: rect.size().x * 2,
                    data: bytes,
                    ground: ground(rect),
                });
                mip_chain(&mut out, gpu.slopes.id(), rect, slopes, |v, bytes| {
                    for v in v {
                        bytes.extend(f16::from_f32(v).to_le_bytes());
                    }
                });
                out
            });
        }
        for rect in weight_tiles {
            scope.spawn(async move {
                let mut out = Vec::with_capacity(2 * MIPS as usize);
                for half in 0..2 {
                    let mut values: Vec<[f32; 4]> = Vec::with_capacity((rect.size().x * rect.size().y) as usize);
                    for y in rect.min.y..=rect.max.y {
                        let row = data.index(0, y);
                        values.extend(
                            data.weights[row + rect.min.x as usize..=row + rect.max.x as usize]
                                .iter()
                                .map(|w| std::array::from_fn(|i| w[half * 4 + i] as f32)),
                        );
                    }
                    mip_chain(&mut out, gpu.weights[half].id(), rect, values, |v, bytes| bytes.extend(v.map(|v| v.round() as u8)));
                }
                if let Some(first) = out.first_mut() {
                    first.ground = ground(rect);
                }
                out
            });
        }
    })
    .into_iter()
    .flatten()
    .collect()
}

/// An aligned tile and its mips, each the average of four texels.
fn mip_chain<const N: usize>(
    out: &mut Vec<Upload>,
    image: AssetId<Image>,
    rect: Rect,
    mut values: Vec<[f32; N]>,
    write: impl Fn([f32; N], &mut Vec<u8>),
) {
    let mut size = rect.size();
    for mip in 0..MIPS {
        if size.min_element() == 0 {
            return;
        }
        let mut data = Vec::new();
        for &v in &values {
            write(v, &mut data);
        }
        let bytes_per_row = data.len() as u32 / size.y;
        out.push(Upload { image, mip, origin: rect.min >> mip, size, bytes_per_row, data, ground: None });
        let half = size / 2;
        let mut next = Vec::with_capacity((half.x * half.y) as usize);
        for y in 0..half.y {
            for x in 0..half.x {
                let i = (y * 2 * size.x + x * 2) as usize;
                let w = size.x as usize;
                next.push(std::array::from_fn(|c| (values[i][c] + values[i + 1][c] + values[i + w][c] + values[i + w + 1][c]) * 0.25));
            }
        }
        values = next;
        size = half;
    }
}

fn write_uploads(
    uploads: Res<TerrainUploads>,
    images: Res<RenderAssets<GpuImage>>,
    queue: Res<RenderQueue>,
    mut edits: ResMut<GroundEdits>,
) {
    let mut pending = uploads.0.lock().unwrap();
    if pending.is_empty() {
        return;
    }
    // The texture is born on the first frame after the image: until then we wait.
    pending.retain(|upload| {
        let Some(image) = images.get(upload.image) else { return true };
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &image.texture,
                mip_level: upload.mip,
                origin: Origin3d { x: upload.origin.x, y: upload.origin.y, z: 0 },
                aspect: TextureAspect::All,
            },
            &upload.data,
            TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(upload.bytes_per_row), rows_per_image: None },
            Extent3d { width: upload.size.x, height: upload.size.y, depth_or_array_layers: 1 },
        );
        edits.0.extend(upload.ground);
        false
    });
    // A terrain removed before being drawn must not leave residue.
    if pending.len() > 100_000 {
        pending.clear();
    }
}

/// Uniform and layer textures. A texture enters the material when it is
/// loaded: while it is missing (or if it does not exist) the layer colour stays.
#[allow(clippy::too_many_arguments)]
fn update_materials(
    terrains: Res<Terrains>,
    server: Res<AssetServer>,
    mut gpus: ResMut<TerrainGpus>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    mut graphs: LayerMaterials,
    ground: Option<Res<GroundTexture>>,
    view: Option<Res<oxide_render::visualize::ActiveVisualization>>,
    mut costs: Local<bool>,
) {
    let Some(ground) = ground else { return };
    let gpus = &mut *gpus;
    let cost = view.is_some_and(|view| view.0 == Some(oxide_protocol::visualization::Visualization::ShaderComplexity));
    let other_view = std::mem::replace(&mut *costs, cost) != cost;
    for (path, gpu) in &mut gpus.terrains {
        let Some(state) = terrains.get(path) else { continue };
        let def = state.def();
        let uses_graphs = def.layers.iter().any(|l| !l.material.trim().is_empty());
        let generation = graphs.generation();
        let changed = state.current.def
            || other_view
            || ground.is_changed()
            || state.current.heights.is_some_and(|r| r == Rect::full(state.data().size))
            || (uses_graphs && gpu.graphs != generation)
            // A texture that was missing has just been imported.
            || gpu.textures.iter().enumerate().any(|(i, (_, handle))| {
                gpu.missing & (1 << i) != 0 && matches!(server.load_state(handle), LoadState::Loaded)
            });
        if !changed && !gpu.waiting {
            continue;
        }
        // The graph materials of the layers: until one arrives its colour stays.
        let mut waiting = false;
        let layers: Vec<Option<LayerMaterial>> = def
            .layers
            .iter()
            .map(|layer| match layer.material.trim() {
                "" => None,
                material => match graphs.get(material) {
                    LayerState::Ready(material) => Some(material),
                    LayerState::Pending => {
                        waiting = true;
                        None
                    }
                    LayerState::Failed => None,
                },
            })
            .collect();
        gpu.graphs = generation;

        // The textures that are needed, each only once.
        let mut wanted: Vec<&str> = Vec::new();
        for (layer, graph) in def.layers.iter().zip(&layers) {
            let used: Vec<&String> = match graph {
                Some(graph) => graph.textures.iter().collect(),
                None => vec![&layer.albedo, &layer.normal, &layer.surface, &layer.height],
            };
            for source in used.into_iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                if !wanted.contains(&source) {
                    wanted.push(source);
                }
            }
        }
        if wanted.len() > MAX_TEXTURES {
            warn_once!("terrain: {path} uses {} textures, only the first {MAX_TEXTURES} are drawn", wanted.len());
            wanted.truncate(MAX_TEXTURES);
        }
        gpu.textures = wanted
            .into_iter()
            .map(|source| {
                let old = gpu.textures.iter().find(|(p, _)| p == source);
                let handle = old.map_or_else(|| server.load(oxide_render::decals::content_texture_path(source)), |(_, h)| h.clone());
                (source.to_owned(), handle)
            })
            .collect();
        let states: Vec<LoadState> = gpu.textures.iter().map(|(_, handle)| server.load_state(handle)).collect();
        waiting |= states.iter().any(|s| !matches!(s, LoadState::Loaded | LoadState::Failed(_)));
        // While the textures arrive the material is rebuilt only once, at the end.
        if waiting && !changed && materials.contains(&gpu.material) {
            continue;
        }
        gpu.waiting = waiting;
        gpu.missing = states.iter().enumerate().filter(|(_, s)| matches!(s, LoadState::Failed(_))).fold(0, |bits, (i, _)| bits | 1 << i);
        let slot = |source: &str| {
            let i = gpu.textures.iter().position(|(p, _)| p == source.trim())?;
            matches!(states[i], LoadState::Loaded).then_some(i)
        };
        let source = graph_source(&layers, &slot);
        let code = gpus
            .shaders
            .entry(source)
            .or_insert_with_key(|source| {
                let text = match source.as_str() {
                    "" => SHADER.to_owned(),
                    source => {
                        let (before, rest) = SHADER.split_once("//<graph").expect("marker in the shader");
                        let (_, after) = rest.split_once("//graph>").expect("marker in the shader");
                        format!("{before}{source}{after}")
                    }
                };
                let name = oxide_render::material_graph::core::graph::fnv1a(text.as_bytes());
                graphs.shaders.add(Shader::from_wesl(text, format!("oxide_terrain/t{name:016x}.wesl")))
            })
            .clone();
        let textures: Vec<Option<Handle<Image>>> =
            (0..MAX_TEXTURES).map(|i| gpu.textures.get(i).filter(|_| matches!(states[i], LoadState::Loaded)).map(|t| t.1.clone())).collect();
        gpu.shader = Some(code.clone());
        let changing = def.layers.iter().zip(&layers).filter(|(_, graph)| graph.as_ref().is_some_and(|graph| !graph.compiled.is_still()));
        gpu.changing = changing.map(|(layer, _)| layer.name.clone()).collect();
        gpu.changes = !gpu.changing.is_empty();
        if gpu.changes && def.virtual_texture.enabled {
            warn_once!("terrain: {path} does not read its virtual texture, the material of {} changes by itself", gpu.changing.join(", "));
        }
        let shader = TerrainShader { cost, ..shader(state, gpu, &gpus.samplers, textures, &layers, code, slot, (&ground, &gpus.patches)) };
        let mut base = StandardMaterial { perceptual_roughness: 1.0, ..default() };
        if cost {
            let (terrain, _) = terrain_cost(&base, shader.uniform.layer_count);
            base.base_color = LinearRgba::rgb(terrain.normalized(), 0.0, 0.0).into();
            // Straight into the colour of the view, not into the G-buffer.
            base.opaque_render_method = bevy::material::OpaqueRendererMethod::Forward;
        }
        let proxy = TerrainShader { proxy: true, ..shader.clone() };
        let horizon = TerrainShader { horizon: true, ..shader.clone() };
        let near = TerrainShader { near: true, relief: Some(ground.relief.clone()), ..shader.clone() };
        let _ = materials.insert(&gpu.proxy_material, TerrainMaterial { base: base.clone(), extension: proxy });
        let _ = materials.insert(&gpu.horizon_material, TerrainMaterial { base: base.clone(), extension: horizon });
        let _ = materials.insert(&gpu.near_material, TerrainMaterial { base: base.clone(), extension: near });
        let _ = materials.insert(&gpu.material, TerrainMaterial { base, extension: shader });
    }
}

/// The code of the layers' graph materials, empty if there are none.
fn graph_source(layers: &[Option<LayerMaterial>], slot: &impl Fn(&str) -> Option<usize>) -> String {
    use std::fmt::Write;
    if layers.iter().all(Option::is_none) {
        return String::new();
    }
    let mut out = String::from(oxide_render::material_graph::core::codegen::layer_types());
    out.push_str(
        "struct GraphParams {\n    layers: array<OxParams, 8>,\n}\n\n\
         @group(constants::MATERIAL_BIND_GROUP) @binding(142) var<uniform> graph_params: GraphParams;\n\
         @group(constants::MATERIAL_BIND_GROUP) @binding(107) var white_texture: texture_2d<f32>;\n\n",
    );
    // Weather nodes in a layer read a dry weather: the surface pass puts the weather
    // on the terrain as a whole.
    if layers.iter().flatten().any(|layer| layer.compiled.uses_weather) {
        out.push_str(&oxide_render::material_graph::core::codegen::layer_weather("white_texture"));
    }
    let mut cases = String::new();
    for (i, layer) in layers.iter().enumerate() {
        let Some(layer) = layer else { continue };
        let textures: Vec<String> =
            layer.textures.iter().map(|t| slot(t).map_or_else(|| "white_texture".to_owned(), |s| format!("layer_{s}"))).collect();
        let code = layer.compiled.layer_wgsl(&format!("l{i}_"), &format!("graph_params.layers[{i}]"), &textures);
        out.push_str(&code.replace("oxmat_sampler_repeat", "layer_sampler").replace("oxmat_sampler_clamp", "clamp_sampler"));
        // In the pages goes what the material says of them, if it does.
        let _ = writeln!(
            cases,
            "        case {i}u: {{\n@if(TERRAIN_PAGES)\n            s = l{i}_{}(in);\n@if(!TERRAIN_PAGES)\n            s = l{i}_oxmat_surface(in);\n        }}",
            layer.compiled.page_function()
        );
    }
    out.push_str(&GRAPH_SURFACE.replace("CASES", cases.trim_end()));
    out
}

/// From the terrain data to what a graph material expects.
const GRAPH_SURFACE: &str = r#"
fn graph_surface(layer: u32, axis: u32, p: Projection, position: vec3<f32>, normal: vec3<f32>, pixel: vec4<f32>) -> Surface {
    var in: OxIn;
    in.world_position = position;
    in.world_normal = normal;
    // The bitangent, cross(normal, tangent) * w, goes towards the top of the picture.
    if axis == 2u {
        in.world_tangent = vec4<f32>(0.0, 1.0, 0.0, -1.0);
    } else if axis == 0u {
        in.world_tangent = vec4<f32>(0.0, 1.0, 0.0, select(-1.0, 1.0, normal.x > 0.0));
    } else {
        in.world_tangent = vec4<f32>(1.0, 0.0, 0.0, select(1.0, -1.0, normal.y > 0.0));
    }
    in.uv0 = p.uv;
    in.uv1 = p.uv;
    in.vertex_color = vec4<f32>(1.0);
    in.frag_coord = pixel;
    in.screen_uv = (pixel.xy - view.viewport.xy) / view.viewport.zw;
    in.camera_position = view.world_position;
    in.view_dir = pbr_functions::calculate_view(vec4<f32>(position, 1.0), view.clip_from_view[3].w == 1.0);
    in.pixel_depth = -(view.view_from_world * vec4<f32>(position, 1.0)).z;
    in.scene_depth = in.pixel_depth;
    in.object_position = vec3<f32>(0.0);
    in.local_position = position;
    in.time = terrain_time();
    in.mip_bias = layer_mip_bias();
    in.world_from_local = mat4x4<f32>(
        vec4<f32>(1.0, 0.0, 0.0, 0.0), vec4<f32>(0.0, 1.0, 0.0, 0.0), vec4<f32>(0.0, 0.0, 1.0, 0.0), vec4<f32>(0.0, 0.0, 0.0, 1.0),
    );
    // X to the right of the picture also in a mirrored view, as the View space of
    // the material graphs wants it.
    let side = vec4<f32>(sign(view.clip_from_view[0][0]), 1.0, 1.0, 1.0);
    let v = view.view_from_world;
    in.view_from_world = mat4x4<f32>(v[0] * side, v[1] * side, v[2] * side, v[3] * side);
    var s: OxSurface;
    switch layer {
CASES
        default: {}
    }
    let base = saturate(s.base_color);
    let height = saturate(0.55 * s.ambient_occlusion + 0.45 * saturate(dot(base, vec3<f32>(0.299, 0.587, 0.114)) * 1.35));
    let relief = (height - 0.5) * terrain.layers[layer].relief.x;
    return Surface(base, s.normal, s.roughness, s.metallic, s.ambient_occlusion, s.emissive, height, 0.5, relief);
}
"#;

#[allow(clippy::too_many_arguments)]
fn shader(
    state: &TerrainState,
    gpu: &TerrainGpu,
    samplers: &[Handle<Image>; 2],
    textures: Vec<Option<Handle<Image>>>,
    graphs: &[Option<LayerMaterial>],
    code: Handle<Shader>,
    slot: impl Fn(&str) -> Option<usize>,
    (ground, patches): (&GroundTexture, &Handle<ShaderBuffer>),
) -> TerrainShader {
    let (def, scale) = (state.def(), state.scale());
    let mut uniform = TerrainUniform {
        size: state.data().size,
        origin: scale.origin,
        spacing: scale.spacing,
        min_height: scale.min_height,
        height_step: scale.step,
        layer_count: def.layers.len() as u32,
        shading: Vec4::new(def.height_blend.clamp(0.0, 1.0), tallest_canopy(def), 0.0, 0.0),
        ..default()
    };
    let mut graph = GraphUniform::default();
    for (i, layer) in def.layers.iter().enumerate() {
        let mut flags = 0;
        if layer.packed {
            flags |= LAYER_PACKED;
        }
        if layer.triplanar {
            flags |= LAYER_TRIPLANAR;
        }
        if layer.anti_tiling {
            flags |= LAYER_ANTI_TILING;
        }
        if let Some(material) = &graphs[i] {
            flags |= LAYER_GRAPH;
            graph.layers[i] = material.params;
        }
        let at = |source: &str| slot(source).map_or(NO_TEXTURE, |s| s as u32);
        uniform.layers[i] = LayerUniform {
            color: Vec3::from(layer.color).extend(layer.roughness),
            params: Vec4::new(1.0 / layer.tiling, layer.normal_strength, layer.metallic, flags as f32),
            textures: UVec4::new(at(&layer.albedo), at(&layer.normal), at(&layer.surface), at(&layer.height)),
            canopy: Vec3::from(layer.canopy_color).extend(layer.canopy_distance.max(0.0)),
            relief: Vec4::from((layer.displacement.max(0.0), canopy_rise(def, layer))),
        };
    }
    let textures: [Option<Handle<Image>>; MAX_TEXTURES] = textures.try_into().unwrap_or_default();
    let [layer_0, layer_1, layer_2, layer_3, layer_4, layer_5, layer_6, layer_7, layer_8, layer_9, layer_10, layer_11, layer_12, layer_13, layer_14, layer_15, layer_16, layer_17, layer_18, layer_19, layer_20, layer_21, layer_22, layer_23, layer_24, layer_25, layer_26, layer_27, layer_28, layer_29, layer_30, layer_31] = textures;
    let [weights_a, weights_b] = gpu.weights.clone();
    let [layer_sampler, clamp_sampler] = samplers.clone();
    TerrainShader {
        uniform,
        heights: gpu.heights.clone(),
        slopes: gpu.slopes.clone(),
        weights_a,
        weights_b,
        layer_sampler,
        clamp_sampler,
        layer_0, layer_1, layer_2, layer_3, layer_4, layer_5, layer_6, layer_7, layer_8, layer_9, layer_10, layer_11, layer_12, layer_13, layer_14, layer_15, layer_16, layer_17, layer_18, layer_19, layer_20, layer_21, layer_22, layer_23, layer_24, layer_25, layer_26, layer_27, layer_28, layer_29, layer_30, layer_31,
        graph,
        relief: None,
        ground: ground.params.clone(),
        patches: patches.clone(),
        page_color: ground.color.clone(),
        page_normal: ground.normal.clone(),
        page_surface: ground.surface.clone(),
        shader: Some(code),
        proxy: false,
        horizon: false,
        near: false,
        cost: false,
    }
}

/// A viewpoint in a terrain's space.
struct Eye {
    position: Vec3,
    /// Allowed error per metre of distance, for one pixel.
    per_meter: f32,
    /// Allowed error regardless (orthographic cameras).
    fixed: f32,
}

pub(crate) type SceneCamera = (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>);

impl Near {
    /// Gives a slot to every patch: those of before keep theirs, so that only what changes
    /// is touched. Returns the slots that changed.
    fn assign(&mut self, patches: Vec<near::Patch>) -> Vec<usize> {
        let mut wanted: HashMap<(UVec2, u32), near::Patch> = patches.into_iter().map(|patch| ((patch.origin, patch.side), patch)).collect();
        let mut changed = Vec::new();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(old) = *slot else { continue };
            let new = wanted.remove(&(old.origin, old.side));
            if new != Some(old) {
                *slot = new;
                changed.push(i);
            }
        }
        let mut free = 0;
        for patch in wanted.into_values() {
            while self.slots.get(free).is_some_and(Option::is_some) {
                free += 1;
            }
            if free == self.slots.len() {
                self.slots.push(None);
            }
            self.slots[free] = Some(patch);
            changed.push(free);
        }
        changed.sort_unstable();
        changed.dedup();
        changed
    }
}

/// A patch as `near_cell` reads it.
fn patch_bits(patch: &near::Patch) -> UVec4 {
    let quad = |quad: i32| (quad + 8) as u32;
    let [a, b, c, d] = patch.around.map(quad);
    let shape = patch.side.ilog2() | quad(patch.quad) << 4 | a << 8 | b << 12 | c << 16 | d << 20;
    patch.origin.extend(shape).extend(0)
}

/// How the wood of a layer stands above the ground from afar: metres, and the distances
/// from the camera where it begins to rise and where it is all up, as its trees disappear.
fn canopy_rise(def: &TerrainDef, layer: &TerrainLayer) -> Vec3 {
    let canopy = layer.canopy_distance.max(0.0);
    let mut trees = 0.0f32;
    for kind in def.foliage.iter().filter(|kind| kind.layer == layer.name) {
        // Those that are always drawn leave no wood to make up.
        trees = trees.max(if kind.draw_distance > 0.0 { kind.draw_distance } else { f32::INFINITY });
    }
    if canopy <= 0.0 || layer.canopy_height <= 0.0 || trees.is_infinite() {
        return Vec3::new(0.0, 1.0, 2.0);
    }
    // Every tree has a distance of its own (`core::foliage::transform`).
    let (from, to) = if trees > canopy { (trees * 0.7, trees) } else { (canopy * 0.6, canopy) };
    Vec3::new(layer.canopy_height, from, to)
}

/// The tallest wood of a terrain, in metres.
pub(crate) fn tallest_canopy(def: &TerrainDef) -> f32 {
    def.layers.iter().map(|layer| canopy_rise(def, layer).x).fold(0.0, f32::max)
}

/// The box of the world over a piece of ground, from one corner of it to the other and from its
/// lowest to its highest point.
fn box_of_ground(transform: &GlobalTransform, corners: [Vec2; 2], range: (f32, f32)) -> (Vec3, Vec3) {
    let world = |x: usize, y: usize, z: f32| transform.transform_point(over_ground(Vec2::new(corners[x].x, corners[y].y), z));
    let points = [range.0, range.1].map(|z| [world(0, 0, z), world(1, 0, z), world(0, 1, z), world(1, 1, z)]);
    let points = points.as_flattened().iter().copied();
    (points.clone().fold(Vec3::INFINITY, Vec3::min), points.fold(Vec3::NEG_INFINITY, Vec3::max))
}

/// The same over all of it, with its woods.
fn whole_ground(state: &TerrainState, transform: &GlobalTransform) -> (Vec3, Vec3) {
    let (low, high) = state.infos().iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), chunk| (low.min(chunk.min), high.max(chunk.max)));
    let grid = state.data().chunks();
    let corners = [UVec2::ZERO, grid * CHUNK_QUADS].map(|corner| state.scale().to_local(corner.as_vec2()));
    box_of_ground(transform, corners, (low, high + tallest_canopy(state.def())))
}

/// Lowest and highest point of the ground of a patch, as far as its relief goes.
fn patch_bounds(state: &TerrainState, patch: &near::Patch) -> Aabb {
    let (data, scale) = (state.data(), state.scale());
    let (mut min, mut max) = (u16::MAX, 0);
    for y in patch.origin.y..=patch.origin.y + patch.side {
        let row = data.index(patch.origin.x, y);
        for &height in &data.heights[row..=row + patch.side as usize] {
            min = min.min(height);
            max = max.max(height);
        }
    }
    let relief = state.def().relief();
    let low = scale.to_local(patch.origin.as_vec2());
    let high = scale.to_local((patch.origin + patch.side).as_vec2());
    Aabb::from_min_max(over_ground(low, scale.height(min)) - relief, over_ground(high, scale.height(max)) + relief)
}

/// Chooses the chunks and the patches of the frame. The ground is always whole: whatever hides
/// a piece shows, in the same frame, what takes its place.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_chunks(
    mut commands: Commands,
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    ground: Res<CurrentGround>,
    materials: Res<Assets<TerrainMaterial>>,
    near_pipelines: Res<NearPipelines>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut views: ResMut<Views>,
    mut shadows: Option<ResMut<Messages<StillShadowChanged>>>,
    scene: Query<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>,
    cameras: Query<(&Camera, &Projection, &GlobalTransform), SceneCamera>,
    mut chunks: Query<
        (&mut Mesh3d, &mut MeshTag, &mut Aabb, &mut Transform, &mut Visibility, &mut InheritedVisibility),
        (Or<(With<TerrainChunk>, With<TerrainPatch>)>, Without<Terrain>),
    >,
    mut globals: Query<&mut GlobalTransform, (Or<(With<TerrainChunk>, With<TerrainPatch>)>, Without<Terrain>, Without<Camera3d>)>,
) {
    let mut tell = |low: Vec3, high: Vec3| {
        if let Some(shadows) = &mut shadows {
            shadows.write(StillShadowChanged { low, high });
        }
    };
    // Chunks of terrains that disappeared or changed grid.
    views.0.retain(|entity, view| {
        let keep = scene.get(*entity).is_ok_and(|(_, terrain, _, _)| {
            let path = normalize(&terrain.asset);
            path == view.path
                && terrain.cast_shadows == view.cast_shadows
                && terrains.get(&path).is_some_and(|state| state.generation == view.generation)
        });
        if !keep {
            for &chunk in view.chunks.iter().chain(&view.near.entities) {
                commands.entity(chunk).try_despawn();
            }
            if let Some((_, (low, high))) = view.casts {
                tell(low, high);
            }
        }
        keep
    });

    let mut patches_changed = false;
    for (entity, terrain, transform, visible) in &scene {
        let path = normalize(&terrain.asset);
        let (Some(state), Some(gpu)) = (terrains.get(&path), gpus.terrains.get(&path)) else { continue };
        let grid = state.data().chunks();
        let visible = visible.get();
        let local_from_world = transform.affine().inverse();
        let eyes: Vec<Eye> = cameras
            .iter()
            .filter(|(camera, ..)| camera.is_active)
            .filter_map(|(camera, projection, global)| {
                let height = camera.physical_target_size()?.y.max(1) as f32;
                let (per_meter, fixed) = match projection {
                    Projection::Perspective(p) => (2.0 * (p.fov * 0.5).tan() / height, 0.0),
                    Projection::Orthographic(o) => (0.0, o.area.height() / height),
                    Projection::Custom(_) => (2.0 / height, 0.0),
                };
                Some(Eye {
                    position: local_from_world.transform_point3(global.translation()),
                    per_meter: per_meter * terrain.lod_error.max(0.01),
                    fixed: fixed * terrain.lod_error.max(0.01),
                })
            })
            .collect();
        let bounds = |chunk: UVec2| {
            let info = &state.infos()[(chunk.y * grid.x + chunk.x) as usize];
            let scale = state.scale();
            let low = scale.to_local((chunk * CHUNK_QUADS).as_vec2());
            let high = scale.to_local(((chunk + UVec2::ONE) * CHUNK_QUADS).as_vec2());
            (info, over_ground(low, info.min), over_ground(high, info.max))
        };
        let coords = (0..grid.y).flat_map(|y| (0..grid.x).map(move |x| UVec2::new(x, y)));
        let mut lods: Vec<u8> = coords
            .clone()
            .map(|chunk| {
                let (info, min, max) = bounds(chunk);
                eyes.iter()
                    .map(|eye| {
                        let distance = lod::distance(eye.position, min, max);
                        if eye.fixed > 0.0 {
                            lod::select(info, eye.fixed, 1.0, 0.0)
                        } else {
                            lod::select(info, distance, eye.per_meter, state.scale().spacing)
                        }
                    })
                    .min()
                    .unwrap_or(LODS as u8 - 1)
            })
            .collect();
        // Where the relief is seen the ground is drawn by finer patches, in place of the chunks:
        // until the GPU can draw them, which takes a while the first time they are in view, the
        // chunks stay too.
        let pipelines = near_pipelines.of(gpu.shader.as_ref());
        let patches = match ground.0.as_ref().filter(|ground| ground.terrain == entity).and_then(|ground| Some((ground.eye, ground.relief?))) {
            Some((eye, relief)) if materials.contains(&gpu.near_material) && pipelines != Pipelines::Failed => {
                let heights = |chunk: UVec2| {
                    let info = bounds(chunk).0;
                    (info.min, info.max)
                };
                let scale = state.scale();
                near::patches(&near::Ground { chunks: grid, spacing: scale.spacing, origin: scale.origin, heights: &heights }, eye, relief.y, &mut lods)
            }
            _ => Vec::new(),
        };
        // Next to the patches, as where there is nothing, all the samples are drawn.
        let level = |lod: u8| if lod == DIVIDED { 0 } else { lod as usize };
        let shown_as = |lod: u8| shown(visible && (lod != DIVIDED || pipelines != Pipelines::Ready));
        let tag = |chunk: UVec2| {
            let at = |x: i32, y: i32| {
                let p = chunk.as_ivec2() + IVec2::new(x, y);
                let inside = p.cmpge(IVec2::ZERO).all() && p.cmplt(grid.as_ivec2()).all();
                if inside { level(lods[(p.y as u32 * grid.x + p.x as u32) as usize]) as u32 } else { 0 }
            };
            chunk.x | chunk.y << 6 | at(0, 0) << 12 | at(-1, 0) << 15 | at(1, 0) << 18 | at(0, -1) << 21 | at(0, 1) << 24
        };
        let canopy = tallest_canopy(state.def());
        let aabb = |chunk: UVec2| {
            let (_, min, max) = bounds(chunk);
            Aabb::from_min_max(min, max + UP * canopy)
        };
        let local = transform.compute_transform();

        let view = views.0.entry(entity).or_insert_with(|| {
            let spawned = coords
                .clone()
                .map(|chunk| {
                    let i = (chunk.y * grid.x + chunk.x) as usize;
                    let mut spawned = commands.spawn((
                        TerrainChunk { terrain: entity, coord: chunk },
                        // The ground stands still whatever mesh draws it: the virtual shadow
                        // map of the sun draws its shadow once.
                        (EditorOnly, oxide_remote::FramedWith(entity), oxide_render::virtual_shadows::ShadowStandsStill),
                        Mesh3d(gpus.grids[level(lods[i])].clone()),
                        MeshMaterial3d(gpu.material.clone()),
                        MeshTag::new(tag(chunk)),
                        aabb(chunk),
                        NoAutoAabb,
                        local,
                        *transform,
                        shown_as(lods[i]),
                    ));
                    if !terrain.cast_shadows {
                        spawned.insert(NotShadowCaster);
                    }
                    spawned.id()
                })
                .collect();
            View {
                path,
                generation: state.generation,
                cast_shadows: terrain.cast_shadows,
                chunks: spawned,
                lods: lods.clone(),
                near: Near::default(),
                casts: None,
            }
        });
        // All the ground has another shadow, or none, where it appears, is hidden or shown, or is
        // moved. (`ShadowStandsStill`: its patches say nothing by themselves.)
        let casts = (visible && terrain.cast_shadows).then_some(*transform);
        if view.casts.map(|(at, _)| at) != casts {
            let now = casts.map(|at| (at, whole_ground(state, &at)));
            for (_, (low, high)) in [view.casts, now].into_iter().flatten() {
                tell(low, high);
            }
            view.casts = now;
        }
        // Where the ground is another one, from its lowest to its highest point, before and now.
        let mut range = (f32::INFINITY, f32::NEG_INFINITY);
        for (i, chunk) in coords.enumerate() {
            // Those just born are not here yet: they were born as they must be.
            let Ok((mut mesh, mut current, mut bounds, mut place, mut visibility, mut inherited)) = chunks.get_mut(view.chunks[i]) else { continue };
            if level(view.lods[i]) != level(lods[i]) {
                mesh.0 = gpus.grids[level(lods[i])].clone();
            }
            current.set_if_neq(MeshTag::new(tag(chunk)));
            let now = shown_as(lods[i]);
            visibility.set_if_neq(now.0);
            inherited.set_if_neq(now.1);
            if let Some(rect) = &state.current.heights {
                let now = aabb(chunk);
                if rect.min.cmple((chunk + UVec2::ONE) * CHUNK_QUADS).all() && rect.max.cmpge(chunk * CHUNK_QUADS).all() {
                    range = (range.0.min(bounds.min().z).min(now.min().z), range.1.max(bounds.max().z).max(now.max().z));
                }
                bounds.set_if_neq(now);
            }
            if place.set_if_neq(local)
                && let Ok(mut global) = globals.get_mut(view.chunks[i])
            {
                *global = *transform;
            }
        }
        view.lods = lods;
        if let Some(rect) = &state.current.heights
            && range.0 <= range.1
        {
            let (low, high) = box_of_ground(transform, [rect.min, rect.max].map(|corner| state.scale().to_local(corner.as_vec2())), range);
            tell(low, high);
            // Where it will have been when it goes.
            if let Some((at, whole)) = &mut view.casts {
                *whole = whole_ground(state, at);
            }
        }

        let near = &mut view.near;
        let changed = near.assign(patches);
        patches_changed |= !changed.is_empty();
        while near.entities.len() < near.slots.len() {
            let slot = &near.slots[near.entities.len()];
            let mut spawned = commands.spawn((
                TerrainPatch,
                // These are handed from place to place as the camera goes, and the ground under
                // them stands still.
                (EditorOnly, oxide_remote::FramedWith(entity), oxide_render::virtual_shadows::ShadowStandsStill),
                Mesh3d(gpus.grids[0].clone()),
                MeshMaterial3d(gpu.near_material.clone()),
                MeshTag::new(near.entities.len() as u32),
                slot.as_ref().map_or_else(Aabb::default, |patch| patch_bounds(state, patch)),
                NoAutoAabb,
                local,
                *transform,
                shown(visible && slot.is_some()),
            ));
            if !terrain.cast_shadows {
                spawned.insert(NotShadowCaster);
            }
            near.entities.push(spawned.id());
        }
        for (i, (&patch, slot)) in near.entities.iter().zip(&near.slots).enumerate() {
            let Ok((_, _, mut bounds, mut place, mut visibility, mut inherited)) = chunks.get_mut(patch) else { continue };
            let now = shown(visible && slot.is_some());
            visibility.set_if_neq(now.0);
            inherited.set_if_neq(now.1);
            if place.set_if_neq(local)
                && let Ok(mut global) = globals.get_mut(patch)
            {
                *global = *transform;
            }
            let Some(slot) = slot else { continue };
            if state.current.heights.is_some() || state.current.def || changed.binary_search(&i).is_ok() {
                bounds.set_if_neq(patch_bounds(state, slot));
            }
        }
    }

    // One buffer for all the terrains, of which one has patches: when the ground goes from one
    // to another both change, and neither may write over the other.
    if patches_changed && let Some(mut buffer) = buffers.get_mut(&gpus.patches) {
        *buffer = ShaderBuffer::new(patch_buffer(views.0.values().map(|view| &view.near)), RenderAssetUsages::RENDER_WORLD);
    }
}

/// The patches of all the terrains, each in its slot.
fn patch_buffer<'a>(all: impl Iterator<Item = &'a Near>) -> Vec<UVec4> {
    let mut bits = vec![UVec4::ZERO; MAX_PATCHES];
    for near in all {
        for (bits, patch) in bits.iter_mut().zip(&near.slots) {
            if let Some(patch) = patch {
                *bits = patch_bits(patch);
            }
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::terrain::FoliageType;

    #[test]
    fn the_box_of_a_piece_of_ground_holds_it_wherever_it_is() {
        let corners = [Vec2::new(-10.0, -20.0), Vec2::new(30.0, 40.0)];
        assert_eq!(box_of_ground(&GlobalTransform::IDENTITY, corners, (-1.0, 5.0)), (Vec3::new(-10.0, -20.0, -1.0), Vec3::new(30.0, 40.0, 5.0)));
        // Turned a quarter about the vertical and moved.
        let turned = GlobalTransform::from(Transform::from_xyz(100.0, 0.0, 7.0).with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)));
        let (low, high) = box_of_ground(&turned, corners, (-1.0, 5.0));
        assert!((low - Vec3::new(60.0, -10.0, 6.0)).length() < 1e-3 && (high - Vec3::new(120.0, 30.0, 12.0)).length() < 1e-3, "{low} {high}");
    }

    #[test]
    fn the_systems_have_compatible_access() {
        IntoSystem::into_system(update_textures).initialize(&mut World::new());
        IntoSystem::into_system(update_materials).initialize(&mut World::new());
        IntoSystem::into_system(update_chunks).initialize(&mut World::new());
        IntoSystem::into_system(watch_near_pipelines).initialize(&mut World::new());
    }

    /// The more layers a terrain has, the more it costs in the Shader Complexity view.
    #[test]
    fn layers_cost() {
        let cost = |layers| terrain_cost(&StandardMaterial::default(), layers).0.normalized();
        assert!(cost(0) > 0.0 && cost(4) > cost(1));
    }

    /// A wood rises where its last trees disappear, and only where there are none left.
    #[test]
    fn a_wood_rises_where_its_trees_disappear() {
        let layer = TerrainLayer { name: "Wood".into(), canopy_distance: 450.0, canopy_height: 11.0, ..default() };
        let tree = |draw_distance| FoliageType { layer: "Wood".into(), draw_distance, ..default() };
        let mut def = TerrainDef { layers: vec![layer.clone()], foliage: vec![tree(60.0), tree(2200.0)], ..default() };
        assert_eq!(canopy_rise(&def, &layer), Vec3::new(11.0, 1540.0, 2200.0));
        assert_eq!(tallest_canopy(&def), 11.0);
        // Trees that are always drawn need nothing in their place.
        def.foliage.push(tree(0.0));
        assert_eq!(tallest_canopy(&def), 0.0);
        // Without trees, where the colour of the wood takes over.
        def.foliage.clear();
        assert_eq!(canopy_rise(&def, &layer).z, 450.0);
        // A layer that is not a wood stays on the ground.
        def.layers[0].canopy_distance = 0.0;
        assert_eq!(tallest_canopy(&def), 0.0);
    }
}

/// The ground is whole in every frame: what the camera is given to draw, frame by frame.
#[cfg(test)]
#[path = "tests/whole_ground.rs"]
mod whole_ground;
