//! Distance field nel render world: atlas dei brick delle mesh SDF, oggetti,
//! global SDF a clipmap composto sulla GPU e cull grid per vista.
//!
//! Semplificazioni rispetto alla specifica (cap. 05 §3), annotate in `docs/patina.md`:
//! - clipmap del global SDF dense (non a pagine), ricomposte per intero quando
//!   la camera si sposta di 1/8 dell'estensione o la scena cambia, una per frame;
//! - cull grid costruita sulla CPU proiettando le sfere degli oggetti, senza il
//!   test con la gerarchia di profondità.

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

/// Brick dell'atlas per asse (8 campioni per lato ciascuno): 512×512×256 texel R8.
pub const ATLAS_BRICKS: [u32; 3] = [64, 64, 32];
const ATLAS_CAPACITY: u32 = ATLAS_BRICKS[0] * ATLAS_BRICKS[1] * ATLAS_BRICKS[2];
/// Voxel per lato di ogni clipmap del global SDF.
pub const GLOBAL_RESOLUTION: u32 = 192;
/// Clipmap del global SDF: half-extent 25, 50, 100, 200 m.
pub const GLOBAL_CLIPMAPS: usize = 4;
/// Celle per lato della griglia di oggetti usata per comporre una clipmap.
const COMPOSE_CELLS: u32 = 16;
/// Fette in cui si divide la composizione di una clipmap: una per frame.
const COMPOSE_SLABS: u32 = 8;
/// Lato delle tile del cull grid, in pixel (`gi.DiffuseIndirect.CullGridPixelSize`).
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
    /// x: risoluzione; y: numero di clipmap; z: maschera delle clipmap valide.
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuComposeParams {
    /// xyz: centro; w: half-extent.
    clipmap: [f32; 4],
    /// x: indice della clipmap; y: risoluzione; z: celle per lato.
    info: [u32; 4],
}

/// Una card della surface cache, per istanza (spazio della mesh).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuCard {
    /// xyz: centro; w: direzione (0..5).
    center_direction: [f32; 4],
    extent: [f32; 4],
    /// Rettangolo dell'atlas: x, y, w, h; h = 0 se la card non è catturata.
    atlas: [u32; 4],
}

/// Una mesh sulla GPU: un asset (e i suoi brick) per pezzo.
struct GpuMesh {
    chunks: Vec<(u32, Vec<u32>)>,
}

/// Oggetto lato CPU, per il cull grid e la composizione.
#[derive(Clone)]
struct CpuObject {
    center: Vec3,
    radius: f32,
    /// Box del volume nel mondo (per la griglia di composizione).
    world_min: Vec3,
    world_max: Vec3,
    /// Per scartare gli oggetti lontani dalla superficie in una cella (R05-05).
    local_from_world: Mat4,
    scale_min: f32,
    sdf: std::sync::Arc<super::sdf::MeshData>,
    /// Il pezzo della mesh di questo oggetto.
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
    pub scene_layout: BindGroupLayoutDescriptor,
    pub global_layout: BindGroupLayoutDescriptor,
    pub cull_layout: BindGroupLayoutDescriptor,
    compose_layout: BindGroupLayoutDescriptor,
    compose_pipeline: CachedComputePipelineId,
    sampler: Sampler,
    /// Atlas reale, creato alla prima mesh (prima c'è un segnaposto 1×1×1).
    atlas: Option<(Texture, TextureView)>,
    dummy_3d: TextureView,
    free_bricks: Vec<u32>,
    next_brick: u32,
    meshes: HashMap<AssetId<Mesh>, GpuMesh>,
    assets: Vec<GpuAsset>,
    free_assets: Vec<u32>,
    indirection: Vec<u32>,
    assets_buffer: Buffer,
    indirection_buffer: Buffer,
    objects_buffer: Buffer,
    cards_buffer: Buffer,
    objects: Vec<CpuObject>,
    surface_revision: u64,
    /// Il bind group della scena usa gli atlas veri della surface cache.
    scene_has_atlases: bool,
    library_revision: u64,
    instances_revision: u64,
    pub global_format: TextureFormat,
    global: Option<(Texture, TextureView, TextureView)>,
    clipmaps: Vec<Clipmap>,
    global_info: Buffer,
    frame: u64,
    /// Clipmap da comporre in questo frame, con la sua lista di oggetti per cella.
    pending_compose: Option<(usize, Buffer, Buffer, Buffer)>,
    /// Clipmap in composizione e prossima fetta (la composizione si spalma su
    /// `COMPOSE_SLABS` frame).
    composing: Option<(usize, u32)>,
    /// Box nel mondo e trasformazione di ogni istanza al frame prima: per
    /// ricomporre solo le clipmap toccate da quello che cambia.
    previous_instances: HashMap<Entity, (Vec3, Vec3, Mat4)>,
    pub scene_bind_group: Option<BindGroup>,
    /// Varianti del gruppo della scena per le passate che scrivono la luce.
    pub scene_bind_group_no_lighting: Option<BindGroup>,
    pub scene_bind_group_final_only: Option<BindGroup>,
    pub global_bind_group: Option<BindGroup>,
    /// Griglia di oggetti di ogni clipmap: (inizio, numero) per cella e indici.
    grid_lists: Vec<(Vec<u32>, Vec<u32>)>,
    grids_stale: bool,
    grid_cells_buffer: Buffer,
    grid_objects_buffer: Buffer,
    /// Tile 8×8 delle card catturate: 24 bit di indice della card, 4+4 di tile.
    pub tiles: Vec<u32>,
    pub tiles_revision: u64,
    /// Il bind group della composizione cambia con la clipmap.
    compose_bind_group: Option<BindGroup>,
    /// Statistiche per il log e la documentazione.
    pub brick_count: u32,
}

/// Cull grid di una vista.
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

/// Scrive `data` nel buffer, ricreandolo (più grande) se non ci sta.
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
        // Formato di storage garantito e filtrabile.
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
                // Surface cache: card, albedo, normale, emissivo, profondità.
                storage_buffer_read_only_sized(false, None),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: false }),
                // Luce della surface cache: diretta, indiretta (rgb9e5), finale.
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
                // Griglia di oggetti per clipmap (per trovare l'oggetto a un hit).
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
        assets: Vec::new(),
        free_assets: Vec::new(),
        indirection: Vec::new(),
        assets_buffer: storage_buffer(&device, "patina_sdf_assets", 1024),
        indirection_buffer: storage_buffer(&device, "patina_sdf_indirection", 1024),
        objects_buffer: storage_buffer(&device, "patina_sdf_objects", 1024),
        cards_buffer: storage_buffer(&device, "patina_surface_cache_cards", 1024),
        objects: Vec::new(),
        surface_revision: 0,
        scene_has_atlases: false,
        library_revision: 0,
        instances_revision: 0,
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
                depth_or_array_layers: ATLAS_BRICKS[2] * BRICK_SIZE,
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

    fn free_brick_count(&self) -> usize {
        self.free_bricks.len() + (ATLAS_CAPACITY - self.next_brick) as usize
    }

    fn allocate_brick(&mut self) -> Option<u32> {
        if let Some(slot) = self.free_bricks.pop() {
            return Some(slot);
        }
        (self.next_brick < ATLAS_CAPACITY).then(|| {
            self.next_brick += 1;
            self.next_brick - 1
        })
    }

    fn add_mesh(&mut self, queue: &RenderQueue, id: AssetId<Mesh>, data: &super::sdf::MeshData) {
        let mut chunks = Vec::with_capacity(data.chunks.len());
        for chunk in &data.chunks {
            match self.add_chunk(queue, &chunk.sdf) {
                Some(entry) => chunks.push(entry),
                None => {
                    for (asset, bricks) in chunks {
                        self.brick_count -= bricks.len() as u32;
                        self.free_bricks.extend(bricks);
                        self.free_assets.push(asset);
                    }
                    return;
                }
            }
        }
        self.meshes.insert(id, GpuMesh { chunks });
    }

    /// Carica il distance field di un pezzo: (asset, brick).
    fn add_chunk(&mut self, queue: &RenderQueue, sdf: &MeshSdf) -> Option<(u32, Vec<u32>)> {
        let (atlas, _) = self.atlas.as_ref()?;
        let atlas = atlas.clone();
        let count = sdf.brick_count();
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            match self.allocate_brick() {
                Some(slot) => slots.push(slot),
                None => {
                    warn!("patina: atlas dei distance field pieno, mesh saltata");
                    self.free_bricks.extend(slots);
                    return None;
                }
            }
        }
        upload_bricks(queue, &atlas, &slots, &sdf.brick_data);
        let offset = self.indirection.len() as u32;
        self.indirection.extend(sdf.indirection.iter().map(|&local| {
            if local == u32::MAX { u32::MAX } else { slots[local as usize] }
        }));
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

    fn remove_mesh(&mut self, id: AssetId<Mesh>) {
        if let Some(mesh) = self.meshes.remove(&id) {
            for (asset, bricks) in mesh.chunks {
                self.brick_count -= bricks.len() as u32;
                self.free_bricks.extend(bricks);
                self.free_assets.push(asset);
            }
            // L'indirezione resta (spazio perso finché non si ricompatta).
        }
    }
}

/// Copia i brick nell'atlas: i brick con slot consecutivi nella stessa riga
/// dell'atlas diventano una sola copia. Un `write_texture` per brick (512 byte)
/// con Sponza erano decine di migliaia di copie in un frame; con il validation
/// layer delle build debug il frame durava minuti.
fn upload_bricks(queue: &RenderQueue, atlas: &Texture, slots: &[u32], data: &[u8]) {
    const BRICK_BYTES: usize = (BRICK_SIZE * BRICK_SIZE * BRICK_SIZE) as usize;
    let side = BRICK_SIZE as usize;
    let mut start = 0;
    while start < slots.len() {
        let row = slots[start] / ATLAS_BRICKS[0];
        let mut end = start + 1;
        while end < slots.len() && slots[end] == slots[end - 1] + 1 && slots[end] / ATLAS_BRICKS[0] == row {
            end += 1;
        }
        let run = end - start;
        // Da [brick][z][y][x] a [z][y][brick][x].
        let mut packed = vec![0u8; run * BRICK_BYTES];
        for b in 0..run {
            let brick = &data[(start + b) * BRICK_BYTES..(start + b + 1) * BRICK_BYTES];
            for z in 0..side {
                for y in 0..side {
                    let source = (z * side + y) * side;
                    let target = (z * side + y) * side * run + b * side;
                    packed[target..target + side].copy_from_slice(&brick[source..source + side]);
                }
            }
        }
        let slot = slots[start];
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
        start = end;
    }
}

/// Brick caricati nell'atlas per frame: la libreria che arriva tutta insieme
/// dalla cache su disco si distribuisce su più frame.
const BRICKS_PER_FRAME: usize = 65_536;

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

    if gpu.library_revision != snapshot.library_revision {
        gpu.ensure_atlas(&device);
        let wanted: HashMap<AssetId<Mesh>, &std::sync::Arc<super::sdf::MeshData>> =
            snapshot.meshes.iter().map(|(id, data)| (*id, data)).collect();
        let stale: Vec<AssetId<Mesh>> = gpu.meshes.keys().filter(|id| !wanted.contains_key(*id)).copied().collect();
        for id in stale {
            gpu.remove_mesh(id);
        }
        let mut budget = BRICKS_PER_FRAME;
        let mut complete = true;
        let mut left_out = (0, 0);
        for (id, data) in &snapshot.meshes {
            if gpu.meshes.contains_key(id) {
                continue;
            }
            let count: usize = data.chunks.iter().map(|c| c.sdf.brick_count()).sum();
            // Chi non ci sta si salta prima di caricarne metà: riprovarci a ogni
            // frame costava 150 ms e memoria che non tornava più.
            if count > gpu.free_brick_count() {
                left_out = (left_out.0 + 1, left_out.1 + count);
                continue;
            }
            if count > budget && budget < BRICKS_PER_FRAME {
                complete = false;
                continue;
            }
            budget = budget.saturating_sub(count);
            gpu.add_mesh(&queue, *id, data);
        }
        let assets = bytemuck::cast_slice(&gpu.assets).to_vec();
        upload(&device, &queue, &mut gpu.assets_buffer, "patina_sdf_assets", &assets);
        let indirection = bytemuck::cast_slice(&gpu.indirection).to_vec();
        upload(&device, &queue, &mut gpu.indirection_buffer, "patina_sdf_indirection", &indirection);
        // Se il budget non è bastato si riprende al frame dopo.
        if complete {
            gpu.library_revision = snapshot.library_revision;
            if left_out.0 > 0 {
                let (meshes, bricks) = left_out;
                warn!("patina: atlas dei distance field pieno, {meshes} mesh senza luce indiretta ({bricks} brick)");
            }
        }
        gpu.scene_bind_group = None;
        scene_changed = true;
    }

    let surface_revision = surface.as_ref().map(|s| s.revision).unwrap_or(0);
    let instances_changed = scene_changed || gpu.instances_revision != snapshot.instances_revision;
    if instances_changed || gpu.surface_revision != surface_revision {
        gpu.surface_revision = surface_revision;
        let mut cards: Vec<GpuCard> = Vec::new();
        let mut tiles: Vec<u32> = Vec::new();
        let mut bounds: HashMap<Entity, (Vec3, Vec3, Mat4)> = HashMap::default();
        let datas: HashMap<AssetId<Mesh>, &std::sync::Arc<super::sdf::MeshData>> =
            snapshot.meshes.iter().map(|(id, data)| (*id, data)).collect();
        let mut objects = Vec::with_capacity(snapshot.instances.len());
        let mut cpu = Vec::with_capacity(snapshot.instances.len());
        for instance in &snapshot.instances {
            let Some(mesh) = gpu.meshes.get(&instance.mesh) else { continue };
            let Some(data) = datas.get(&instance.mesh).map(|data| (*data).clone()) else { continue };
            let m = instance.world_from_local;
            let (scale, _, _) = m.to_scale_rotation_translation();
            let scale = scale.abs();
            // Le card dell'entità sono quelle dei pezzi in fila.
            let list = surface.as_ref().and_then(|s| s.cards.get(&instance.entity));
            let mut card_cursor = 0usize;
            let mut entity_min = Vec3::splat(f32::MAX);
            let mut entity_max = Vec3::splat(f32::MIN);
            // Un oggetto per pezzo: stesso transform, distance field e card del pezzo.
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
                            // w: indice dell'oggetto (bit di un u32).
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
                "patina gpu: {} oggetti, {} card, {captured} catturate, rect fino a {max_x}×{max_y}",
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
            // Solo le clipmap che contengono qualcosa di aggiunto, tolto o mosso.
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
            // Gli indici degli oggetti cambiano: le griglie di tutte le clipmap si
            // ricostruiscono (sulla CPU, costa poco), il SDF solo dove serve.
            gpu.grids_stale = true;
        }
    }

    // Le clipmap seguono la camera Patina: si ricentrano quando la camera esce
    // di 1/8 dell'estensione dal centro, agganciate a una griglia di 1/16.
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
    // Una clipmap alla volta, a fette di 1/COMPOSE_SLABS per frame: la sporca
    // aggiornata da più tempo. Mentre si compone non è valida (i raggi usano
    // la clipmap più grossolana).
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
    // Griglie di oggetti: quella della clipmap in composizione, e tutte quando
    // gli indici degli oggetti sono cambiati.
    let mut grids_changed = false;
    for index in 0..GLOBAL_CLIPMAPS {
        let restart = gpu.composing == Some((index, 0));
        if gpu.grids_stale || restart || gpu.grid_lists[index].0.is_empty() {
            let (center, half) = (gpu.clipmaps[index].center, gpu.clipmaps[index].half_extent);
            gpu.grid_lists[index] = build_grid(&gpu.objects, center, half);
            grids_changed = true;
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
        // La fetta avanza solo quando `compose_global_sdf` l'ha davvero composta:
        // all'avvio pipeline e bind group possono non essere pronti, e una
        // clipmap segnata valida senza composizione restava vuota per sempre.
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

/// Oggetti per cella del cull grid: quanti ne scorrono i raggi negli shader.
const MAX_CULL_OBJECTS: u32 = 64;

/// Numero di slice del cull grid fino alla distanza di fine del trace delle card.
pub fn cull_slices() -> u32 {
    ((units::CARD_TRACE_END_DISTANCE_FROM_CAMERA).log2() * 4.0).max(0.0) as u32 + 1
}

struct CullProjection {
    /// Scala di proiezione in x e y.
    scale: Vec2,
    size: Vec2,
    tiles: UVec2,
    slices: u32,
}

/// Una slice del cull grid in costruzione; la memoria si riusa fra i frame.
#[derive(Default)]
struct CullSlice {
    counts: Vec<u32>,
    /// `MAX_CULL_OBJECTS` posti per cella.
    objects: Vec<u32>,
}

impl CullSlice {
    /// `spheres`: centro in spazio di vista, raggio allargato, indice; dalla più vicina.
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
            // Il rettangolo della sfera dentro la slice, non quello di tutta la
            // sfera: gli oggetti vicini alla camera non coprono più tutto lo
            // schermo in ogni slice.
            let near = slice_near.max(depth - r).max(0.05);
            let far = if last { (depth + r).max(near) } else { slice_far.min(depth + r).max(near) };
            // Raggio della sezione della sfera più grande dentro la slice.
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
            // Da NDC a pixel (y verso il basso).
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
        // Gli oggetti dal più vicino, in spazio di vista: le celle tengono i primi
        // MAX_CULL_OBJECTS, quanti ne guardano i raggi (gather e riflessioni).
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
        // Le slice sono indipendenti: una per task. Su Sponza (circa 1500 pezzi)
        // un thread solo ci metteva più di 4 ms per frame.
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

/// Griglia di oggetti di una clipmap (16³ celle): per cella (primo, numero) e
/// gli indici degli oggetti il cui box, allargato della banda, la tocca.
fn build_grid(objects: &[CpuObject], center: Vec3, half: f32) -> (Vec<u32>, Vec<u32>) {
    let band = 4.0 * 2.0 * half / GLOBAL_RESOLUTION as f32;
    let cell_size = 2.0 * half / COMPOSE_CELLS as f32;
    let corner = center - Vec3::splat(half);
    let cells = (COMPOSE_CELLS * COMPOSE_CELLS * COMPOSE_CELLS) as usize;
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); cells];
    for (i, object) in objects.iter().enumerate() {
        let lo = ((object.world_min - Vec3::splat(band) - corner) / cell_size).floor();
        let hi = ((object.world_max + Vec3::splat(band) - corner) / cell_size).floor();
        if hi.min_element() < 0.0 || lo.max_element() >= COMPOSE_CELLS as f32 {
            continue;
        }
        let lo = lo.max(Vec3::ZERO).as_uvec3();
        let hi = hi.min(Vec3::splat(COMPOSE_CELLS as f32 - 1.0)).as_uvec3();
        // Una cella entra solo se la superficie dell'oggetto è abbastanza vicina
        // al suo centro (R05-05): le mesh grandi coprono molte celle vuote.
        let cell_reach = 0.5 * cell_size * 3f32.sqrt() + band;
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let cell_center = corner + (Vec3::new(x as f32, y as f32, z as f32) + 0.5) * cell_size;
                    let local = object.local_from_world.transform_point3(cell_center);
                    let distance = object.sdf.chunks[object.chunk].sdf.sample(local.to_array());
                    // `sample` vale la banda fuori dal volume e lontano dalla
                    // superficie: serve il box per non scartare per sbaglio.
                    let band_local = object.sdf.chunks[object.chunk].sdf.band();
                    let near = if distance < band_local * 0.999 {
                        distance * object.scale_min <= cell_reach
                    } else {
                        let box_distance = super::core::bvh::Aabb {
                            min: object.sdf.chunks[object.chunk].sdf.volume_min,
                            max: object.sdf.chunks[object.chunk].sdf.volume_max(),
                        }
                        .distance_sq(local.to_array())
                        .sqrt()
                            * object.scale_min;
                        // Fuori dalla banda: la superficie dista almeno la banda (o il box).
                        box_distance.max(band_local * object.scale_min) <= cell_reach
                    };
                    if near {
                        lists[((z * COMPOSE_CELLS + y) * COMPOSE_CELLS + x) as usize].push(i as u32);
                    }
                }
            }
        }
    }
    let mut ranges = Vec::with_capacity(cells * 2);
    let mut flat = Vec::new();
    for list in &lists {
        ranges.push(flat.len() as u32);
        ranges.push(list.len() as u32);
        flat.extend_from_slice(list);
    }
    flat.push(0);
    (ranges, flat)
}
