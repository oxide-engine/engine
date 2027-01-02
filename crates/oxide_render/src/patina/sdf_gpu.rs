//! Distance field in the render world: atlas of the SDF mesh bricks, objects,
//! clipmap global SDF composed on the GPU and cull grid per view.
//!
//! Simplifications with respect to the specification (ch. 05 §3), noted in `docs/patina.md`:
//! - dense global SDF clipmaps (not paged), recomposed entirely when
//!   the camera moves by 1/8 of the extent or the scene changes, one per frame;
//! - objects, cards and grids are written again only where something changes (`lists`);
//! - cull grid built on the CPU by projecting the spheres of the objects, without the
//!   test against the depth hierarchy.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use bevy::asset::AssetId;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Camera3d;
use bevy::pbr::generate::RenderEnvironmentMap;
use bevy::pbr::{MeshPipelineKey, ViewKeyCache};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bevy::core_pipeline::schedule::camera_driver;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::camera::ExtractedCamera;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d, texture_3d, texture_cube, texture_storage_3d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderAdapter, RenderContext, RenderDevice, RenderGraph, RenderGraphSystems, RenderQueue};
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::core::mesh_sdf::{BRICK_SIZE, MeshSdf};
use super::core::units;
use super::lists::{CardTiles, Changes, ListedMesh, ObjectGrid, SceneLists, joined, update_grids};
use super::scene::{Place, SdfSceneSnapshot};
use super::settings::Patina;
use super::surface_cache::SurfaceCacheSnapshot;
use super::surface_cache_gpu::{LightingBinding, SurfaceCacheGpu};

/// Bricks of the atlas per axis (8 samples per side each): 512×512×256 R8 texels.
const ATLAS_BRICKS: [u32; 2] = [64, 64];
/// Voxels per side of each global SDF clipmap.
pub const GLOBAL_RESOLUTION: u32 = 192;
/// Global SDF clipmaps: half-extent 25, 50, 100, 200 m.
pub const GLOBAL_CLIPMAPS: usize = 4;
/// Cells per side of the object grid used to compose a clipmap.
pub(super) const COMPOSE_CELLS: u32 = 16;
/// Slabs a clipmap composition is divided into: one per frame.
const COMPOSE_SLABS: u32 = 8;
/// Side of the cull grid tiles, in pixels (`gi.DiffuseIndirect.CullGridPixelSize`).
pub const CULL_TILE: u32 = 64;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct GpuAsset {
    pub volume_min_voxel: [f32; 4],
    pub bricks_offset: [u32; 4],
    pub misc: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuGlobalInfo {
    clipmaps: [[f32; 4]; GLOBAL_CLIPMAPS],
    /// x: resolution; y: number of clipmaps; z: mask of the valid clipmaps.
    params: [f32; 4],
}

/// `SkyInfo` in `sdf_scene.wesl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuSkyInfo {
    /// Rotation of the environment map, world to cubemap (quaternion).
    rotation: [f32; 4],
    /// The ambient light (`PatinaLights::sky`).
    ambient: [f32; 4],
    /// x: intensity of the environment map (0: none); y: pre-exposure of the cache;
    /// z: `PatinaSettings::crown_openness`.
    values: [f32; 4],
}

/// The environment map that is the sky of Patina's scene. The scene and its caches are one
/// for all the views, so it is the map of one of them: a view that draws now, with Patina,
/// that Bevy would light with an environment map (its key says so: the component of a map
/// that was turned off stays on the view).
pub(super) type SkyViews<'w, 's> = Query<'w, 's, (&'static ExtractedView, &'static RenderEnvironmentMap), (With<Patina>, With<ExtractedCamera>)>;

pub(super) fn scene_sky<'a>(views: &'a SkyViews, keys: &ViewKeyCache) -> Option<&'a RenderEnvironmentMap> {
    views
        .iter()
        .filter(|(view, _)| keys.get(&view.retained_view_entity).is_some_and(|key| key.contains(MeshPipelineKey::ENVIRONMENT_MAP)))
        .min_by_key(|(view, _)| view.retained_view_entity.main_entity.id())
        .map(|(_, environment)| environment)
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuComposeParams {
    /// xyz: centre; w: half-extent.
    clipmap: [f32; 4],
    /// x: index of the clipmap; y: resolution; z: cells per side.
    info: [u32; 4],
}

/// A mesh on the GPU: an asset (and its bricks) per chunk.
struct GpuMesh {
    /// The field it was loaded from: the same mesh may come back with another detail.
    data: Arc<super::sdf::MeshData>,
    /// The asset of each chunk, and its bricks.
    assets: Vec<u32>,
    bricks: Vec<Vec<u32>>,
    /// All its bricks are in the atlas: before that no object shows it.
    whole: bool,
}

/// A mesh whose bricks are on their way to the atlas: the next one to copy.
struct LoadingMesh {
    mesh: AssetId<Mesh>,
    data: Arc<super::sdf::MeshData>,
    chunk: usize,
    brick: usize,
}

struct Clipmap {
    /// Of what is in the texture, or on its way there.
    center: Vec3,
    half_extent: f32,
    /// The texture can be read: it is that of `center`, at most with something where it was a
    /// few frames ago.
    valid: bool,
    /// Something in it changed, or the camera is too far from the centre.
    dirty: bool,
    last_update: u64,
}

#[derive(Resource)]
pub struct SdfGpu {
    /// Layers of [`ATLAS_BRICKS`] that the atlas has.
    atlas_layers: u32,
    pub scene_layout: BindGroupLayoutDescriptor,
    pub global_layout: BindGroupLayoutDescriptor,
    pub cull_layout: BindGroupLayoutDescriptor,
    compose_layout: BindGroupLayoutDescriptor,
    compose_pipeline: CachedComputePipelineId,
    sampler: Sampler,
    /// Real atlas, created at the first mesh (before that there is a 1×1×1 placeholder).
    atlas: Option<(Texture, TextureView)>,
    dummy_3d: TextureView,
    free_bricks: Vec<u32>,
    next_brick: u32,
    meshes: HashMap<AssetId<Mesh>, GpuMesh>,
    loading: VecDeque<LoadingMesh>,
    /// Meshes that are whole now, or went away: their objects do not say so yet.
    unlisted: HashSet<AssetId<Mesh>>,
    /// Of those, the ones that went away in this frame: their bricks go to others at once.
    gone: HashSet<AssetId<Mesh>>,
    assets: Vec<GpuAsset>,
    free_assets: Vec<u32>,
    indirection: Vec<u32>,
    /// Stretches of `indirection` left by the meshes that went away: offsets, by length.
    free_stretches: HashMap<u32, Vec<u32>>,
    /// What changed in `indirection` since it was sent to the graphics card.
    indirection_changed: Option<Range<usize>>,
    assets_buffer: Buffer,
    indirection_buffer: Buffer,
    objects_buffer: Buffer,
    cards_buffer: Buffer,
    lists: SceneLists,
    /// Places that changed, for the next frames.
    late: Vec<usize>,
    surface_revision: u64,
    /// The scene bind group uses the real atlases of the surface cache.
    scene_has_atlases: bool,
    library_revision: u64,
    scene_revision: u64,
    pub global_format: TextureFormat,
    global: Option<(Texture, TextureView, TextureView)>,
    clipmaps: Vec<Clipmap>,
    global_info: Buffer,
    frame: u64,
    /// Clipmap to compose in this frame.
    pending_compose: Option<usize>,
    compose_params: Buffer,
    /// Clipmap being composed and next slab (the composition is spread over
    /// `COMPOSE_SLABS` frames).
    composing: Option<(usize, u32)>,
    pub scene_bind_group: Option<BindGroup>,
    /// Variants of the scene group for the passes that write light.
    pub scene_bind_group_no_lighting: Option<BindGroup>,
    pub scene_bind_group_final_only: Option<BindGroup>,
    pub global_bind_group: Option<BindGroup>,
    /// The sky of the scene, in the global bind group: its sampler, the black map that stands
    /// in when no view has an environment map, its parameters and the map bound now.
    sky_sampler: Sampler,
    no_sky: TextureView,
    sky_info: Buffer,
    sky_map: Option<TextureViewId>,
    /// Object grid of each clipmap.
    grids: Vec<ObjectGrid>,
    grid_cells_buffer: Buffer,
    grid_objects_buffer: Buffer,
    /// 8×8 tiles of the captured cards: 24 bits of card index, 4+4 of tile.
    tiles: CardTiles,
    /// The composition bind group changes with the clipmap.
    compose_bind_group: Option<BindGroup>,
    /// Statistics for the log and the documentation.
    pub brick_count: u32,
}

/// Cull grid of a view, with its buffers: they are kept from one frame to the next.
#[derive(Component)]
pub struct SdfCullGrid {
    info: Buffer,
    cells: Buffer,
    objects: Buffer,
    pub bind_group: BindGroup,
}

pub(super) fn build(app: &mut App) {
    bevy::shader::load_shader_library!(app, "shaders/sdf_scene.wesl");
    embedded_asset!(app, "shaders/global_sdf_compose.wesl");
    app.add_plugins(ExtractResourcePlugin::<SdfSceneSnapshot>::default());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(RenderStartup, init_sdf_gpu).add_systems(
        Render,
        (
            // Each beside a chain of Bevy's that is longer. Outside of these sets nothing
            // waited for them and everything did: between two sets the commands are applied,
            // and for that no other system can be running.
            prepare_sdf_scene.in_set(RenderSystems::PrepareResources),
            prepare_cull_grids.in_set(RenderSystems::PrepareBindGroups),
            prepare_sdf_bind_groups.in_set(RenderSystems::PrepareBindGroups),
        ),
    );
    // With the commands of the frame: a submission of its own cost more than the work.
    render_app.add_systems(RenderGraph, compose_global_sdf.in_set(RenderGraphSystems::Render).before(camera_driver));
}

fn storage_buffer(device: &RenderDevice, label: &'static str, size: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Writes `data` into the buffer, recreating it (larger) if it does not fit.
fn upload(device: &RenderDevice, queue: &RenderQueue, buffer: &mut Buffer, label: &'static str, data: &[u8]) -> bool {
    let mut recreated = false;
    if data.len() as u64 > buffer.size() {
        *buffer = storage_buffer(device, label, (data.len() as u64).next_power_of_two());
        recreated = true;
    }
    if !data.is_empty() {
        queue.write_buffer(buffer, 0, data);
    }
    recreated
}

/// Sends some ranges of `data`, or all of it when the buffer must grow: whether it is another one.
fn upload_parts<T: Pod>(device: &RenderDevice, queue: &RenderQueue, buffer: &mut Buffer, label: &'static str, data: &[T], parts: &[Range<u32>]) -> bool {
    if size_of_val(data) as u64 > buffer.size() {
        return upload(device, queue, buffer, label, bytemuck::cast_slice(data));
    }
    // A copy costs more than sixteen kilobytes that did not change.
    for part in joined(parts.to_vec(), (16_384 / size_of::<T>()) as u32) {
        let first = u64::from(part.start) * size_of::<T>() as u64;
        queue.write_buffer(buffer, first, bytemuck::cast_slice(&data[part.start as usize..part.end as usize]));
    }
    false
}

pub(super) fn init_sdf_gpu(
    mut commands: Commands,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    adapter: Res<RenderAdapter>,
    asset_server: Res<AssetServer>,
    pipeline_cache: Res<PipelineCache>,
) {
    let global_format = if adapter
        .get_texture_format_features(TextureFormat::R16Float)
        .allowed_usages
        .contains(TextureUsages::STORAGE_BINDING)
    {
        TextureFormat::R16Float
    } else {
        // Guaranteed and filterable storage format.
        TextureFormat::Rgba16Float
    };
    let scene_layout = BindGroupLayoutDescriptor::new(
        "patina_sdf_scene_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE | ShaderStages::FRAGMENT,
            (
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                // Surface cache: cards, albedo, normal, emissive, depth.
                storage_buffer_read_only_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                // Surface cache light: direct, indirect (rgb9e5), final.
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Uint),
                texture_2d(TextureSampleType::Float { filterable: false }),
            ),
        ),
    );
    let global_layout = BindGroupLayoutDescriptor::new(
        "patina_global_sdf_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE | ShaderStages::FRAGMENT,
            (
                texture_3d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, None),
                // Object grid per clipmap (to find the object at a hit).
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                // The sky a ray reaches when nothing stops it (`sky_light` in `sdf_scene.wesl`).
                texture_cube(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, None),
            ),
        ),
    );
    let sky_sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("patina_sky_sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..default()
    });
    let no_sky = device
        .create_texture_with_data(
            &queue,
            &TextureDescriptor {
                label: Some("patina_no_sky"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            TextureDataOrder::default(),
            &[0; 8 * 6],
        )
        .create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    let sky_info = device.create_buffer(&BufferDescriptor {
        label: Some("patina_sky_info"),
        size: size_of::<GpuSkyInfo>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let cull_layout = BindGroupLayoutDescriptor::new(
        "patina_sdf_cull_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE | ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
            ),
        ),
    );
    let compose_layout = BindGroupLayoutDescriptor::new(
        "patina_global_sdf_compose_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_storage_3d(global_format, StorageTextureAccess::WriteOnly),
                uniform_buffer_sized(false, None),
                storage_buffer_read_only_sized(false, None),
                storage_buffer_read_only_sized(false, None),
            ),
        ),
    );
    let compose_pipeline = pipeline_cache.queue_compute_pipeline(ComputePipelineDescriptor {
        label: Some("patina_global_sdf_compose".into()),
        layout: vec![compose_layout.clone(), scene_layout.clone()],
        shader: load_embedded_asset!(asset_server.as_ref(), "shaders/global_sdf_compose.wesl"),
        shader_defs: if global_format == TextureFormat::R16Float { vec!["GLOBAL_R16F".into()] } else { vec![] },
        ..default()
    });
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("patina_sdf_sampler"),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        address_mode_w: AddressMode::ClampToEdge,
        ..default()
    });
    let dummy = device.create_texture_with_data(
        &queue,
        &TextureDescriptor {
            label: Some("patina_sdf_dummy"),
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        TextureDataOrder::default(),
        &[255],
    );
    let global_info = device.create_buffer(&BufferDescriptor {
        label: Some("patina_global_sdf_info"),
        size: std::mem::size_of::<GpuGlobalInfo>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&global_info, 0, bytemuck::bytes_of(&GpuGlobalInfo::zeroed()));
    let clipmaps = (0..GLOBAL_CLIPMAPS)
        .map(|i| Clipmap {
            center: Vec3::splat(f32::MAX),
            half_extent: units::GLOBAL_SDF_CLIPMAP_EXTENT * (1 << i) as f32,
            valid: false,
            dirty: true,
            last_update: 0,
        })
        .collect();
    commands.insert_resource(SdfGpu {
        scene_layout,
        global_layout,
        cull_layout,
        compose_layout,
        compose_pipeline,
        sampler,
        atlas: None,
        dummy_3d: dummy.create_view(&TextureViewDescriptor::default()),
        free_bricks: Vec::new(),
        next_brick: 0,
        meshes: HashMap::default(),
        loading: VecDeque::new(),
        unlisted: HashSet::default(),
        gone: HashSet::default(),
        assets: Vec::new(),
        free_assets: Vec::new(),
        indirection: Vec::new(),
        free_stretches: HashMap::default(),
        indirection_changed: None,
        assets_buffer: storage_buffer(&device, "patina_sdf_assets", 1024),
        indirection_buffer: storage_buffer(&device, "patina_sdf_indirection", 1024),
        objects_buffer: storage_buffer(&device, "patina_sdf_objects", 1024),
        cards_buffer: storage_buffer(&device, "patina_surface_cache_cards", 1024),
        lists: SceneLists::default(),
        late: Vec::new(),
        surface_revision: 0,
        scene_has_atlases: false,
        library_revision: 0,
        scene_revision: 0,
        atlas_layers: 0,
        global_format,
        global: None,
        clipmaps,
        global_info,
        frame: 0,
        pending_compose: None,
        compose_params: device.create_buffer(&BufferDescriptor {
            label: Some("patina_compose_params"),
            size: size_of::<GpuComposeParams>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }),
        composing: None,
        scene_bind_group: None,
        scene_bind_group_no_lighting: None,
        scene_bind_group_final_only: None,
        global_bind_group: None,
        sky_sampler,
        no_sky,
        sky_info,
        sky_map: None,
        grids: vec![ObjectGrid::default(); GLOBAL_CLIPMAPS],
        grid_cells_buffer: storage_buffer(&device, "patina_global_sdf_grid_cells", 1024),
        grid_objects_buffer: storage_buffer(&device, "patina_global_sdf_grid_objects", 1024),
        tiles: CardTiles::default(),
        compose_bind_group: None,
        brick_count: 0,
    });
}

impl SdfGpu {
    fn ensure_atlas(&mut self, device: &RenderDevice) {
        if self.atlas.is_some() {
            return;
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("patina_sdf_atlas"),
            size: Extent3d {
                width: ATLAS_BRICKS[0] * BRICK_SIZE,
                height: ATLAS_BRICKS[1] * BRICK_SIZE,
                depth_or_array_layers: self.atlas_layers * BRICK_SIZE,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        self.atlas = Some((texture, view));
        self.scene_bind_group = None;
    }

    fn ensure_global(&mut self, device: &RenderDevice) {
        if self.global.is_some() {
            return;
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("patina_global_sdf"),
            size: Extent3d {
                width: GLOBAL_RESOLUTION,
                height: GLOBAL_RESOLUTION,
                depth_or_array_layers: GLOBAL_RESOLUTION * GLOBAL_CLIPMAPS as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D3,
            format: self.global_format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let sampled = texture.create_view(&TextureViewDescriptor::default());
        let storage = texture.create_view(&TextureViewDescriptor::default());
        self.global = Some((texture, sampled, storage));
        self.global_bind_group = None;
    }

    fn atlas_capacity(&self) -> u32 {
        ATLAS_BRICKS[0] * ATLAS_BRICKS[1] * self.atlas_layers
    }

    fn free_brick_count(&self) -> usize {
        self.free_bricks.len() + (self.atlas_capacity() - self.next_brick) as usize
    }

    fn allocate_brick(&mut self) -> Option<u32> {
        if let Some(slot) = self.free_bricks.pop() {
            return Some(slot);
        }
        (self.next_brick < self.atlas_capacity()).then(|| {
            self.next_brick += 1;
            self.next_brick - 1
        })
    }

    /// Finds a place for a mesh; its bricks go there with [`Self::load_bricks`].
    fn add_mesh(&mut self, id: AssetId<Mesh>, data: &Arc<super::sdf::MeshData>) {
        let (mut assets, mut bricks) = (Vec::with_capacity(data.chunks.len()), Vec::with_capacity(data.chunks.len()));
        for chunk in &data.chunks {
            match self.add_chunk(&chunk.sdf) {
                Some((asset, slots)) => {
                    assets.push(asset);
                    bricks.push(slots);
                }
                None => {
                    self.remove_chunks(assets, bricks);
                    return;
                }
            }
        }
        self.meshes.insert(id, GpuMesh { data: data.clone(), assets, bricks, whole: false });
        self.loading.push_back(LoadingMesh { mesh: id, data: data.clone(), chunk: 0, brick: 0 });
    }

    /// The place of the distance field of a chunk: (asset, bricks).
    fn add_chunk(&mut self, sdf: &MeshSdf) -> Option<(u32, Vec<u32>)> {
        let count = sdf.brick_count();
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            match self.allocate_brick() {
                Some(slot) => slots.push(slot),
                None => {
                    self.free_bricks.extend(slots);
                    return None;
                }
            }
        }
        // The places others left come in any order: bricks side by side are one copy.
        slots.sort_unstable();
        // A mesh that comes back finds the stretch it left: a long journey does not
        // make the table grow for ever.
        let length = stretch_of(sdf.bricks) as usize;
        let offset = match self.free_stretches.get_mut(&(length as u32)).and_then(Vec::pop) {
            Some(offset) => offset,
            None => {
                self.indirection.resize(self.indirection.len() + length, u32::MAX);
                (self.indirection.len() - length) as u32
            }
        };
        let stretch = offset as usize..offset as usize + length;
        for (entry, &local) in self.indirection[stretch.clone()].iter_mut().zip(&sdf.indirection) {
            *entry = if local == u32::MAX { u32::MAX } else { slots[local as usize] };
        }
        for (entry, four) in self.indirection[stretch.start + sdf.indirection.len()..stretch.end].iter_mut().zip(sdf.wide.chunks(4)) {
            *entry = four.iter().rev().fold(0, |word, &byte| word << 8 | u32::from(byte));
        }
        self.indirection_changed = Some(match self.indirection_changed.take() {
            Some(changed) => changed.start.min(stretch.start)..changed.end.max(stretch.end),
            None => stretch,
        });
        let gpu = GpuAsset {
            volume_min_voxel: [sdf.volume_min[0], sdf.volume_min[1], sdf.volume_min[2], sdf.voxel_size],
            bricks_offset: [sdf.bricks[0], sdf.bricks[1], sdf.bricks[2], offset],
            misc: [sdf.band(), sdf.surface_max[0], sdf.surface_max[1], sdf.surface_max[2]],
        };
        let asset = match self.free_assets.pop() {
            Some(index) => {
                self.assets[index as usize] = gpu;
                index
            }
            None => {
                self.assets.push(gpu);
                self.assets.len() as u32 - 1
            }
        };
        self.brick_count += count as u32;
        Some((asset, slots))
    }

    /// Copies bricks into the atlas, as many as a frame can take. The meshes that are whole now
    /// are to be listed.
    fn load_bricks(&mut self, queue: &RenderQueue) {
        let Some((atlas, _)) = &self.atlas else { return };
        let mut left = BRICKS_PER_FRAME;
        while left > 0
            && let Some(next) = self.loading.front_mut()
        {
            let Some(mesh) = self.meshes.get_mut(&next.mesh) else {
                self.loading.pop_front();
                continue;
            };
            let Some(slots) = mesh.bricks.get(next.chunk) else {
                mesh.whole = true;
                self.unlisted.insert(next.mesh);
                self.loading.pop_front();
                continue;
            };
            let run = side_by_side(&slots[next.brick..]).min(left);
            if run == 0 {
                (next.chunk, next.brick) = (next.chunk + 1, 0);
                continue;
            }
            upload_bricks(queue, atlas, slots[next.brick], &next.data.chunks[next.chunk].sdf.brick_data, next.brick..next.brick + run);
            next.brick += run;
            left = left.saturating_sub(run + BRICKS_PER_COPY);
        }
    }

    fn remove_mesh(&mut self, id: AssetId<Mesh>) {
        self.unlisted.insert(id);
        self.gone.insert(id);
        self.loading.retain(|loading| loading.mesh != id);
        if let Some(mesh) = self.meshes.remove(&id) {
            self.remove_chunks(mesh.assets, mesh.bricks);
        }
    }

    fn remove_chunks(&mut self, assets: Vec<u32>, bricks: Vec<Vec<u32>>) {
        for (asset, bricks) in assets.into_iter().zip(bricks) {
            self.brick_count -= bricks.len() as u32;
            self.free_bricks.extend(bricks);
            self.free_assets.push(asset);
            let [x, y, z, offset] = self.assets[asset as usize].bricks_offset;
            self.free_stretches.entry(stretch_of([x, y, z])).or_default().push(offset);
        }
    }

    /// Sends the part of the indirection that changed.
    fn send_indirection(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        let Some(changed) = self.indirection_changed.take() else { return };
        if (self.indirection.len() * 4) as u64 > self.indirection_buffer.size() {
            let all = bytemuck::cast_slice(&self.indirection);
            upload(device, queue, &mut self.indirection_buffer, "patina_sdf_indirection", all);
            self.scene_bind_group = None;
        } else {
            let bytes = bytemuck::cast_slice(&self.indirection[changed.clone()]);
            queue.write_buffer(&self.indirection_buffer, (changed.start * 4) as u64, bytes);
        }
    }
}

/// How many words of `indirection` a field with these bricks has: where each of them is, and then
/// its wide field, four samples a word.
fn stretch_of(bricks: [u32; 3]) -> u32 {
    bricks.iter().product::<u32>() + MeshSdf::wide_words(bricks)
}

/// Bricks loaded into the atlas per frame (2 MB): the library that arrives all at once
/// from the disk cache, and the shapes a journey meets, are spread over several frames.
/// Thirty-two megabytes in one frame held the picture for thirty milliseconds.
const BRICKS_PER_FRAME: usize = 4_096;
/// What a copy costs by itself, in bricks: where the atlas is in pieces, fewer fit in a frame.
const BRICKS_PER_COPY: usize = 32;
/// While meshes keep arriving, frames between two lists of the objects.
const FRAMES_PER_LIST: u64 = 16;
/// Places written in a frame, at most: a city that comes, or its last shape, is spread over some.
const PLACES_PER_FRAME: usize = 2000;

/// The places to write in this frame, and those that wait for the next ones: `at_once` all of
/// them, then the ones that wait already, then those that changed now.
fn in_turn(at_once: Vec<usize>, late: Vec<usize>, now: Vec<usize>, most: usize) -> (Vec<usize>, Vec<usize>) {
    let count = at_once.len().max(most);
    let mut seen = HashSet::new();
    let mut places: Vec<usize> = at_once.into_iter().chain(late).chain(now).filter(|place| seen.insert(*place)).collect();
    let late = places.split_off(count.min(places.len()));
    (places, late)
}

/// How many bricks, from the first, have places one after the other in a row of the atlas.
/// They are a single copy: one `write_texture` per brick (512 bytes) with Sponza meant
/// tens of thousands of copies in a frame; with the validation layer of debug builds the
/// frame lasted minutes.
fn side_by_side(slots: &[u32]) -> usize {
    let Some(&first) = slots.first() else { return 0 };
    let row = first / ATLAS_BRICKS[0];
    slots.iter().zip(first..).take_while(|&(&slot, place)| slot == place && slot / ATLAS_BRICKS[0] == row).count()
}

/// Copies some bricks of `data` into the atlas, side by side from the place `slot`.
fn upload_bricks(queue: &RenderQueue, atlas: &Texture, slot: u32, data: &[u8], bricks: Range<usize>) {
    const BRICK_BYTES: usize = (BRICK_SIZE * BRICK_SIZE * BRICK_SIZE) as usize;
    let side = BRICK_SIZE as usize;
    let run = bricks.len();
    // From [brick][z][y][x] to [z][y][brick][x].
    let mut packed = vec![0u8; run * BRICK_BYTES];
    for (b, brick) in data[bricks.start * BRICK_BYTES..bricks.end * BRICK_BYTES].chunks_exact(BRICK_BYTES).enumerate() {
        for (line, texels) in brick.chunks_exact(side).enumerate() {
            let target = line * side * run + b * side;
            packed[target..target + side].copy_from_slice(texels);
        }
    }
    let origin = Origin3d {
        x: (slot % ATLAS_BRICKS[0]) * BRICK_SIZE,
        y: ((slot / ATLAS_BRICKS[0]) % ATLAS_BRICKS[1]) * BRICK_SIZE,
        z: (slot / (ATLAS_BRICKS[0] * ATLAS_BRICKS[1])) * BRICK_SIZE,
    };
    queue.write_texture(
        TexelCopyTextureInfo { texture: atlas, mip_level: 0, origin, aspect: TextureAspect::All },
        &packed,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(run as u32 * BRICK_SIZE),
            rows_per_image: Some(BRICK_SIZE),
        },
        Extent3d { width: run as u32 * BRICK_SIZE, height: BRICK_SIZE, depth_or_array_layers: BRICK_SIZE },
    );
}

/// The bytes of the cells of a grid in the buffer of all of them.
const GRID_BYTES: u64 = (COMPOSE_CELLS * COMPOSE_CELLS * COMPOSE_CELLS) as u64 * 8;

/// The clipmap to compose now: of those that need it, the one done longest ago. It goes where
/// the camera is only here, so until then what it shows and where it says to be agree.
///
/// Where it stays in its place it can be read while it is composed: in a level where someone
/// always walks the nearest one is always being composed.
fn next_clipmap(clipmaps: &mut [Clipmap], camera: Vec3, frame: u64) -> Option<usize> {
    // They recentre when the camera leaves the centre by 1/8 of the extent, snapped to a
    // grid of 1/16.
    let left = |clipmap: &Clipmap| (camera - clipmap.center).abs().max_element() > clipmap.half_extent / 8.0;
    let next = (0..clipmaps.len()).filter(|&index| clipmaps[index].dirty || left(&clipmaps[index])).min_by_key(|&index| clipmaps[index].last_update)?;
    let clipmap = &mut clipmaps[next];
    if left(clipmap) {
        let snap = clipmap.half_extent * 2.0 / COMPOSE_CELLS as f32;
        clipmap.center = (camera / snap).round() * snap;
        clipmap.valid = false;
    }
    clipmap.dirty = false;
    clipmap.last_update = frame;
    Some(next)
}

impl SdfGpu {
    /// Brings the lists to what the scene is now, looking only at what changed: `reshaped` are
    /// the meshes that came in the atlas or left it.
    fn list_objects(&mut self, snapshot: &SdfSceneSnapshot, surface: Option<&SurfaceCacheSnapshot>, reshaped: &HashSet<AssetId<Mesh>>) -> Changes {
        let surface_revision = surface.map_or(0, |surface| surface.revision);
        if reshaped.is_empty() && self.late.is_empty() && self.scene_revision == snapshot.revision && self.surface_revision == surface_revision {
            return Changes::default();
        }
        let _span = info_span!("patina_list_objects").entered();
        let captured = surface.into_iter().flat_map(|surface| surface.changed_since(self.surface_revision));
        let moved = snapshot.changed_since(self.scene_revision).map(|(place, _)| place);
        let mut places: Vec<usize> = moved.chain(captured.filter_map(|entity| self.lists.place_of(entity))).collect();
        if !reshaped.is_empty() {
            let has = |place: &Place| place.instance.is_some_and(|instance| reshaped.contains(&instance.mesh));
            places.extend(snapshot.places.iter().enumerate().filter(|(_, place)| has(place)).map(|(index, _)| index));
        }
        // Those that are left first: what comes finds their room.
        places.sort_unstable_by_key(|&place| (snapshot.places[place].instance.is_some(), place));
        // Who still looks at bricks that somebody else has now does not wait.
        let gone = std::mem::take(&mut self.gone);
        let at_once = if gone.is_empty() { Vec::new() } else { self.lists.places_with(&gone).collect() };
        let (places, late) = in_turn(at_once, std::mem::take(&mut self.late), places, PLACES_PER_FRAME);
        self.late = late;
        (self.scene_revision, self.surface_revision) = (snapshot.revision, surface_revision);
        self.write_places(snapshot, surface, &places);
        self.lists.pack_cards();
        let mut changes = self.lists.take_changes();
        if self.lists.is_wasteful() {
            // The global field learns here also of those that wait.
            let late = std::mem::take(&mut self.late);
            self.write_places(snapshot, surface, &late);
            changes.boxes.extend(self.lists.take_changes().boxes);
            self.lists = SceneLists::default();
            self.write_places(snapshot, surface, &(0..snapshot.places.len()).collect::<Vec<_>>());
            // The same objects under other numbers: the global field stays as it is. The changes
            // say that the lists are others, also when nothing is left to write.
            changes = Changes { boxes: changes.boxes, ..self.lists.take_changes() };
        }
        changes
    }

    /// The 8×8 tiles of the captured cards, those of the coarse ones at the end: 22 bits of card
    /// index, 4+4 of tile, and one that says if the card is coarse.
    pub fn tiles(&self) -> &[u32] {
        &self.tiles.list
    }

    /// How many of [`Self::tiles`] are not of coarse cards.
    pub fn near_tiles(&self) -> usize {
        self.tiles.near
    }

    /// Changes when [`Self::tiles`] does.
    pub fn tiles_revision(&self) -> u64 {
        self.tiles.revision
    }

    /// Where a tile of [`Self::tiles`] is in the atlas, in tiles from its corner.
    pub fn atlas_tile(&self, tile: u32) -> [u32; 2] {
        self.lists.atlas_tile(tile)
    }

    /// Whose card a tile of [`Self::tiles`] is of: the same as long as its entity is there.
    pub fn tile_owner(&self, tile: u32) -> u32 {
        self.lists.tile_owner(tile)
    }

    fn write_places(&mut self, snapshot: &SdfSceneSnapshot, surface: Option<&SurfaceCacheSnapshot>, places: &[usize]) {
        for &place in places {
            let now = snapshot.places[place].instance.as_ref().and_then(|instance| {
                let mesh = self.meshes.get(&instance.mesh).filter(|mesh| mesh.whole)?;
                let cards = surface.and_then(|surface| surface.cards.get(&instance.entity)).map(|cards| &cards.states[..]);
                Some((instance, ListedMesh { data: &mesh.data, assets: &mesh.assets }, cards))
            });
            self.lists.set(place, now, &self.assets);
        }
    }

    /// Sends the parts of the lists that changed, and brings what is made from them along.
    fn send_lists(&mut self, device: &RenderDevice, queue: &RenderQueue, changes: &Changes) {
        let objects = upload_parts(device, queue, &mut self.objects_buffer, "patina_sdf_objects", &self.lists.objects, &changes.objects);
        let cards = upload_parts(device, queue, &mut self.cards_buffer, "patina_surface_cache_cards", &self.lists.cards, &changes.cards);
        if objects || cards {
            self.scene_bind_group = None;
        }
        self.tiles.follow(&self.lists, changes);
        if changes.again {
            self.grids.fill(ObjectGrid::default());
        }
    }
}

fn prepare_sdf_scene(
    mut gpu: ResMut<SdfGpu>,
    snapshot: Option<Res<SdfSceneSnapshot>>,
    surface: Option<Res<SurfaceCacheSnapshot>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<&ExtractedView, (With<Patina>, With<Camera3d>)>,
) {
    let Some(snapshot) = snapshot else { return };
    gpu.frame += 1;
    gpu.pending_compose = None;
    if !snapshot.active {
        return;
    }
    let gpu = gpu.as_mut();
    if gpu.library_revision != snapshot.library_revision || gpu.atlas_layers != snapshot.atlas_layers {
        if gpu.atlas_layers != snapshot.atlas_layers {
            // Another size: everything is loaded again.
            let loaded: Vec<AssetId<Mesh>> = gpu.meshes.keys().copied().collect();
            loaded.into_iter().for_each(|id| gpu.remove_mesh(id));
            gpu.free_bricks.clear();
            gpu.next_brick = 0;
            gpu.atlas = None;
            gpu.atlas_layers = snapshot.atlas_layers;
        }
        gpu.ensure_atlas(&device);
        let wanted: HashMap<AssetId<Mesh>, &Arc<super::sdf::MeshData>> =
            snapshot.meshes.iter().map(|(id, data)| (*id, data)).collect();
        let stale: Vec<AssetId<Mesh>> = gpu
            .meshes
            .iter()
            .filter(|(id, mesh)| wanted.get(*id).is_none_or(|data| !Arc::ptr_eq(data, &mesh.data)))
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            gpu.remove_mesh(id);
        }
        for (id, data) in snapshot.meshes.iter() {
            if gpu.meshes.contains_key(id) {
                continue;
            }
            let count: usize = data.chunks.iter().map(|c| c.sdf.brick_count()).sum();
            // Those that do not fit (`sdf_fit` says which) are skipped before loading half of one: retrying at every
            // frame cost 150 ms and memory that never came back.
            if count > gpu.free_brick_count() {
                continue;
            }
            gpu.add_mesh(*id, data);
        }
        let assets = bytemuck::cast_slice(&gpu.assets).to_vec();
        if upload(&device, &queue, &mut gpu.assets_buffer, "patina_sdf_assets", &assets) {
            gpu.scene_bind_group = None;
        }
        gpu.send_indirection(&device, &queue);
        gpu.library_revision = snapshot.library_revision;
    }
    if !gpu.loading.is_empty() {
        let _span = info_span!("patina_load_shapes").entered();
        gpu.load_bricks(&queue);
    }
    // While shapes keep arriving the objects follow every few frames, not at every step.
    let now = !gpu.gone.is_empty() || gpu.loading.is_empty() || gpu.frame.is_multiple_of(FRAMES_PER_LIST);
    let reshaped = if now { std::mem::take(&mut gpu.unlisted) } else { HashSet::default() };

    let changes = gpu.list_objects(&snapshot, surface.as_deref(), &reshaped);
    gpu.send_lists(&device, &queue, &changes);
    for clipmap in &mut gpu.clipmaps {
        let band = 8.0 * clipmap.half_extent / GLOBAL_RESOLUTION as f32;
        let lo = clipmap.center - Vec3::splat(clipmap.half_extent + band);
        let hi = clipmap.center + Vec3::splat(clipmap.half_extent + band);
        // Only the clipmaps that contain something added, removed or moved.
        clipmap.dirty |= changes.boxes.iter().any(|(min, max)| min.cmple(hi).all() && max.cmpge(lo).all());
    }

    // The clipmaps follow the Patina camera: they recentre when the camera leaves
    // the centre by 1/8 of the extent, snapped to a grid of 1/16.
    gpu.ensure_global(&device);
    if let Some(view) = views.iter().next() {
        let camera = view.world_from_view.translation();
        let frame = gpu.frame;
        gpu.composing = gpu.composing.or_else(|| next_clipmap(&mut gpu.clipmaps, camera, frame).map(|index| (index, 0)));
    }
    let places: Vec<(Vec3, f32)> = gpu.clipmaps.iter().map(|clipmap| (clipmap.center, clipmap.half_extent)).collect();
    let grids_changed = {
        let _span = info_span!("patina_object_grids").entered();
        update_grids(&mut gpu.grids, gpu.lists.objects_seen(), &places, &changes.moved)
    };
    if grids_changed {
        let mut all_ranges = Vec::with_capacity(GRID_BYTES as usize / 4 * GLOBAL_CLIPMAPS);
        let mut all_objects = Vec::with_capacity(gpu.grids.iter().map(|grid| grid.flat.len()).sum());
        for grid in &gpu.grids {
            let base = all_objects.len() as u32;
            all_ranges.extend(grid.ranges.chunks_exact(2).flat_map(|pair| [pair[0] + base, pair[1]]));
            all_objects.extend_from_slice(&grid.flat);
        }
        let recreated = upload(&device, &queue, &mut gpu.grid_cells_buffer, "patina_global_sdf_grid_cells", bytemuck::cast_slice(&all_ranges))
            | upload(&device, &queue, &mut gpu.grid_objects_buffer, "patina_global_sdf_grid_objects", bytemuck::cast_slice(&all_objects));
        if recreated {
            gpu.global_bind_group = None;
        }
    }
    // The slab advances only when `compose_global_sdf` really composed it:
    // at startup the pipeline and bind group may not be ready, and a
    // clipmap marked valid without composition stayed empty forever.
    gpu.pending_compose = gpu.composing.map(|(index, slab)| {
        let Clipmap { center, half_extent, .. } = gpu.clipmaps[index];
        let params = GpuComposeParams {
            clipmap: [center.x, center.y, center.z, half_extent],
            info: [index as u32, GLOBAL_RESOLUTION, COMPOSE_CELLS, slab * GLOBAL_RESOLUTION / COMPOSE_SLABS],
        };
        queue.write_buffer(&gpu.compose_params, 0, bytemuck::bytes_of(&params));
        index
    });

    let mut info = GpuGlobalInfo::zeroed();
    let mut mask = 0u32;
    for (i, c) in gpu.clipmaps.iter().enumerate() {
        info.clipmaps[i] = [c.center.x, c.center.y, c.center.z, c.half_extent];
        if c.valid {
            mask |= 1 << i;
        }
    }
    info.params = [GLOBAL_RESOLUTION as f32, GLOBAL_CLIPMAPS as f32, mask as f32, 0.0];
    queue.write_buffer(&gpu.global_info, 0, bytemuck::bytes_of(&info));
}

#[allow(clippy::too_many_arguments)]
fn prepare_sdf_bind_groups(
    mut gpu: ResMut<SdfGpu>,
    surface: Option<Res<SurfaceCacheGpu>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    sky_views: SkyViews,
    view_keys: Option<Res<ViewKeyCache>>,
    lights: Option<Res<super::lighting::PatinaLights>>,
    settings: Option<Res<super::settings::PatinaSettings>>,
) {
    let gpu = gpu.as_mut();
    // The sky: its numbers at every frame, its map when it is another one.
    let sky = view_keys.as_deref().and_then(|keys| scene_sky(&sky_views, keys));
    let sky_map = sky.map(|sky| sky.specular_map.texture_view.id());
    if gpu.sky_map != sky_map {
        gpu.sky_map = sky_map;
        gpu.global_bind_group = None;
    }
    let ambient = lights.as_ref().map(|lights| lights.sky).unwrap_or_default();
    let info = GpuSkyInfo {
        rotation: sky.map(|sky| sky.rotation.inverse()).unwrap_or(Quat::IDENTITY).into(),
        ambient: [ambient[0], ambient[1], ambient[2], 0.0],
        values: [
            sky.map_or(0.0, |sky| sky.intensity),
            settings.as_ref().map_or(1.0 / 16.0, |settings| settings.cached_lighting_pre_exposure()),
            settings.as_ref().map_or(0.0, |settings| settings.crown_openness.clamp(0.0, 1.0)),
            0.0,
        ],
    };
    queue.write_buffer(&gpu.sky_info, 0, bytemuck::bytes_of(&info));
    let Some(surface) = surface else { return };
    if surface.has_atlases() != gpu.scene_has_atlases {
        gpu.scene_has_atlases = surface.has_atlases();
        gpu.scene_bind_group = None;
    }
    if gpu.scene_bind_group.is_none() {
        let atlas = gpu.atlas.as_ref().map(|(_, view)| view).unwrap_or(&gpu.dummy_3d);
        let layout = pipeline_cache.get_bind_group_layout(&gpu.scene_layout);
        let make = |lighting: LightingBinding| {
            let [albedo, normal, emissive, depth, direct, indirect, final_] = surface.views(lighting);
            device.create_bind_group(
                "patina_sdf_scene",
                &layout,
                &BindGroupEntries::sequential((
                    atlas,
                    &gpu.sampler,
                    gpu.assets_buffer.as_entire_binding(),
                    gpu.indirection_buffer.as_entire_binding(),
                    gpu.objects_buffer.as_entire_binding(),
                    gpu.cards_buffer.as_entire_binding(),
                    albedo,
                    normal,
                    emissive,
                    depth,
                    direct,
                    indirect,
                    final_,
                )),
            )
        };
        gpu.scene_bind_group = Some(make(LightingBinding::All));
        gpu.scene_bind_group_no_lighting = Some(make(LightingBinding::None));
        gpu.scene_bind_group_final_only = Some(make(LightingBinding::FinalOnly));
    }
    if gpu.global_bind_group.is_none() {
        let global = gpu.global.as_ref().map(|(_, view, _)| view).unwrap_or(&gpu.dummy_3d);
        gpu.global_bind_group = Some(device.create_bind_group(
            "patina_global_sdf",
            &pipeline_cache.get_bind_group_layout(&gpu.global_layout),
            &BindGroupEntries::sequential((
                global,
                &gpu.sampler,
                gpu.global_info.as_entire_binding(),
                gpu.grid_cells_buffer.as_entire_binding(),
                gpu.grid_objects_buffer.as_entire_binding(),
                sky.map(|sky| &sky.specular_map.texture_view).unwrap_or(&gpu.no_sky),
                &gpu.sky_sampler,
                gpu.sky_info.as_entire_binding(),
            )),
        ));
    }
    gpu.compose_bind_group = None;
    if let (Some(index), Some((_, _, storage))) = (gpu.pending_compose, &gpu.global) {
        // Of the cells only those of this clipmap; they name the objects in the list of all.
        let cells = BufferBinding { buffer: &gpu.grid_cells_buffer, offset: index as u64 * GRID_BYTES, size: BufferSize::new(GRID_BYTES) };
        gpu.compose_bind_group = Some(device.create_bind_group(
            "patina_global_sdf_compose",
            &pipeline_cache.get_bind_group_layout(&gpu.compose_layout),
            &BindGroupEntries::sequential((
                storage,
                gpu.compose_params.as_entire_binding(),
                BindingResource::Buffer(cells),
                gpu.grid_objects_buffer.as_entire_binding(),
            )),
        ));
    }
}

pub(super) fn compose_global_sdf(
    mut gpu: ResMut<SdfGpu>,
    mut ctx: RenderContext,
    pipeline_cache: Res<PipelineCache>,
) {
    let (Some(_), Some(compose), Some(scene), Some(pipeline)) = (
        gpu.pending_compose,
        &gpu.compose_bind_group,
        &gpu.scene_bind_group,
        pipeline_cache.get_compute_pipeline(gpu.compose_pipeline),
    ) else {
        return;
    };
    let recorder = ctx.diagnostic_recorder();
    let recorder = recorder.as_deref();
    let encoder = ctx.command_encoder();
    let span = recorder.time_span(encoder, "patina_global_sdf");
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("patina_global_sdf_compose"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, compose, &[]);
        pass.set_bind_group(1, scene, &[]);
        let groups = GLOBAL_RESOLUTION / 4;
        pass.dispatch_workgroups(groups, groups, groups / COMPOSE_SLABS);
    }
    span.end(encoder);
    if let Some((index, slab)) = gpu.composing {
        if slab + 1 >= COMPOSE_SLABS {
            gpu.clipmaps[index].valid = true;
            gpu.composing = None;
        } else {
            gpu.composing = Some((index, slab + 1));
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCullInfo {
    size: [u32; 4],
}

/// Objects per cull grid cell: how many the rays walk through in the shaders.
const MAX_CULL_OBJECTS: u32 = 64;

/// Number of cull grid slices up to the end distance of the card trace.
pub fn cull_slices() -> u32 {
    ((units::CARD_TRACE_END_DISTANCE_FROM_CAMERA).log2() * 4.0).max(0.0) as u32 + 1
}

struct CullProjection {
    /// Projection scale in x and y.
    scale: Vec2,
    size: Vec2,
    tiles: UVec2,
    slices: u32,
}

/// A cull grid slice under construction; the memory is reused between frames.
#[derive(Default)]
struct CullSlice {
    counts: Vec<u32>,
    /// `MAX_CULL_OBJECTS` places per cell.
    objects: Vec<u32>,
}

impl CullSlice {
    /// `spheres`: centre in view space, enlarged radius, index; from the nearest.
    fn fill(&mut self, slice: u32, spheres: &[(Vec3, f32, u32)], projection: &CullProjection) {
        let tiles = projection.tiles;
        let cells = (tiles.x * tiles.y) as usize;
        self.counts.clear();
        self.counts.resize(cells, 0);
        self.objects.resize(cells * MAX_CULL_OBJECTS as usize, 0);
        let slice_near = 2f32.powf(slice as f32 / 4.0) - 1.0;
        let slice_far = 2f32.powf((slice + 1) as f32 / 4.0) - 1.0;
        let last = slice + 1 == projection.slices;
        let mut full = 0;
        for &(center, r, index) in spheres {
            let depth = -center.z;
            if depth + r < slice_near || (depth - r > slice_far && !last) {
                continue;
            }
            // The rectangle of the sphere inside the slice, not that of the whole
            // sphere: objects near the camera no longer cover the whole
            // screen in every slice.
            let near = slice_near.max(depth - r).max(0.05);
            let far = if last { (depth + r).max(near) } else { slice_far.min(depth + r).max(near) };
            // Radius of the section of the largest sphere inside the slice.
            let closest = depth.clamp(near, far);
            let section = (r * r - (closest - depth) * (closest - depth)).max(0.0).sqrt();
            let mut lo = Vec2::splat(f32::MAX);
            let mut hi = Vec2::splat(f32::MIN);
            for z in [near, far] {
                let a = (center.truncate() - Vec2::splat(section)) * projection.scale / z;
                let b = (center.truncate() + Vec2::splat(section)) * projection.scale / z;
                lo = lo.min(a).min(b);
                hi = hi.max(a).max(b);
            }
            // From NDC to pixels (y down).
            let p0 = (Vec2::new(lo.x, hi.y) * Vec2::new(0.5, -0.5) + 0.5) * projection.size;
            let p1 = (Vec2::new(hi.x, lo.y) * Vec2::new(0.5, -0.5) + 0.5) * projection.size;
            if p1.x < 0.0 || p1.y < 0.0 || p0.x >= projection.size.x || p0.y >= projection.size.y {
                continue;
            }
            let t0 = (p0.max(Vec2::ZERO).as_uvec2() / CULL_TILE).min(tiles - 1);
            let t1 = (p1.max(Vec2::ZERO).as_uvec2() / CULL_TILE).min(tiles - 1);
            for y in t0.y..=t1.y {
                for x in t0.x..=t1.x {
                    let cell = (y * tiles.x + x) as usize;
                    let count = self.counts[cell];
                    if count < MAX_CULL_OBJECTS {
                        self.objects[cell * MAX_CULL_OBJECTS as usize + count as usize] = index;
                        self.counts[cell] = count + 1;
                        full += (count + 1 == MAX_CULL_OBJECTS) as usize;
                    }
                }
            }
            if full == cells {
                break;
            }
        }
    }
}

fn prepare_cull_grids(
    mut commands: Commands,
    gpu: Res<SdfGpu>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    mut views: Query<(Entity, &ExtractedView, &ExtractedCamera, &Patina, Option<&mut SdfCullGrid>)>,
    mut scratch: Local<Vec<CullSlice>>,
) {
    for (entity, view, camera, patina, grid) in &mut views {
        let Some(size) = camera.physical_viewport_size else { continue };
        let tiles = UVec2::new(size.x.div_ceil(CULL_TILE), size.y.div_ceil(CULL_TILE));
        let slices = cull_slices();
        let cells = (tiles.x * tiles.y * slices) as usize;
        let view_from_world = view.world_from_view.to_matrix().inverse();
        let projection = view.clip_from_view;
        let trace = units::MESH_SDF_TRACE_DISTANCE;
        let far = units::CARD_TRACE_END_DISTANCE_FROM_CAMERA;
        let min_radius = units::MIN_OBJECT_RADIUS / patina.scene_detail.clamp(0.125, 8.0);
        // Objects from the nearest, in view space: the cells keep the first
        // MAX_CULL_OBJECTS, as many as the rays look at (gather and reflections).
        let mut spheres: Vec<(Vec3, f32, u32)> = gpu
            .lists
            .spheres
            .iter()
            .enumerate()
            .filter(|(_, sphere)| sphere.w > min_radius)
            .map(|(index, sphere)| (view_from_world.transform_point3(sphere.truncate()), sphere.w + trace, index as u32))
            .filter(|(center, r, _)| -center.z + r >= 0.0 && -center.z - r <= far)
            .collect();
        spheres.sort_by(|a, b| (-a.0.z - a.1).total_cmp(&(-b.0.z - b.1)));
        let projection = CullProjection {
            scale: Vec2::new(projection.x_axis.x, projection.y_axis.y),
            size: size.as_vec2(),
            tiles,
            slices,
        };
        // The slices are independent: one per task. On Sponza (about 1500 chunks)
        // a single thread took more than 4 ms per frame.
        scratch.resize_with(slices as usize, CullSlice::default);
        ComputeTaskPool::get().scope(|scope| {
            for (slice, out) in scratch.iter_mut().enumerate() {
                let spheres = &spheres;
                let projection = &projection;
                scope.spawn(async move { out.fill(slice as u32, spheres, projection) });
            }
        });
        let mut ranges: Vec<u32> = Vec::with_capacity(cells * 2);
        let mut objects: Vec<u32> = Vec::with_capacity(scratch.iter().flat_map(|s| &s.counts).sum::<u32>() as usize + 1);
        for slice in scratch.iter() {
            for (cell, &count) in slice.counts.iter().enumerate() {
                ranges.extend([objects.len() as u32, count]);
                let first = cell * MAX_CULL_OBJECTS as usize;
                objects.extend_from_slice(&slice.objects[first..first + count as usize]);
            }
        }
        if objects.is_empty() {
            objects.push(0);
        }
        let info = GpuCullInfo { size: [tiles.x, tiles.y, slices, CULL_TILE] };
        let (ranges, objects) = (bytemuck::cast_slice(&ranges), bytemuck::cast_slice(&objects));
        let (cells_size, objects_size) = (size_of_val::<[u8]>(ranges) as u64, size_of_val::<[u8]>(objects) as u64);
        let write = |grid: &SdfCullGrid| {
            queue.write_buffer(&grid.info, 0, bytemuck::bytes_of(&info));
            queue.write_buffer(&grid.cells, 0, ranges);
            queue.write_buffer(&grid.objects, 0, objects);
        };
        if let Some(grid) = grid.as_ref().filter(|grid| grid.cells.size() >= cells_size && grid.objects.size() >= objects_size) {
            write(grid);
            continue;
        }
        let info = device.create_buffer(&BufferDescriptor {
            label: Some("patina_cull_info"),
            size: size_of::<GpuCullInfo>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cells = storage_buffer(&device, "patina_cull_cells", cells_size);
        // With room for a crowd in front of the camera.
        let objects = storage_buffer(&device, "patina_cull_objects", (objects_size * 3 / 2).next_power_of_two());
        let bind_group = device.create_bind_group(
            "patina_sdf_cull",
            &pipeline_cache.get_bind_group_layout(&gpu.cull_layout),
            &BindGroupEntries::sequential((info.as_entire_binding(), cells.as_entire_binding(), objects.as_entire_binding())),
        );
        let new = SdfCullGrid { info, cells, objects, bind_group };
        write(&new);
        match grid {
            Some(mut grid) => *grid = new,
            None => {
                commands.entity(entity).insert(new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bricks_side_by_side_are_one_copy() {
        assert_eq!(side_by_side(&[]), 0);
        assert_eq!(side_by_side(&[5, 6, 7, 9]), 3);
        assert_eq!(side_by_side(&[9, 8, 7]), 1);
        // A row of the atlas ends there.
        let last = ATLAS_BRICKS[0] - 1;
        assert_eq!(side_by_side(&[last - 1, last, last + 1]), 2);
    }

    #[test]
    fn who_waits_to_be_written_has_its_turn() {
        // All that cannot wait, then the ones that waited already, each once.
        assert_eq!(in_turn(vec![], vec![9, 3], vec![1, 3, 4], 3), (vec![9, 3, 1], vec![4]));
        assert_eq!(in_turn(vec![5, 6, 7], vec![6, 2], vec![1], 2), (vec![5, 6, 7], vec![2, 1]));
        assert_eq!(in_turn(vec![], vec![], vec![1], 2), (vec![1], vec![]));
    }

    #[test]
    fn a_field_can_be_read_while_it_follows_who_walks() {
        let mut clipmaps: Vec<Clipmap> = [25.0, 50.0]
            .map(|half_extent| Clipmap { center: Vec3::ZERO, half_extent, valid: true, dirty: false, last_update: 0 })
            .into();
        assert_eq!(next_clipmap(&mut clipmaps, Vec3::ZERO, 1), None);
        // Someone walks near the camera, always.
        clipmaps[0].dirty = true;
        assert_eq!(next_clipmap(&mut clipmaps, Vec3::ZERO, 2), Some(0));
        assert!(clipmaps[0].valid && !clipmaps[0].dirty);
        // The camera goes: both have to follow, the one done longest ago first.
        clipmaps[0].dirty = true;
        let camera = Vec3::X * 7.0;
        assert_eq!(next_clipmap(&mut clipmaps, camera, 3), Some(1));
        assert!(!clipmaps[1].valid && clipmaps[1].center == Vec3::X * 6.25);
        assert!(clipmaps[0].valid && clipmaps[0].center == Vec3::ZERO, "it says where it is");
        assert_eq!(next_clipmap(&mut clipmaps, camera, 4), Some(0));
        assert!(!clipmaps[0].valid && clipmaps[0].center == Vec3::X * 6.25);
        assert_eq!(next_clipmap(&mut clipmaps, camera, 5), None);
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(prepare_sdf_scene).initialize(&mut World::new());
        IntoSystem::into_system(prepare_cull_grids).initialize(&mut World::new());
        IntoSystem::into_system(prepare_sdf_bind_groups).initialize(&mut World::new());
        IntoSystem::into_system(compose_global_sdf).initialize(&mut World::new());
    }
}
