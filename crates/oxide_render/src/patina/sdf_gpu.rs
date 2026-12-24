//! Distance field in the render world: atlas of the SDF mesh bricks, objects,
//! clipmap global SDF composed on the GPU and cull grid per view.
//!
//! Simplifications with respect to the specification (ch. 05 §3), noted in `docs/patina.md`:
//! - dense global SDF clipmaps (not paged), recomposed entirely when
//!   the camera moves by 1/8 of the extent or the scene changes, one per frame;
//! - cull grid built on the CPU by projecting the spheres of the objects, without the
//!   test against the depth hierarchy.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use bevy::asset::AssetId;
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Camera3d;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bevy::render::diagnostic::{DiagnosticsRecorder, RecordDiagnostics};
use bevy::render::camera::ExtractedCamera;
use bevy::render::extract_resource::ExtractResourcePlugin;
use bevy::render::render_resource::binding_types::{
    sampler, storage_buffer_read_only_sized, texture_2d, texture_3d, texture_storage_3d, uniform_buffer_sized,
};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderAdapter, RenderDevice, RenderQueue};
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bytemuck::{Pod, Zeroable};

use super::core::mesh_sdf::{BRICK_SIZE, BRICK_UNIQUE, MeshSdf};
use super::core::units;
use super::sdf::SdfSceneSnapshot;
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
const COMPOSE_CELLS: u32 = 16;
/// Slabs a clipmap composition is divided into: one per frame.
const COMPOSE_SLABS: u32 = 8;
/// Side of the cull grid tiles, in pixels (`gi.DiffuseIndirect.CullGridPixelSize`).
pub const CULL_TILE: u32 = 64;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuAsset {
    volume_min_voxel: [f32; 4],
    bricks_offset: [u32; 4],
    misc: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuObject {
    world_to_volume: [f32; 16],
    volume_to_world: [f32; 16],
    sphere: [f32; 4],
    info: [u32; 4],
    scale: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuGlobalInfo {
    clipmaps: [[f32; 4]; GLOBAL_CLIPMAPS],
    /// x: resolution; y: number of clipmaps; z: mask of the valid clipmaps.
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuComposeParams {
    /// xyz: centre; w: half-extent.
    clipmap: [f32; 4],
    /// x: index of the clipmap; y: resolution; z: cells per side.
    info: [u32; 4],
}

/// A card of the surface cache, per instance (mesh space).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCard {
    /// xyz: centre; w: direction (0..5).
    center_direction: [f32; 4],
    extent: [f32; 4],
    /// Atlas rectangle: x, y, w, h; h = 0 if the card is not captured.
    atlas: [u32; 4],
}

/// A mesh on the GPU: an asset (and its bricks) per chunk.
struct GpuMesh {
    /// The field it was loaded from: the same mesh may come back with another detail.
    data: Arc<super::sdf::MeshData>,
    chunks: Vec<(u32, Vec<u32>)>,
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

/// Object on the CPU side, for the cull grid and the composition.
#[derive(Clone)]
struct CpuObject {
    center: Vec3,
    radius: f32,
    /// Box of the volume in the world (for the composition grid).
    world_min: Vec3,
    world_max: Vec3,
    /// To discard the objects far from the surface in a cell (R05-05).
    local_from_world: Mat4,
    scale_min: f32,
    sdf: Arc<super::sdf::MeshData>,
    /// The chunk of the mesh of this object.
    chunk: usize,
}

struct Clipmap {
    center: Vec3,
    half_extent: f32,
    valid: bool,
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
    /// Some meshes are whole that no object shows yet.
    unlisted: bool,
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
    objects: Vec<CpuObject>,
    surface_revision: u64,
    /// The scene bind group uses the real atlases of the surface cache.
    scene_has_atlases: bool,
    library_revision: u64,
    instances_revision: u64,
    pub global_format: TextureFormat,
    global: Option<(Texture, TextureView, TextureView)>,
    clipmaps: Vec<Clipmap>,
    global_info: Buffer,
    frame: u64,
    /// Clipmap to compose in this frame, with its object list per cell.
    pending_compose: Option<(usize, Buffer, Buffer, Buffer)>,
    /// Clipmap being composed and next slab (the composition is spread over
    /// `COMPOSE_SLABS` frames).
    composing: Option<(usize, u32)>,
    /// World box and transform of each instance in the previous frame: to
    /// recompose only the clipmaps touched by what changes.
    previous_instances: HashMap<Entity, (Vec3, Vec3, Mat4)>,
    pub scene_bind_group: Option<BindGroup>,
    /// Variants of the scene group for the passes that write light.
    pub scene_bind_group_no_lighting: Option<BindGroup>,
    pub scene_bind_group_final_only: Option<BindGroup>,
    pub global_bind_group: Option<BindGroup>,
    /// Object grid of each clipmap: (start, count) per cell and indices.
    grid_lists: Vec<(Vec<u32>, Vec<u32>)>,
    grids_stale: bool,
    grid_cells_buffer: Buffer,
    grid_objects_buffer: Buffer,
    /// 8×8 tiles of the captured cards: 24 bits of card index, 4+4 of tile.
    pub tiles: Vec<u32>,
    pub tiles_revision: u64,
    /// The composition bind group changes with the clipmap.
    compose_bind_group: Option<BindGroup>,
    /// Statistics for the log and the documentation.
    pub brick_count: u32,
}

/// Cull grid of a view.
#[derive(Component)]
pub struct SdfCullGrid {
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
            prepare_sdf_scene.in_set(RenderSystems::PrepareResources),
            prepare_cull_grids.in_set(RenderSystems::PrepareResources).after(prepare_sdf_scene),
            prepare_sdf_bind_groups.in_set(RenderSystems::PrepareBindGroups),
            compose_global_sdf.in_set(RenderSystems::PrepareBindGroups).after(prepare_sdf_bind_groups),
        ),
    );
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
            ),
        ),
    );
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
        unlisted: false,
        assets: Vec::new(),
        free_assets: Vec::new(),
        indirection: Vec::new(),
        free_stretches: HashMap::default(),
        indirection_changed: None,
        assets_buffer: storage_buffer(&device, "patina_sdf_assets", 1024),
        indirection_buffer: storage_buffer(&device, "patina_sdf_indirection", 1024),
        objects_buffer: storage_buffer(&device, "patina_sdf_objects", 1024),
        cards_buffer: storage_buffer(&device, "patina_surface_cache_cards", 1024),
        objects: Vec::new(),
        surface_revision: 0,
        scene_has_atlases: false,
        library_revision: 0,
        instances_revision: 0,
        atlas_layers: 0,
        global_format,
        global: None,
        clipmaps,
        global_info,
        frame: 0,
        pending_compose: None,
        composing: None,
        previous_instances: HashMap::default(),
        scene_bind_group: None,
        scene_bind_group_no_lighting: None,
        scene_bind_group_final_only: None,
        global_bind_group: None,
        grid_lists: vec![(Vec::new(), Vec::new()); GLOBAL_CLIPMAPS],
        grids_stale: false,
        grid_cells_buffer: storage_buffer(&device, "patina_global_sdf_grid_cells", 1024),
        grid_objects_buffer: storage_buffer(&device, "patina_global_sdf_grid_objects", 1024),
        tiles: Vec::new(),
        tiles_revision: 0,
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
        let mut chunks = Vec::with_capacity(data.chunks.len());
        for chunk in &data.chunks {
            match self.add_chunk(&chunk.sdf) {
                Some(entry) => chunks.push(entry),
                None => {
                    self.remove_chunks(chunks);
                    return;
                }
            }
        }
        self.meshes.insert(id, GpuMesh { data: data.clone(), chunks, whole: false });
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
        let length = sdf.indirection.len();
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
        self.indirection_changed = Some(match self.indirection_changed.take() {
            Some(changed) => changed.start.min(stretch.start)..changed.end.max(stretch.end),
            None => stretch,
        });
        let gpu = GpuAsset {
            volume_min_voxel: [sdf.volume_min[0], sdf.volume_min[1], sdf.volume_min[2], sdf.voxel_size],
            bricks_offset: [sdf.bricks[0], sdf.bricks[1], sdf.bricks[2], offset],
            misc: [sdf.band(), 0.0, 0.0, 0.0],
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

    /// Copies bricks into the atlas, as many as a frame can take: whether a mesh is now whole.
    fn load_bricks(&mut self, queue: &RenderQueue) -> bool {
        let Some((atlas, _)) = &self.atlas else { return false };
        let mut left = BRICKS_PER_FRAME;
        let mut any_whole = false;
        while left > 0
            && let Some(next) = self.loading.front_mut()
        {
            let Some(mesh) = self.meshes.get_mut(&next.mesh) else {
                self.loading.pop_front();
                continue;
            };
            let Some((_, slots)) = mesh.chunks.get(next.chunk) else {
                mesh.whole = true;
                any_whole = true;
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
        any_whole
    }

    fn remove_mesh(&mut self, id: AssetId<Mesh>) {
        self.loading.retain(|loading| loading.mesh != id);
        if let Some(mesh) = self.meshes.remove(&id) {
            self.remove_chunks(mesh.chunks);
        }
    }

    fn remove_chunks(&mut self, chunks: Vec<(u32, Vec<u32>)>) {
        for (asset, bricks) in chunks {
            self.brick_count -= bricks.len() as u32;
            self.free_bricks.extend(bricks);
            self.free_assets.push(asset);
            let [x, y, z, offset] = self.assets[asset as usize].bricks_offset;
            self.free_stretches.entry(x * y * z).or_default().push(offset);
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

/// Bricks loaded into the atlas per frame (2 MB): the library that arrives all at once
/// from the disk cache, and the shapes a journey meets, are spread over several frames.
/// Thirty-two megabytes in one frame held the picture for thirty milliseconds.
const BRICKS_PER_FRAME: usize = 4_096;
/// What a copy costs by itself, in bricks: where the atlas is in pieces, fewer fit in a frame.
const BRICKS_PER_COPY: usize = 32;
/// While meshes keep arriving, frames between two lists of the objects.
const FRAMES_PER_LIST: u64 = 16;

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
    let mut scene_changed = false;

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
        // Their bricks go to others at once: no object may look at them any longer.
        scene_changed = !stale.is_empty();
        for id in stale {
            gpu.remove_mesh(id);
        }
        for (id, data) in &snapshot.meshes {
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
        gpu.unlisted |= gpu.load_bricks(&queue);
    }
    // The objects are made again when the last shape is there, not at every step.
    if gpu.unlisted && (gpu.loading.is_empty() || gpu.frame.is_multiple_of(FRAMES_PER_LIST)) {
        gpu.unlisted = false;
        scene_changed = true;
    }

    let surface_revision = surface.as_ref().map(|s| s.revision).unwrap_or(0);
    let instances_changed = scene_changed || gpu.instances_revision != snapshot.instances_revision;
    if instances_changed || gpu.surface_revision != surface_revision {
        gpu.surface_revision = surface_revision;
        let _span = info_span!("patina_list_objects").entered();
        let mut cards: Vec<GpuCard> = Vec::new();
        let mut tiles: Vec<u32> = Vec::new();
        let mut bounds: HashMap<Entity, (Vec3, Vec3, Mat4)> = HashMap::default();
        let datas: HashMap<AssetId<Mesh>, &Arc<super::sdf::MeshData>> =
            snapshot.meshes.iter().map(|(id, data)| (*id, data)).collect();
        let mut objects = Vec::with_capacity(snapshot.instances.len());
        let mut cpu = Vec::with_capacity(snapshot.instances.len());
        for instance in &snapshot.instances {
            let Some(mesh) = gpu.meshes.get(&instance.mesh).filter(|mesh| mesh.whole) else { continue };
            let Some(data) = datas.get(&instance.mesh).map(|data| (*data).clone()) else { continue };
            let m = instance.world_from_local;
            let (scale, _, _) = m.to_scale_rotation_translation();
            let scale = scale.abs();
            // The cards of the entity are those of the chunks in a row.
            let list = surface.as_ref().and_then(|s| s.cards.get(&instance.entity));
            let mut card_cursor = 0usize;
            let mut entity_min = Vec3::splat(f32::MAX);
            let mut entity_max = Vec3::splat(f32::MIN);
            // One object per chunk: same transform, distance field and cards of the chunk.
            for (chunk_index, (asset_index, _)) in mesh.chunks.iter().enumerate() {
                let asset = &gpu.assets[*asset_index as usize];
                let min = Vec3::from_slice(&asset.volume_min_voxel[..3]);
                let size =
                    Vec3::new(asset.bricks_offset[0] as f32, asset.bricks_offset[1] as f32, asset.bricks_offset[2] as f32)
                        * BRICK_UNIQUE as f32
                        * asset.volume_min_voxel[3];
                let max = min + size;
                let mut world_min = Vec3::splat(f32::MAX);
                let mut world_max = Vec3::splat(f32::MIN);
                for corner in 0..8 {
                    let p = Vec3::new(
                        if corner & 1 == 0 { min.x } else { max.x },
                        if corner & 2 == 0 { min.y } else { max.y },
                        if corner & 4 == 0 { min.z } else { max.z },
                    );
                    let w = m.transform_point3(p);
                    world_min = world_min.min(w);
                    world_max = world_max.max(w);
                }
                let center = m.transform_point3((min + max) * 0.5);
                let radius = ((max - min) * 0.5 * scale).length();
                let chunk_cards = data.chunks.get(chunk_index).map(|c| c.cards.len()).unwrap_or(0);
                let first_card = cards.len() as u32;
                if let Some(list) = list
                    && card_cursor + chunk_cards <= list.len()
                {
                    for (card, state) in &list[card_cursor..card_cursor + chunk_cards] {
                        let atlas = match (state.rect, state.captured) {
                            (Some(r), true) => [r.x, r.y, r.w, r.h],
                            _ => [0, 0, 0, 0],
                        };
                        if atlas[3] > 0 {
                            let card_index = cards.len() as u32;
                            for ty in 0..atlas[3] / 8 {
                                for tx in 0..atlas[2] / 8 {
                                    tiles.push((card_index << 8) | (ty << 4) | tx);
                                }
                            }
                        }
                        cards.push(GpuCard {
                            center_direction: [card.center[0], card.center[1], card.center[2], card.direction as f32],
                            // w: index of the object (bits of a u32).
                            extent: [card.extent[0], card.extent[1], card.extent[2], f32::from_bits(objects.len() as u32)],
                            atlas,
                        });
                    }
                }
                card_cursor += chunk_cards;
                let card_count = cards.len() as u32 - first_card;
                objects.push(GpuObject {
                    world_to_volume: m.inverse().to_cols_array(),
                    volume_to_world: m.to_cols_array(),
                    sphere: [center.x, center.y, center.z, radius],
                    info: [*asset_index, first_card, card_count, 0],
                    scale: [scale.min_element(), scale.max_element(), 0.0, 0.0],
                });
                cpu.push(CpuObject {
                    center,
                    radius,
                    world_min,
                    world_max,
                    local_from_world: m.inverse(),
                    scale_min: scale.min_element(),
                    sdf: data.clone(),
                    chunk: chunk_index,
                });
                entity_min = entity_min.min(world_min);
                entity_max = entity_max.max(world_max);
            }
            bounds.insert(instance.entity, (entity_min, entity_max, m));
        }
        let bytes = bytemuck::cast_slice(&objects).to_vec();
        if upload(&device, &queue, &mut gpu.objects_buffer, "patina_sdf_objects", &bytes) {
            gpu.scene_bind_group = None;
        }
        if bevy::log::tracing::enabled!(bevy::log::Level::TRACE) {
            let captured = cards.iter().filter(|c| c.atlas[3] > 0).count();
            let max_x = cards.iter().map(|c| c.atlas[0] + c.atlas[2]).max().unwrap_or(0);
            let max_y = cards.iter().map(|c| c.atlas[1] + c.atlas[3]).max().unwrap_or(0);
            trace!(
                "patina gpu: {} objects, {} cards, {captured} captured, rects up to {max_x}×{max_y}",
                objects.len(),
                cards.len()
            );
        }
        let card_bytes = bytemuck::cast_slice(&cards).to_vec();
        if upload(&device, &queue, &mut gpu.cards_buffer, "patina_surface_cache_cards", &card_bytes) {
            gpu.scene_bind_group = None;
        }
        gpu.objects = cpu;
        gpu.tiles = tiles;
        gpu.tiles_revision += 1;
        if instances_changed {
            gpu.instances_revision = snapshot.instances_revision;
            // Only the clipmaps that contain something added, removed or moved.
            let mut changed: Vec<(Vec3, Vec3)> = Vec::new();
            for (entity, now) in &bounds {
                match gpu.previous_instances.get(entity) {
                    Some(before) if before.2 == now.2 => {}
                    Some(before) => {
                        changed.push((before.0, before.1));
                        changed.push((now.0, now.1));
                    }
                    None => changed.push((now.0, now.1)),
                }
            }
            for (entity, before) in &gpu.previous_instances {
                if !bounds.contains_key(entity) {
                    changed.push((before.0, before.1));
                }
            }
            for clipmap in &mut gpu.clipmaps {
                let band = 8.0 * clipmap.half_extent / GLOBAL_RESOLUTION as f32;
                let lo = clipmap.center - Vec3::splat(clipmap.half_extent + band);
                let hi = clipmap.center + Vec3::splat(clipmap.half_extent + band);
                if changed.iter().any(|(min, max)| min.cmple(hi).all() && max.cmpge(lo).all()) {
                    clipmap.dirty = true;
                }
            }
            gpu.previous_instances = bounds;
            // The object indices change: the grids of all the clipmaps are
            // rebuilt (on the CPU, cheap), the SDF only where needed.
            gpu.grids_stale = true;
        }
    }

    // The clipmaps follow the Patina camera: they recentre when the camera leaves
    // the centre by 1/8 of the extent, snapped to a grid of 1/16.
    gpu.ensure_global(&device);
    let Some(view) = views.iter().next() else { return };
    let camera = view.world_from_view.translation();
    for clipmap in &mut gpu.clipmaps {
        let snap = clipmap.half_extent * 2.0 / COMPOSE_CELLS as f32;
        if (camera - clipmap.center).abs().max_element() > clipmap.half_extent / 8.0 {
            clipmap.center = (camera / snap).round() * snap;
            clipmap.dirty = true;
        }
    }
    // One clipmap at a time, in slabs of 1/COMPOSE_SLABS per frame: the dirty one
    // updated longest ago. While it is being composed it is not valid (rays use
    // the coarser clipmap).
    let frame = gpu.frame;
    if let Some((index, _)) = gpu.composing
        && gpu.clipmaps[index].dirty
    {
        gpu.composing = Some((index, 0));
    }
    if gpu.composing.is_none()
        && let Some(index) = gpu
            .clipmaps
            .iter()
            .enumerate()
            .filter(|(_, c)| c.dirty)
            .min_by_key(|(_, c)| c.last_update)
            .map(|(i, _)| i)
    {
        gpu.composing = Some((index, 0));
    }
    if let Some((index, _)) = gpu.composing {
        let clipmap = &mut gpu.clipmaps[index];
        clipmap.dirty = false;
        clipmap.valid = false;
        clipmap.last_update = frame;
    }
    // Object grids: that of the clipmap being composed, and all of them when
    // the object indices have changed.
    let stale: Vec<usize> = (0..GLOBAL_CLIPMAPS)
        .filter(|&index| gpu.grids_stale || gpu.composing == Some((index, 0)) || gpu.grid_lists[index].0.is_empty())
        .collect();
    let grids_changed = !stale.is_empty();
    if grids_changed {
        let _span = info_span!("patina_object_grids").entered();
        let places: Vec<(Vec3, f32)> = stale.iter().map(|&i| (gpu.clipmaps[i].center, gpu.clipmaps[i].half_extent)).collect();
        for (index, grid) in stale.into_iter().zip(build_grids(&gpu.objects, &places)) {
            gpu.grid_lists[index] = grid;
        }
    }
    gpu.grids_stale = false;
    if grids_changed {
        let cells = (COMPOSE_CELLS * COMPOSE_CELLS * COMPOSE_CELLS) as usize;
        let mut all_ranges = Vec::with_capacity(GLOBAL_CLIPMAPS * cells * 2);
        let mut all_objects = Vec::new();
        for (clip_ranges, clip_objects) in &gpu.grid_lists {
            let base = all_objects.len() as u32;
            for pair in clip_ranges.chunks_exact(2) {
                all_ranges.push(pair[0] + base);
                all_ranges.push(pair[1]);
            }
            all_objects.extend_from_slice(clip_objects);
        }
        let recreated = upload(&device, &queue, &mut gpu.grid_cells_buffer, "patina_global_sdf_grid_cells", bytemuck::cast_slice(&all_ranges))
            | upload(&device, &queue, &mut gpu.grid_objects_buffer, "patina_global_sdf_grid_objects", bytemuck::cast_slice(&all_objects));
        if recreated {
            gpu.global_bind_group = None;
        }
    }
    if let Some((index, slab)) = gpu.composing {
        let (center, half) = (gpu.clipmaps[index].center, gpu.clipmaps[index].half_extent);
        let (ranges, flat) = &gpu.grid_lists[index];
        let params = GpuComposeParams {
            clipmap: [center.x, center.y, center.z, half],
            info: [index as u32, GLOBAL_RESOLUTION, COMPOSE_CELLS, slab * GLOBAL_RESOLUTION / COMPOSE_SLABS],
        };
        let params_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_compose_params"),
            contents: bytemuck::bytes_of(&params),
            usage: BufferUsages::UNIFORM,
        });
        let ranges_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_compose_cells"),
            contents: bytemuck::cast_slice(ranges),
            usage: BufferUsages::STORAGE,
        });
        let objects_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_compose_objects"),
            contents: bytemuck::cast_slice(flat),
            usage: BufferUsages::STORAGE,
        });
        // The slab advances only when `compose_global_sdf` really composed it:
        // at startup the pipeline and bind group may not be ready, and a
        // clipmap marked valid without composition stayed empty forever.
        gpu.pending_compose = Some((index, params_buffer, ranges_buffer, objects_buffer));
    }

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

fn prepare_sdf_bind_groups(
    mut gpu: ResMut<SdfGpu>,
    surface: Option<Res<SurfaceCacheGpu>>,
    device: Res<RenderDevice>,
    pipeline_cache: Res<PipelineCache>,
) {
    let gpu = gpu.as_mut();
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
            )),
        ));
    }
    gpu.compose_bind_group = None;
    if let (Some((_, params, ranges, objects)), Some((_, _, storage))) = (&gpu.pending_compose, &gpu.global) {
        gpu.compose_bind_group = Some(device.create_bind_group(
            "patina_global_sdf_compose",
            &pipeline_cache.get_bind_group_layout(&gpu.compose_layout),
            &BindGroupEntries::sequential((storage, params.as_entire_binding(), ranges.as_entire_binding(), objects.as_entire_binding())),
        ));
    }
}

pub(super) fn compose_global_sdf(
    mut gpu: ResMut<SdfGpu>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    recorder: Option<Res<DiagnosticsRecorder>>,
) {
    let (Some((_, _, _, _)), Some(compose), Some(scene), Some(pipeline)) = (
        &gpu.pending_compose,
        &gpu.compose_bind_group,
        &gpu.scene_bind_group,
        pipeline_cache.get_compute_pipeline(gpu.compose_pipeline),
    ) else {
        return;
    };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("patina_global_sdf_compose") });
    let recorder = recorder.as_deref();
    let span = recorder.time_span(&mut encoder, "patina_global_sdf");
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label: Some("patina_global_sdf_compose"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, compose, &[]);
        pass.set_bind_group(1, scene, &[]);
        let groups = GLOBAL_RESOLUTION / 4;
        pass.dispatch_workgroups(groups, groups, groups / COMPOSE_SLABS);
    }
    span.end(&mut encoder);
    queue.submit([encoder.finish()]);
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
    pipeline_cache: Res<PipelineCache>,
    views: Query<(Entity, &ExtractedView, &ExtractedCamera, &Patina)>,
    mut scratch: Local<Vec<CullSlice>>,
) {
    for (entity, view, camera, patina) in &views {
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
            .objects
            .iter()
            .enumerate()
            .filter(|(_, object)| object.radius > min_radius)
            .map(|(index, object)| (view_from_world.transform_point3(object.center), object.radius + trace, index as u32))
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
        let info_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_cull_info"),
            contents: bytemuck::bytes_of(&info),
            usage: BufferUsages::UNIFORM,
        });
        let cells_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_cull_cells"),
            contents: bytemuck::cast_slice(&ranges),
            usage: BufferUsages::STORAGE,
        });
        let objects_buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("patina_cull_objects"),
            contents: bytemuck::cast_slice(&objects),
            usage: BufferUsages::STORAGE,
        });
        let bind_group = device.create_bind_group(
            "patina_sdf_cull",
            &pipeline_cache.get_bind_group_layout(&gpu.cull_layout),
            &BindGroupEntries::sequential((
                info_buffer.as_entire_binding(),
                cells_buffer.as_entire_binding(),
                objects_buffer.as_entire_binding(),
            )),
        );
        commands.entity(entity).insert(SdfCullGrid { bind_group });
    }
}

/// Layers of cells, from the bottom to the top, that one task fills.
const GRID_LAYERS_PER_TASK: u32 = 2;

/// Which objects each cell of the clipmaps (`places`: centre and half extent) can see:
/// (start, count) per cell and the indices one after the other. The layers are shared
/// among the threads: with three thousand objects one thread took fifteen milliseconds.
fn build_grids(objects: &[CpuObject], places: &[(Vec3, f32)]) -> Vec<(Vec<u32>, Vec<u32>)> {
    let layers: Vec<Vec<Vec<u32>>> = ComputeTaskPool::get().scope(|scope| {
        for &(center, half) in places {
            for first in (0..COMPOSE_CELLS).step_by(GRID_LAYERS_PER_TASK as usize) {
                let layers = first..(first + GRID_LAYERS_PER_TASK).min(COMPOSE_CELLS);
                scope.spawn(async move { grid_layers(objects, center, half, layers) });
            }
        }
    });
    let tasks = layers.len() / places.len().max(1);
    layers
        .chunks(tasks.max(1))
        .map(|clipmap| {
            let mut ranges = Vec::with_capacity((COMPOSE_CELLS * COMPOSE_CELLS * COMPOSE_CELLS) as usize * 2);
            let mut flat = Vec::new();
            for list in clipmap.iter().flatten() {
                ranges.extend([flat.len() as u32, list.len() as u32]);
                flat.extend_from_slice(list);
            }
            flat.push(0);
            (ranges, flat)
        })
        .collect()
}

/// The objects of each cell in some layers of a clipmap.
fn grid_layers(objects: &[CpuObject], center: Vec3, half: f32, layers: Range<u32>) -> Vec<Vec<u32>> {
    let band = 4.0 * 2.0 * half / GLOBAL_RESOLUTION as f32;
    let cell_size = 2.0 * half / COMPOSE_CELLS as f32;
    let corner = center - Vec3::splat(half);
    // A cell enters only if the surface of the object is close enough
    // to its centre (R05-05): large meshes cover many empty cells.
    let cell_reach = 0.5 * cell_size * 3f32.sqrt() + band;
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); (COMPOSE_CELLS * COMPOSE_CELLS) as usize * layers.len()];
    for (i, object) in objects.iter().enumerate() {
        let lo = ((object.world_min - Vec3::splat(band) - corner) / cell_size).floor();
        let hi = ((object.world_max + Vec3::splat(band) - corner) / cell_size).floor();
        if hi.min_element() < 0.0 || lo.max_element() >= COMPOSE_CELLS as f32 {
            continue;
        }
        let lo = lo.max(Vec3::ZERO).as_uvec3();
        let hi = hi.min(Vec3::splat(COMPOSE_CELLS as f32 - 1.0)).as_uvec3();
        let sdf = &object.sdf.chunks[object.chunk].sdf;
        for z in lo.z.max(layers.start)..(hi.z + 1).min(layers.end) {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let cell_center = corner + (Vec3::new(x as f32, y as f32, z as f32) + 0.5) * cell_size;
                    let local = object.local_from_world.transform_point3(cell_center);
                    let distance = sdf.sample(local.to_array());
                    // `sample` is the band outside the volume and far from the
                    // surface: the box is needed to avoid discarding by mistake.
                    let near = if distance < sdf.band() * 0.999 {
                        distance * object.scale_min <= cell_reach
                    } else {
                        let bounds = super::core::bvh::Aabb { min: sdf.volume_min, max: sdf.volume_max() };
                        // Outside the band: the surface is at least the band away (or the box).
                        bounds.distance_sq(local.to_array()).sqrt().max(sdf.band()) * object.scale_min <= cell_reach
                    };
                    if near {
                        lists[(((z - layers.start) * COMPOSE_CELLS + y) * COMPOSE_CELLS + x) as usize].push(i as u32);
                    }
                }
            }
        }
    }
    lists
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patina::core::mesh_sdf::{MeshSdfSettings, bake};
    use crate::patina::sdf::{ChunkData, MeshData};

    /// A tetrahedron of side `size` at `at`.
    fn object(at: Vec3, size: f32) -> CpuObject {
        let points = [[0.0, 0.0, 0.0], [size, 0.0, 0.0], [0.0, size, 0.0], [0.0, 0.0, size]];
        let sdf = bake(&points, &[0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3], &MeshSdfSettings::default()).unwrap();
        let (min, max) = (at + Vec3::from(sdf.volume_min), at + Vec3::from(sdf.volume_max()));
        CpuObject {
            center: (min + max) * 0.5,
            radius: (max - min).length() * 0.5,
            world_min: min,
            world_max: max,
            local_from_world: Mat4::from_translation(-at),
            scale_min: 1.0,
            sdf: Arc::new(MeshData { chunks: vec![ChunkData { sdf, cards: Vec::new() }], level: 0 }),
            chunk: 0,
        }
    }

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
    fn grids_made_by_many_threads_are_those_of_one() {
        ComputeTaskPool::get_or_init(Default::default);
        let objects: Vec<CpuObject> = (0..40).map(|i| object(Vec3::new(i as f32 * 2.3 - 40.0, (i * 7 % 13) as f32, i as f32 - 20.0), 1.0 + (i % 4) as f32)).collect();
        let places = [(Vec3::ZERO, 25.0), (Vec3::new(6.0, 0.0, 3.0), 50.0)];
        let grids = build_grids(&objects, &places);
        assert_eq!(grids.len(), places.len());
        for ((ranges, flat), (center, half)) in grids.iter().zip(places) {
            let cells = grid_layers(&objects, center, half, 0..COMPOSE_CELLS);
            assert_eq!(ranges.len(), cells.len() * 2);
            assert!(cells.iter().any(|cell| !cell.is_empty()));
            for (range, cell) in ranges.chunks_exact(2).zip(&cells) {
                assert_eq!(&flat[range[0] as usize..(range[0] + range[1]) as usize], cell.as_slice());
            }
        }
    }
}
