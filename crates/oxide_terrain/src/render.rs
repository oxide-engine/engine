//! Il disegno del terreno: texture dei dati, materiale e chunk.
//!
//! Ogni chunk è un'entità con una griglia condivisa (una per livello di
//! dettaglio) e un numero ([`MeshTag`]) che dice allo shader quale pezzo della
//! heightmap disegnare. Le entità stanno fuori dalla gerarchia della scena:
//! l'editor non le mostra e i file di scena non le salvano.

use crate::core::data::TerrainData;
use crate::core::lod::{self, LODS};
use crate::core::{Rect, Scale};
use crate::store::{Terrain, TerrainState, Terrains, normalize};
use bevy::asset::{LoadState, RenderAssetUsages, embedded_asset, load_embedded_asset};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::ecs::entity::EntityHashMap;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, MeshTag, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, Origin3d, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TexelCopyBufferLayout,
    TexelCopyTextureInfo, TextureAspect, TextureDimension, TextureFormat, TextureUsages,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::tasks::ComputeTaskPool;
use half::f16;
use oxide_protocol::terrain::{CHUNK_QUADS, MAX_LAYERS};
use oxide_remote::EditorOnly;
use oxide_render::patina::surface_cache::PatinaInternal;
use oxide_render::settings::RenderInternal;
use std::sync::{Arc, Mutex, OnceLock};

/// Livelli di mip delle normali e dei pesi.
const MIPS: u32 = 5;
/// Lato dei riquadri con cui si caricano le texture.
const UPLOAD_TILE: u32 = 256;

static SHADER: OnceLock<Handle<Shader>> = OnceLock::new();

pub type TerrainMaterial = ExtendedMaterial<StandardMaterial, TerrainShader>;

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct LayerUniform {
    color: Vec4,
    params: Vec4,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, ShaderType)]
pub struct TerrainUniform {
    size: UVec2,
    origin: Vec2,
    spacing: f32,
    min_height: f32,
    height_step: f32,
    layer_count: u32,
    layers: [LayerUniform; MAX_LAYERS],
}

const LAYER_NORMAL: u32 = 1;
const LAYER_SURFACE: u32 = 2;
const LAYER_PACKED: u32 = 4;
const LAYER_TRIPLANAR: u32 = 8;
const LAYER_ALBEDO: u32 = 16;

/// L'estensione di `StandardMaterial` che disegna il terreno. I binding sono
/// quelli di `shaders/terrain.wesl`.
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
    #[texture(110)]
    albedo_0: Option<Handle<Image>>,
    #[texture(111)]
    albedo_1: Option<Handle<Image>>,
    #[texture(112)]
    albedo_2: Option<Handle<Image>>,
    #[texture(113)]
    albedo_3: Option<Handle<Image>>,
    #[texture(114)]
    albedo_4: Option<Handle<Image>>,
    #[texture(115)]
    albedo_5: Option<Handle<Image>>,
    #[texture(116)]
    albedo_6: Option<Handle<Image>>,
    #[texture(117)]
    albedo_7: Option<Handle<Image>>,
    #[texture(118)]
    normal_0: Option<Handle<Image>>,
    #[texture(119)]
    normal_1: Option<Handle<Image>>,
    #[texture(120)]
    normal_2: Option<Handle<Image>>,
    #[texture(121)]
    normal_3: Option<Handle<Image>>,
    #[texture(122)]
    normal_4: Option<Handle<Image>>,
    #[texture(123)]
    normal_5: Option<Handle<Image>>,
    #[texture(124)]
    normal_6: Option<Handle<Image>>,
    #[texture(125)]
    normal_7: Option<Handle<Image>>,
    #[texture(126)]
    surface_0: Option<Handle<Image>>,
    #[texture(127)]
    surface_1: Option<Handle<Image>>,
    #[texture(128)]
    surface_2: Option<Handle<Image>>,
    #[texture(129)]
    surface_3: Option<Handle<Image>>,
    #[texture(130)]
    surface_4: Option<Handle<Image>>,
    #[texture(131)]
    surface_5: Option<Handle<Image>>,
    #[texture(132)]
    surface_6: Option<Handle<Image>>,
    #[texture(133)]
    surface_7: Option<Handle<Image>>,
    /// Disegna una mesh normale (la controfigura per la GI) invece dei chunk.
    proxy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TerrainKey {
    proxy: bool,
}

impl From<&TerrainShader> for TerrainKey {
    fn from(shader: &TerrainShader) -> Self {
        Self { proxy: shader.proxy }
    }
}

impl MaterialExtension for TerrainShader {
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let Some(shader) = SHADER.get() else { return Ok(()) };
        let proxy = key.bind_group_data.proxy;
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader = shader.clone();
            if proxy {
                fragment.shader_defs.push("TERRAIN_PROXY".into());
            }
        }
        if !proxy {
            descriptor.vertex.shader = shader.clone();
            descriptor.vertex.buffers = vec![layout.0.get_layout(&[Mesh::ATTRIBUTE_UV_0.at_shader_location(0)])?];
        }
        Ok(())
    }
}

/// Un pezzo di texture da riscrivere.
struct Upload {
    image: AssetId<Image>,
    mip: u32,
    origin: UVec2,
    size: UVec2,
    bytes_per_row: u32,
    data: Vec<u8>,
}

/// Coda condivisa con il mondo di rendering.
#[derive(Resource, Clone, Default)]
struct TerrainUploads(Arc<Mutex<Vec<Upload>>>);

/// Ciò che la GPU tiene di un terreno.
pub struct TerrainGpu {
    generation: u64,
    heights: Handle<Image>,
    slopes: Handle<Image>,
    weights: [Handle<Image>; 2],
    pub material: Handle<TerrainMaterial>,
    /// La stessa superficie per mesh normali.
    pub proxy_material: Handle<TerrainMaterial>,
    /// Texture dei layer: percorso, handle, se è pronta.
    textures: Vec<(String, Handle<Image>)>,
    waiting: bool,
}

#[derive(Resource, Default)]
pub struct TerrainGpus {
    pub terrains: HashMap<String, TerrainGpu>,
    sampler: Handle<Image>,
    /// Griglie per livello di dettaglio.
    grids: Vec<Handle<Mesh>>,
}

/// Un chunk disegnato di un terreno.
#[derive(Component, Clone, Copy, Debug)]
pub struct TerrainChunk {
    /// L'entità con il componente [`Terrain`].
    pub terrain: Entity,
    pub coord: UVec2,
}

struct View {
    path: String,
    generation: u64,
    cast_shadows: bool,
    chunks: Vec<Entity>,
    lods: Vec<u8>,
}

/// I chunk di ogni terreno in scena.
#[derive(Resource, Default)]
pub(crate) struct Views(EntityHashMap<View>);

pub(crate) struct TerrainRenderPlugin;

impl Plugin for TerrainRenderPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/terrain.wesl");
        let shader = load_embedded_asset!(app.world().resource::<AssetServer>(), "shaders/terrain.wesl");
        let _ = SHADER.set(shader);
        let uploads = TerrainUploads::default();
        app.add_plugins(MaterialPlugin::<TerrainMaterial>::default())
            .insert_resource(uploads.clone())
            .init_resource::<TerrainGpus>()
            .init_resource::<Views>()
            .add_systems(Startup, create_grids)
            .add_systems(PostUpdate, (update_textures, update_materials, update_chunks).chain().in_set(TerrainSystems::Render));
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.insert_resource(uploads).add_systems(Render, write_uploads.in_set(RenderSystems::PrepareResources));
        }
    }
}

/// I passi del frame del terreno, in `PostUpdate`.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TerrainSystems {
    /// Raccoglie le modifiche del frame.
    Begin,
    /// Collider, vegetazione.
    Follow,
    /// Texture, materiali e chunk.
    Render,
}

fn create_grids(mut gpus: ResMut<TerrainGpus>, mut meshes: ResMut<Assets<Mesh>>, mut images: ResMut<Assets<Image>>) {
    gpus.grids = (0..LODS)
        .map(|lod| {
            let (uvs, indices) = lod::grid(lod);
            // Solo le UV: senza posizioni, picking, SDF e AABB automatici
            // ignorano queste mesh, che da sole non vogliono dire niente.
            meshes.add(
                Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
                    .with_inserted_indices(Indices::U16(indices)),
            )
        })
        .collect();
    gpus.sampler = images.add(sampler_image(ImageAddressMode::Repeat, 8));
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

/// Una texture vuota da riempire con gli [`Upload`].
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
    mut materials: ResMut<Assets<TerrainMaterial>>,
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
                // Lo stesso handle: le entità che lo usano restano valide.
                material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.material.clone()),
                proxy_material: old.as_ref().map_or_else(|| materials.reserve_handle(), |old| old.proxy_material.clone()),
                textures: old.map(|old| old.textures).unwrap_or_default(),
                waiting: true,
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
    // Le pendenze guardano i campioni accanto; i mip vogliono riquadri allineati.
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
                out
            });
        }
    })
    .into_iter()
    .flatten()
    .collect()
}

/// Un riquadro allineato e i suoi mip, ognuno la media di quattro texel.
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
        out.push(Upload { image, mip, origin: rect.min >> mip, size, bytes_per_row, data });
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

fn write_uploads(uploads: Res<TerrainUploads>, images: Res<RenderAssets<GpuImage>>, queue: Res<RenderQueue>) {
    let mut pending = uploads.0.lock().unwrap();
    if pending.is_empty() {
        return;
    }
    // La texture nasce al primo frame dopo l'immagine: fino ad allora si aspetta.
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
        false
    });
    // Un terreno tolto prima di essere disegnato non deve lasciare residui.
    if pending.len() > 100_000 {
        pending.clear();
    }
}

/// Uniform e texture dei layer. Una texture entra nel materiale quando è
/// caricata: finché manca (o se non esiste) resta il colore del layer.
fn update_materials(
    terrains: Res<Terrains>,
    server: Res<AssetServer>,
    mut gpus: ResMut<TerrainGpus>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
) {
    let gpus = &mut *gpus;
    let sampler = gpus.sampler.clone();
    for (path, gpu) in &mut gpus.terrains {
        let Some(state) = terrains.get(path) else { continue };
        let def = state.def();
        let changed = state.current.def || state.current.heights.is_some_and(|r| r == Rect::full(state.data().size));
        if !changed && !gpu.waiting {
            continue;
        }
        if changed || gpu.textures.is_empty() {
            let wanted = def.layers.iter().flat_map(|l| [&l.albedo, &l.normal, &l.surface]).filter(|p| !p.trim().is_empty());
            let mut textures: Vec<(String, Handle<Image>)> = Vec::new();
            for source in wanted {
                if !textures.iter().any(|(p, _)| p == source) {
                    let old = gpu.textures.iter().find(|(p, _)| p == source);
                    let handle = old.map_or_else(|| server.load(oxide_render::decals::content_texture_path(source)), |(_, h)| h.clone());
                    textures.push((source.clone(), handle));
                }
            }
            gpu.textures = textures;
        }
        let states: Vec<LoadState> = gpu.textures.iter().map(|(_, handle)| server.load_state(handle)).collect();
        let waiting = states.iter().any(|s| !matches!(s, LoadState::Loaded | LoadState::Failed(_)));
        // Mentre le texture arrivano il materiale si rifà una volta sola, alla fine.
        if waiting && !changed && materials.contains(&gpu.material) {
            continue;
        }
        gpu.waiting = waiting;
        let ready = |source: &String| {
            let i = gpu.textures.iter().position(|(p, _)| p == source)?;
            matches!(states[i], LoadState::Loaded).then(|| gpu.textures[i].1.clone())
        };
        let shader = shader(state, gpu, &sampler, ready);
        let base = StandardMaterial { perceptual_roughness: 1.0, ..default() };
        let proxy = TerrainShader { proxy: true, ..shader.clone() };
        // Le mesh della controfigura sono chiuse: si vedono anche da sotto.
        let _ = materials.insert(&gpu.proxy_material, TerrainMaterial { base: base.clone(), extension: proxy });
        let _ = materials.insert(&gpu.material, TerrainMaterial { base, extension: shader });
    }
}

fn shader(
    state: &TerrainState,
    gpu: &TerrainGpu,
    sampler: &Handle<Image>,
    ready: impl Fn(&String) -> Option<Handle<Image>>,
) -> TerrainShader {
    let (def, scale) = (state.def(), state.scale());
    let mut uniform = TerrainUniform {
        size: state.data().size,
        origin: scale.origin,
        spacing: scale.spacing,
        min_height: scale.min_height,
        height_step: scale.step,
        layer_count: def.layers.len() as u32,
        ..default()
    };
    let mut textures: [[Option<Handle<Image>>; MAX_LAYERS]; 3] = default();
    for (i, layer) in def.layers.iter().enumerate() {
        let mut flags = 0;
        for (slot, (source, flag)) in
            [(&layer.albedo, LAYER_ALBEDO), (&layer.normal, LAYER_NORMAL), (&layer.surface, LAYER_SURFACE)].into_iter().enumerate()
        {
            textures[slot][i] = ready(source);
            if textures[slot][i].is_some() {
                flags |= flag;
            }
        }
        if layer.packed {
            flags |= LAYER_PACKED;
        }
        if layer.triplanar {
            flags |= LAYER_TRIPLANAR;
        }
        uniform.layers[i] = LayerUniform {
            color: Vec3::from(layer.color).extend(layer.roughness),
            params: Vec4::new(1.0 / layer.tiling, layer.normal_strength, layer.metallic, flags as f32),
        };
    }
    let [albedo, normal, surface] = textures;
    let [albedo_0, albedo_1, albedo_2, albedo_3, albedo_4, albedo_5, albedo_6, albedo_7] = albedo;
    let [normal_0, normal_1, normal_2, normal_3, normal_4, normal_5, normal_6, normal_7] = normal;
    let [surface_0, surface_1, surface_2, surface_3, surface_4, surface_5, surface_6, surface_7] = surface;
    let [weights_a, weights_b] = gpu.weights.clone();
    TerrainShader {
        uniform,
        heights: gpu.heights.clone(),
        slopes: gpu.slopes.clone(),
        weights_a,
        weights_b,
        layer_sampler: sampler.clone(),
        albedo_0,
        albedo_1,
        albedo_2,
        albedo_3,
        albedo_4,
        albedo_5,
        albedo_6,
        albedo_7,
        normal_0,
        normal_1,
        normal_2,
        normal_3,
        normal_4,
        normal_5,
        normal_6,
        normal_7,
        surface_0,
        surface_1,
        surface_2,
        surface_3,
        surface_4,
        surface_5,
        surface_6,
        surface_7,
        proxy: false,
    }
}

/// Un punto di vista nello spazio di un terreno.
struct Eye {
    position: Vec3,
    /// Errore ammesso per metro di distanza, per un pixel.
    per_meter: f32,
    /// Errore ammesso comunque (camere ortografiche).
    fixed: f32,
}

type SceneCamera = (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>);

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn update_chunks(
    mut commands: Commands,
    terrains: Res<Terrains>,
    gpus: Res<TerrainGpus>,
    mut views: ResMut<Views>,
    scene: Query<(Entity, &Terrain, &GlobalTransform, &InheritedVisibility)>,
    cameras: Query<(&Camera, &Projection, &GlobalTransform), SceneCamera>,
    mut chunks: Query<(&mut Mesh3d, &mut MeshTag, &mut Aabb, &mut Transform, &mut Visibility), With<TerrainChunk>>,
    mut globals: Query<&mut GlobalTransform, (With<TerrainChunk>, Without<Terrain>, Without<Camera3d>)>,
) {
    // Chunk di terreni spariti o cambiati di griglia.
    views.0.retain(|entity, view| {
        let keep = scene.get(*entity).is_ok_and(|(_, terrain, _, _)| {
            let path = normalize(&terrain.asset);
            path == view.path
                && terrain.cast_shadows == view.cast_shadows
                && terrains.get(&path).is_some_and(|state| state.generation == view.generation)
        });
        if !keep {
            for &chunk in &view.chunks {
                commands.entity(chunk).try_despawn();
            }
        }
        keep
    });

    for (entity, terrain, transform, visible) in &scene {
        let path = normalize(&terrain.asset);
        let (Some(state), Some(gpu)) = (terrains.get(&path), gpus.terrains.get(&path)) else { continue };
        let grid = state.data().chunks();
        let visibility = if visible.get() { Visibility::Visible } else { Visibility::Hidden };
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
            (info, Vec3::new(low.x, info.min, low.y), Vec3::new(high.x, info.max, high.y))
        };
        let coords = (0..grid.y).flat_map(|y| (0..grid.x).map(move |x| UVec2::new(x, y)));
        let lods: Vec<u8> = coords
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
        let tag = |chunk: UVec2| {
            let at = |x: i32, y: i32| {
                let p = chunk.as_ivec2() + IVec2::new(x, y);
                let inside = p.cmpge(IVec2::ZERO).all() && p.cmplt(grid.as_ivec2()).all();
                if inside { lods[(p.y as u32 * grid.x + p.x as u32) as usize] as u32 } else { 0 }
            };
            chunk.x | chunk.y << 6 | at(0, 0) << 12 | at(-1, 0) << 15 | at(1, 0) << 18 | at(0, -1) << 21 | at(0, 1) << 24
        };
        let aabb = |chunk: UVec2| {
            let (_, min, max) = bounds(chunk);
            Aabb::from_min_max(min, max)
        };
        let local = transform.compute_transform();

        let Some(view) = views.0.get_mut(&entity) else {
            let spawned = coords
                .map(|chunk| {
                    let i = (chunk.y * grid.x + chunk.x) as usize;
                    let mut spawned = commands.spawn((
                        TerrainChunk { terrain: entity, coord: chunk },
                        EditorOnly,
                        Mesh3d(gpus.grids[lods[i] as usize].clone()),
                        MeshMaterial3d(gpu.material.clone()),
                        MeshTag::new(tag(chunk)),
                        aabb(chunk),
                        NoAutoAabb,
                        local,
                        *transform,
                        visibility,
                    ));
                    if !terrain.cast_shadows {
                        spawned.insert(NotShadowCaster);
                    }
                    spawned.id()
                })
                .collect();
            let view = View { path, generation: state.generation, cast_shadows: terrain.cast_shadows, chunks: spawned, lods };
            views.0.insert(entity, view);
            continue;
        };
        for (i, chunk) in coords.enumerate() {
            let Ok((mut mesh, mut current, mut bounds, mut place, mut shown)) = chunks.get_mut(view.chunks[i]) else { continue };
            if view.lods[i] != lods[i] {
                mesh.0 = gpus.grids[lods[i] as usize].clone();
            }
            current.set_if_neq(MeshTag::new(tag(chunk)));
            shown.set_if_neq(visibility);
            if state.current.heights.is_some() {
                bounds.set_if_neq(aabb(chunk));
            }
            if place.set_if_neq(local)
                && let Ok(mut global) = globals.get_mut(view.chunks[i])
            {
                *global = *transform;
            }
        }
        view.lods = lods;
    }
}
