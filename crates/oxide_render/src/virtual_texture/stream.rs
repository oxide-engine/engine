//! Streaming virtual textures: of a large texture only the tiles that are seen are on the GPU.
//!
//! The importer cuts the large levels of a virtual texture into tiles
//! ([`crate::texture_files::tiles`]); the texture itself keeps the small ones and is loaded
//! as any other. What does not know about tiles (Patina, the ray tracing, the mask of a
//! cutout) reads that one, and so does everybody while a tile is on its way.
//!
//! **A frame.**
//!
//! 1. The shaders write the tiles they would like, on a pixel out of 8×8
//!    ([`super::requests`]); the list comes back a few frames later.
//! 2. The tiles that are not there are read and unpacked by threads of their own, the coarse
//!    ones first.
//! 3. The ones that arrived go in the atlas of their format, at most `r.vt.upload_tiles` a
//!    frame, in place of the ones nobody asked for since the longest time.
//! 4. The page table follows ([`super::cache`]).
//!
//! **Memory.** `r.vt.pool_mib` is the most that the atlases take, whatever the textures are:
//! one for colours and data (BC7), one for normals (BC5). When what is seen does not fit,
//! everything gives up a part of a level, and gets it back when there is room.
//!
//! **Who reads it.** `virtual_texture.wesl`, with a number per texture
//! ([`VirtualTextures::reserve`]): the materials of Facet, the graph materials and the
//! standard materials of the ordinary meshes ([`super::standard`]). A material may mix
//! virtual and ordinary textures.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use bevy::image::{ImageAddressMode, ImageSampler};
use bevy::math::UVec2;
use bevy::prelude::*;
use bevy::render::extract_resource::ExtractResource;
use bevy::render::render_resource::binding_types::{sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d_array};
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue};
use bevy::render::RenderApp;

use super::cache::{Grid, MAX_SLOTS, Page, PageCache, SLOT, Shape, SpaceId};
use super::requests::Requests;
use super::{VirtualTextureShared, stats_of};
use crate::facet::FacetPageReader;
use crate::scalability::VirtualTextureScalability;
use crate::texture_files::tiles::{Place, TILE_ROW_BYTES, TileFile};
use crate::texture_streaming::FEEDBACK_STEP;

/// Tiles per side and per layer of an atlas (`SLOTS` in `virtual_texture.wesl`).
const SLOTS: u32 = 15;
const LAYER_SLOTS: u32 = SLOTS * SLOTS;
const ATLAS_SIDE: u32 = SLOTS * SLOT;
/// Bytes of a layer: a byte per texel in both formats.
const LAYER_BYTES: u64 = (ATLAS_SIDE * ATLAS_SIDE) as u64;
/// Layers any GPU of ours gives a texture.
const MAX_LAYERS: u32 = 256;

/// Words of a descriptor (`DESCRIPTOR` in `virtual_texture.wesl`); the first one is the header.
const DESCRIPTOR: usize = 16;
/// Numbers a texture may have: twelve bits in the materials of Facet.
pub const MAX_VIRTUAL_TEXTURES: u32 = 4095;

const IO_THREADS: usize = 3;
/// Tiles being read at once: more would only make a camera that turns wait for what it does
/// not see any more.
const READING: usize = 96;
/// Frames a tile that was read waits for the coarser one that goes under it.
const PATIENCE: u32 = 60;

/// The tiles of a texture that was loaded.
#[derive(Debug)]
pub struct VirtualFile {
    /// The path the asset has in Bevy.
    pub path: String,
    /// The number of the texture in the shaders, from 1.
    pub index: u32,
    pub tiles: TileFile,
}

impl VirtualFile {
    /// A normal map in BC5: the third component is to be worked out.
    pub(crate) fn has_two_components(&self) -> bool {
        Pool::of(self.tiles.format) == Pool::Normal
    }
}

/// The virtual textures that are loaded, by their image.
#[derive(Resource, Default)]
pub(crate) struct LoadedVirtualTextures(pub(crate) HashMap<AssetId<Image>, Arc<VirtualFile>>);

#[derive(Default)]
struct Registry {
    /// The processed textures (`a.ktx2`) that have tiles.
    tiled: HashSet<String>,
    /// By the path the asset has in Bevy.
    known: HashMap<String, Known>,
    last: u32,
}

/// A texture keeps its number after it is gone, as a material that is being made may already
/// have it: another one takes it only when there are no more.
struct Known {
    index: u32,
    /// `None` until it is loaded.
    file: Option<Arc<VirtualFile>>,
    gone: bool,
}

/// The virtual textures of the project, and the number of each one that is used.
#[derive(Resource, Clone, Default)]
pub struct VirtualTextures {
    registry: Arc<Mutex<Registry>>,
    /// Grows when the atlases or the page table are others: see [`Self::generation`].
    pub(super) generation: Arc<AtomicU32>,
}

impl VirtualTextures {
    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The processed textures (`a.ktx2`) of the project that have tiles next to them.
    /// Whether they are others than before.
    pub fn set_tiled(&self, textures: impl IntoIterator<Item = String>) -> bool {
        let mut registry = self.lock();
        let registry = &mut *registry;
        let tiled = textures.into_iter().collect();
        if tiled == registry.tiled {
            return false;
        }
        registry.tiled = tiled;
        // The ones that are ordinary textures again.
        for (path, known) in &mut registry.known {
            if known.file.is_some() && !processed(path).is_some_and(|texture| registry.tiled.contains(&texture)) {
                known.file = None;
            }
        }
        true
    }

    pub fn is_tiled(&self, texture: &str) -> bool {
        self.lock().tiled.contains(texture)
    }

    /// The number of the texture loaded from `path`, for the shaders: 0 if there is none left.
    /// The texture may still have to load: until then only its small levels are read.
    pub fn reserve(&self, path: &str) -> u32 {
        let mut registry = self.lock();
        if let Some(known) = registry.known.get_mut(path) {
            known.gone = false;
            return known.index;
        }
        let index = if registry.last < MAX_VIRTUAL_TEXTURES {
            registry.last += 1;
            registry.last
        } else {
            let old = registry.known.iter().find(|(_, known)| known.gone).map(|(path, _)| path.clone());
            let Some(old) = old.and_then(|path| registry.known.remove(&path)) else {
                warn_once!("more than {MAX_VIRTUAL_TEXTURES} virtual textures in use: the others keep only their small levels");
                return 0;
            };
            old.index
        };
        registry.known.insert(path.to_owned(), Known { index, file: None, gone: false });
        index
    }

    /// Reads what the file of the tiles says; `path` is the one the texture is loaded from.
    pub fn open(&self, path: &str, read: impl Fn(u64, u64) -> io::Result<Vec<u8>>) -> io::Result<()> {
        let tiles = TileFile::open(read)?;
        let index = self.reserve(path);
        if let Some(known) = self.lock().known.get_mut(path) {
            known.file = Some(Arc::new(VirtualFile { path: path.to_owned(), index, tiles }));
        }
        Ok(())
    }

    fn file(&self, path: &str) -> Option<Arc<VirtualFile>> {
        self.lock().known.get(path)?.file.clone()
    }

    /// The paths of the virtual textures that are loaded.
    pub fn paths(&self) -> Vec<String> {
        self.lock().known.iter().filter(|(_, known)| known.file.is_some()).map(|(path, _)| path.clone()).collect()
    }

    /// The texture is gone, unless it was loaded again in the meantime.
    fn release(&self, file: &Arc<VirtualFile>) {
        if let Some(known) = self.lock().known.get_mut(&file.path)
            && known.file.as_ref().is_none_or(|now| Arc::ptr_eq(now, file))
        {
            known.file = None;
            known.gone = true;
        }
    }

    /// It changes when who has the atlases in a bind group must make it again.
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Relaxed)
    }
}

/// What the main world tells the streaming in a frame.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct VirtualInput {
    settings: VirtualTextureScalability,
    /// Textures just loaded, or loaded again, with the sides where they do not repeat.
    loaded: Vec<(AssetId<Image>, Arc<VirtualFile>, [bool; 2])>,
    gone: Vec<AssetId<Image>>,
    /// The view mode (`Ground.view` in `ground.wesl`), 0 for none.
    view: u32,
}

/// The virtual textures that loaded, and the ones that are gone.
pub(crate) fn collect(
    mut events: MessageReader<AssetEvent<Image>>,
    server: Option<Res<AssetServer>>,
    images: Option<Res<Assets<Image>>>,
    textures: Res<VirtualTextures>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    active: Option<Res<crate::visualize::ActiveVisualization>>,
    mut input: ResMut<VirtualInput>,
    mut files: ResMut<LoadedVirtualTextures>,
) {
    let input = &mut *input;
    input.loaded.clear();
    input.gone.clear();
    if let Some(scalability) = scalability {
        input.settings = scalability.vt.clone();
    }
    input.view = active.and_then(|active| active.0).map_or(0, super::view_number);
    let forget = |id: AssetId<Image>, files: &mut LoadedVirtualTextures, input: &mut VirtualInput| {
        if let Some(file) = files.0.remove(&id) {
            textures.release(&file);
            input.gone.push(id);
        }
    };
    for event in events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                let path = server.as_ref().and_then(|server| server.get_path(*id));
                let file = path.and_then(|path| textures.file(&path.path().to_string_lossy().replace('\\', "/")));
                match (file, files.0.contains_key(id)) {
                    (Some(file), true) if files.0.get(id).is_some_and(|known| Arc::ptr_eq(known, &file)) => {}
                    (Some(file), _) => {
                        let clamped = images.as_ref().and_then(|images| images.get(*id)).map_or([false; 2], |image| clamped(&image.sampler));
                        files.0.insert(*id, file.clone());
                        input.loaded.push((*id, file, clamped));
                    }
                    // An ordinary texture again.
                    (None, true) => forget(*id, &mut files, input),
                    (None, false) => {}
                }
            }
            AssetEvent::Removed { id } if files.0.contains_key(id) => forget(*id, &mut files, input),
            _ => {}
        }
    }
}

/// The sides where a texture does not repeat.
fn clamped(sampler: &ImageSampler) -> [bool; 2] {
    let ImageSampler::Descriptor(sampler) = sampler else { return [false; 2] };
    [sampler.address_mode_u, sampler.address_mode_v].map(|mode| matches!(mode, ImageAddressMode::ClampToEdge | ImageAddressMode::ClampToBorder))
}

/// Which atlas the tiles of a format go in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Pool {
    Color,
    Normal,
}

impl Pool {
    const ALL: [Self; 2] = [Self::Color, Self::Normal];

    /// From the `VkFormat` of the file.
    fn of(format: u32) -> Self {
        if format == 141 { Self::Normal } else { Self::Color }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Color => "Textures",
            Self::Normal => "Normal maps",
        }
    }

    fn format(self) -> TextureFormat {
        match self {
            Self::Color => TextureFormat::Bc7RgbaUnorm,
            Self::Normal => TextureFormat::Bc5RgUnorm,
        }
    }
}

/// The layers that both atlases may have together.
fn budget_layers(pool_mib: u32) -> u32 {
    ((u64::from(pool_mib) << 20) / LAYER_BYTES).max(2) as u32
}

/// The layers of the two atlases, out of the ones that the textures in use would fill if they
/// were whole: the larger share is for who has more, but none is left without. An atlas grows
/// by doubling, as every change makes the materials again.
fn layers_for(tiles: [u32; 2], pool_mib: u32) -> [u32; 2] {
    let budget = budget_layers(pool_mib);
    let whole = tiles.map(|tiles| tiles.div_ceil(LAYER_SLOTS));
    let grown = |layers: u32| if layers == 0 { 0 } else { layers.next_power_of_two() };
    let most = |layers: u32| layers.min(MAX_LAYERS).min(MAX_SLOTS / LAYER_SLOTS);
    let [color, normal] = whole.map(grown);
    if color + normal <= budget {
        return [color, normal].map(most);
    }
    // Two thirds for the colours, unless one of the two needs less.
    let share = [budget - budget / 3, budget / 3];
    let color_gets = if normal <= share[1] { budget - normal } else { share[0] }.min(color);
    [color_gets, (budget - color_gets).min(normal)].map(most)
}

/// The atlas of a format.
struct Atlas {
    layers: u32,
    texture: Option<Texture>,
}

struct Streamed {
    file: Arc<VirtualFile>,
    space: SpaceId,
    pool: Pool,
    clamped: [bool; 2],
}

struct Job {
    space: SpaceId,
    page: Page,
    file: Arc<VirtualFile>,
    place: Place,
}

struct Ready {
    space: SpaceId,
    page: Page,
    file: Arc<VirtualFile>,
    blocks: io::Result<Vec<u8>>,
    /// The frame it arrived.
    since: u32,
}

#[derive(Resource)]
pub(crate) struct TileStreamer {
    cache: PageCache,
    atlases: [Atlas; 2],
    textures: HashMap<AssetId<Image>, Streamed>,
    /// The texture that owns a space, to throw away what was read for another one.
    owners: HashMap<SpaceId, u32>,
    requests: Requests,
    jobs: Option<Sender<Job>>,
    ready: Mutex<Receiver<Ready>>,
    reading: HashSet<(SpaceId, Page)>,
    /// Tiles that were read and wait for room, or for the coarser one.
    waiting: Vec<Ready>,
    failed: HashSet<(u32, Page)>,
    /// The descriptors are to be written again, and the whole page table.
    dirty: bool,
    whole: bool,
    bias: [f32; 2],
    frame: u32,
    view: u32,
    generation: Arc<AtomicU32>,
}

/// What the materials without virtual textures bind.
#[derive(Resource)]
pub struct NoVirtualTextures(pub(crate) VirtualTextureBindings);

/// What the shaders bind: the same for all the materials.
#[derive(Resource)]
pub struct VirtualTextureBindings {
    /// The header, the descriptors and the page table.
    words: Buffer,
    /// Descriptors there is room for, header included, and words of the table.
    room: [u32; 2],
    /// The colours read as sRGB, the same as they are, the normals.
    views: [TextureView; 3],
    sampler: Sampler,
    requests: Buffer,
}

/// The binding of the words in a material; the others follow (`virtual_texture.wesl`).
pub(crate) const FIRST_MATERIAL_BINDING: u32 = 152;
/// The same in the group 0 of Facet.
pub(crate) const FIRST_FACET_BINDING: u32 = 60;

impl VirtualTextureBindings {
    /// For the materials without virtual textures: bound in place of the atlases, that would
    /// otherwise stay alive in their bind groups after they grew.
    pub(crate) fn nothing(device: &RenderDevice) -> Self {
        let atlases = Pool::ALL.map(|_| Atlas { layers: 0, texture: None });
        Self::new(device, [1, 1], &atlases, &Requests::new(device, "no_virtual_texture_requests", 1))
    }

    fn new(device: &RenderDevice, room: [u32; 2], atlases: &[Atlas; 2], requests: &Requests) -> Self {
        let words = device.create_buffer(&BufferDescriptor {
            label: Some("virtual_texture_words"),
            size: u64::from(room[0] * DESCRIPTOR as u32 + room[1].max(1)) * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("virtual_texture_sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            anisotropy_clamp: 8,
            ..default()
        });
        let nothing = |format| atlas_texture(device, 0, format);
        let texture = |pool: Pool| atlases[pool as usize].texture.clone().unwrap_or_else(|| nothing(pool.format()));
        let view = |texture: &Texture, format| {
            texture.create_view(&TextureViewDescriptor { format: Some(format), dimension: Some(TextureViewDimension::D2Array), ..default() })
        };
        let (color, normal) = (texture(Pool::Color), texture(Pool::Normal));
        let views = [view(&color, TextureFormat::Bc7RgbaUnormSrgb), view(&color, TextureFormat::Bc7RgbaUnorm), view(&normal, TextureFormat::Bc5RgUnorm)];
        Self { words, room, views, sampler, requests: requests.buffer.clone() }
    }

    /// The bindings of a layout, from `first` on.
    pub(crate) fn layout(first: u32, stages: ShaderStages) -> Vec<BindGroupLayoutEntry> {
        let layers = || texture_2d_array(TextureSampleType::Float { filterable: true });
        BindGroupLayoutEntries::with_indices(
            stages,
            (
                (first, storage_buffer_read_only_sized(false, None)),
                (first + 1, layers()),
                (first + 2, layers()),
                (first + 3, layers()),
                (first + 4, sampler(SamplerBindingType::Filtering)),
                (first + 5, storage_buffer_sized(false, None)),
            ),
        )
        .to_vec()
    }

    /// What goes in them.
    pub(crate) fn entries(&self, first: u32) -> [BindGroupEntry<'_>; 6] {
        let entry = |k: u32, resource| BindGroupEntry { binding: first + k, resource };
        [
            entry(0, self.words.as_entire_binding()),
            entry(1, BindingResource::TextureView(&self.views[0])),
            entry(2, BindingResource::TextureView(&self.views[1])),
            entry(3, BindingResource::TextureView(&self.views[2])),
            entry(4, BindingResource::Sampler(&self.sampler)),
            entry(5, self.requests.as_entire_binding()),
        ]
    }

    /// The same for the bind group of a material of Bevy.
    pub(crate) fn unprepared(&self) -> Vec<(u32, UnpreparedBindingResource)> {
        let layers = |view: &TextureView| UnpreparedBindingResource::TextureView(TextureViewDimension::D2Array, view.clone());
        let resources = [
            UnpreparedBindingResource::Buffer(self.words.clone()),
            layers(&self.views[0]),
            layers(&self.views[1]),
            layers(&self.views[2]),
            UnpreparedBindingResource::Sampler(SamplerBindingType::Filtering, self.sampler.clone()),
            UnpreparedBindingResource::Buffer(self.requests.clone()),
        ];
        (FIRST_MATERIAL_BINDING..).zip(resources).collect()
    }
}

fn atlas_texture(device: &RenderDevice, layers: u32, format: TextureFormat) -> Texture {
    let side = if layers == 0 { 4 } else { ATLAS_SIDE };
    device.create_texture(&TextureDescriptor {
        label: Some("virtual_texture_atlas"),
        size: Extent3d { width: side, height: side, depth_or_array_layers: layers.max(1) },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        view_formats: if format == TextureFormat::Bc7RgbaUnorm { &[TextureFormat::Bc7RgbaUnormSrgb] } else { &[] },
    })
}

impl TileStreamer {
    /// Without somewhere to read from, a virtual texture stays at its small levels.
    pub(crate) fn new(source: Option<Arc<dyn FacetPageReader>>, device: &RenderDevice, generation: Arc<AtomicU32>) -> Self {
        let (results, ready) = channel();
        let jobs = source.map(|source| {
            let (jobs, queue) = channel::<Job>();
            let queue = Arc::new(Mutex::new(queue));
            for k in 0..IO_THREADS {
                let (queue, results, source) = (queue.clone(), results.clone(), source.clone());
                // The threads end when the streamer (and with it `jobs`) goes away.
                let spawned = std::thread::Builder::new().name(format!("tile-io-{k}")).spawn(move || {
                    loop {
                        let job = queue.lock().map_err(|_| ()).and_then(|queue| queue.recv().map_err(|_| ()));
                        let Ok(Job { space, page, file, place }) = job else { break };
                        let blocks = tiles_path(&file.path)
                            .ok_or_else(|| io::ErrorKind::NotFound.into())
                            .and_then(|path| source.read_range(&path, place.offset, place.bytes))
                            .and_then(|bytes| place.unpack(&bytes));
                        if results.send(Ready { space, page, file, blocks, since: 0 }).is_err() {
                            break;
                        }
                    }
                });
                if let Err(error) = spawned {
                    error!("virtual textures: {error}");
                }
            }
            jobs
        });
        let mut cache = PageCache::default();
        for _ in Pool::ALL {
            cache.add_pool(1);
        }
        Self {
            cache,
            atlases: Pool::ALL.map(|_| Atlas { layers: 0, texture: None }),
            textures: HashMap::new(),
            owners: HashMap::new(),
            requests: Requests::new(device, "virtual_texture_requests", 1),
            jobs,
            ready: Mutex::new(ready),
            reading: HashSet::new(),
            waiting: Vec::new(),
            failed: HashSet::new(),
            dirty: true,
            whole: true,
            bias: [0.0; 2],
            frame: 0,
            view: 0,
            generation,
        }
    }

    pub(crate) fn bindings(&self, device: &RenderDevice) -> VirtualTextureBindings {
        VirtualTextureBindings::new(device, [1, 1], &self.atlases, &self.requests)
    }

    /// The number of a texture in the shaders, 0 if it is an ordinary one.
    pub(crate) fn index(&self, id: AssetId<Image>) -> u32 {
        self.textures.get(&id).map_or(0, |texture| texture.file.index)
    }

    /// Whether there is anything to ask for.
    pub(crate) fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }

    fn remove(&mut self, id: AssetId<Image>) {
        if let Some(gone) = self.textures.remove(&id) {
            self.cache.remove_space(gone.space);
            self.owners.remove(&gone.space);
            self.failed.retain(|(index, _)| *index != gone.file.index);
            self.dirty = true;
        }
    }

    fn add(&mut self, id: AssetId<Image>, file: Arc<VirtualFile>, clamped: [bool; 2]) {
        self.remove(id);
        let pool = Pool::of(file.tiles.format);
        let grid = Grid::new(UVec2::new(file.tiles.width, file.tiles.height), file.tiles.levels);
        let space = self.cache.add_space(Shape::Grid(grid), pool as usize);
        self.owners.insert(space, file.index);
        self.textures.insert(id, Streamed { file, space, pool, clamped });
        self.dirty = true;
    }

    /// The atlases, the table and the requests as large as they must be. Whether the
    /// materials must bind them again.
    fn make_room(&mut self, settings: &VirtualTextureScalability, bindings: &mut VirtualTextureBindings, device: &RenderDevice, queue: &RenderQueue) -> bool {
        let mut tiles = [0u32; 2];
        for texture in self.textures.values() {
            let all = &mut tiles[texture.pool as usize];
            *all = all.saturating_add(texture.file.tiles.count());
        }
        let mut layers = layers_for(tiles, settings.pool_mib);
        // An atlas that is larger than it must be stays so while there is room for both:
        // textures that go away often come back.
        let had = [0, 1].map(|k| self.atlases[k].layers.max(layers[k]));
        if tiles != [0; 2] && had.iter().sum::<u32>() <= budget_layers(settings.pool_mib) {
            layers = had;
        }
        let mut others = false;
        for pool in Pool::ALL {
            let atlas = &mut self.atlases[pool as usize];
            let (had, wanted) = (atlas.layers, layers[pool as usize]);
            if wanted == had {
                continue;
            }
            others = true;
            let texture = (wanted > 0).then(|| atlas_texture(device, wanted, pool.format()));
            if wanted > had
                && let (Some(old), Some(new)) = (&atlas.texture, &texture)
            {
                // The tiles that are there stay where they are.
                let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("virtual_texture_grows") });
                encoder.copy_texture_to_texture(
                    old.as_image_copy(),
                    new.as_image_copy(),
                    Extent3d { width: ATLAS_SIDE, height: ATLAS_SIDE, depth_or_array_layers: had },
                );
                queue.submit([encoder.finish()]);
                self.cache.grow_pool(pool as usize, wanted * LAYER_SLOTS);
            } else {
                self.cache.resize_pool(pool as usize, (wanted * LAYER_SLOTS).max(1));
            }
            *atlas = Atlas { layers: wanted, texture };
        }
        let last = self.textures.values().map(|texture| texture.file.index + 1).max().unwrap_or(1);
        let words = self.cache.table().len() as u32;
        let mut room = bindings.room;
        if last > room[0] {
            room[0] = last.next_power_of_two().max(256);
        }
        if words > room[1] {
            room[1] = words.next_power_of_two().max(1 << 15);
        }
        if room != bindings.room {
            others = true;
        }
        if !self.requests.holds(room[1]) {
            self.requests = Requests::new(device, "virtual_texture_requests", room[1]);
        }
        if others {
            *bindings = VirtualTextureBindings::new(device, room, &self.atlases, &self.requests);
            (self.dirty, self.whole) = (true, true);
        }
        others
    }

    /// The tiles that arrived go in the atlas, `budget` at most.
    fn install(&mut self, mut budget: u32, queue: &RenderQueue) {
        let arrived: Vec<Ready> = self.ready.lock().map(|ready| ready.try_iter().collect()).unwrap_or_default();
        for mut tile in arrived {
            self.reading.remove(&(tile.space, tile.page));
            if let Err(error) = &tile.blocks {
                if self.failed.insert((tile.file.index, tile.page)) {
                    warn!("virtual texture {}: a tile cannot be read and stays blurred, {error}", tile.file.path);
                }
                continue;
            }
            tile.since = self.frame;
            self.waiting.push(tile);
        }
        // The coarse ones first: a finer one is seen only over them.
        self.waiting.sort_by_key(|tile| std::cmp::Reverse(tile.page.level));
        for tile in std::mem::take(&mut self.waiting) {
            let known = self.owners.get(&tile.space) == Some(&tile.file.index);
            if !known || self.cache.is_resident(tile.space, tile.page) {
                continue;
            }
            let placed = if budget > 0 { self.cache.place(tile.space, tile.page) } else { None };
            let (Some(placed), Ok(blocks)) = (placed, &tile.blocks) else {
                if self.frame.wrapping_sub(tile.since) < PATIENCE {
                    self.waiting.push(tile);
                }
                continue;
            };
            budget -= 1;
            let Some(atlas) = &self.atlases[Pool::of(tile.file.tiles.format) as usize].texture else { continue };
            let at = placed.slot % LAYER_SLOTS;
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: atlas,
                    mip_level: 0,
                    origin: Origin3d { x: at % SLOTS * SLOT, y: at / SLOTS * SLOT, z: placed.slot / LAYER_SLOTS },
                    aspect: TextureAspect::All,
                },
                blocks,
                TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(TILE_ROW_BYTES), rows_per_image: Some(SLOT / 4) },
                Extent3d { width: SLOT, height: SLOT, depth_or_array_layers: 1 },
            );
        }
    }

    /// Asks the threads for what is missing, the coarse tiles first.
    fn read(&mut self) {
        let Some(jobs) = &self.jobs else { return };
        let files: HashMap<SpaceId, &Arc<VirtualFile>> = self.textures.values().map(|texture| (texture.space, &texture.file)).collect();
        for (space, page) in self.cache.missing() {
            if self.reading.len() + self.waiting.len() >= READING {
                break;
            }
            let Some(file) = files.get(&space) else { continue };
            let waits = self.waiting.iter().any(|tile| tile.space == space && tile.page == page);
            if waits || self.reading.contains(&(space, page)) || self.failed.contains(&(file.index, page)) {
                continue;
            }
            let Some(place) = file.tiles.index(page.level, page.x as u32, page.y as u32).and_then(|index| file.tiles.place(index)) else { continue };
            self.reading.insert((space, page));
            let _ = jobs.send(Job { space, page, file: Arc::clone(file), place });
        }
    }

    /// The header and the descriptors.
    fn descriptors(&self, room: u32) -> Vec<u32> {
        let mut words = vec![0u32; room as usize * DESCRIPTOR];
        for texture in self.textures.values() {
            let at = texture.file.index as usize * DESCRIPTOR;
            if let Some(descriptor) = words.get_mut(at..at + DESCRIPTOR) {
                descriptor.copy_from_slice(&descriptor_of(&texture.file.tiles, texture.space.first(), texture.clamped, self.bias[texture.pool as usize]));
            }
        }
        words
    }
}

/// Five numbers of textures in two words (`vt_packed` in `virtual_texture.wesl`).
pub(crate) fn pack(numbers: [u32; 5]) -> [u32; 2] {
    let [a, b, c, d, e] = numbers.map(|number| number & 0xfff);
    [a | b << 12 | c << 24, c >> 8 | d << 4 | e << 16]
}

/// The processed texture (`a.ktx2`) behind the path one was loaded from, that may have a
/// version (`@3/a.stream.ktx2`).
fn processed(path: &str) -> Option<String> {
    let path = match path.strip_prefix('@').and_then(|rest| rest.split_once('/')) {
        Some((version, path)) if version.bytes().all(|digit| digit.is_ascii_digit()) => path,
        _ => path,
    };
    Some(format!("{}.ktx2", path.strip_suffix(".stream.ktx2").or_else(|| path.strip_suffix(".ktx2"))?))
}

/// The name that loads only the small levels of a processed texture (`a.ktx2` →
/// `a.stream.ktx2`, `oxide_project::STREAMED_TEXTURE`).
pub(crate) fn small_path(path: &str) -> String {
    format!("{}.stream.ktx2", path.strip_suffix(".ktx2").unwrap_or(path))
}

/// The path of the tiles of a texture, from the one it was loaded from.
fn tiles_path(path: &str) -> Option<String> {
    let stem = path.strip_suffix(".stream.ktx2").or_else(|| path.strip_suffix(".ktx2"))?;
    Some(format!("{stem}.vt"))
}

/// `VirtualTexture` in `virtual_texture.wesl`. `first`: where its pages begin in the table.
fn descriptor_of(tiles: &TileFile, first: u32, clamped: [bool; 2], bias: f32) -> [u32; DESCRIPTOR] {
    let kind = match tiles.format {
        146 => 0,
        145 => 1,
        _ => 2,
    };
    let mut out = [0; DESCRIPTOR];
    out[0] = tiles.width;
    out[1] = tiles.height;
    out[2] = tiles.levels | kind << 8 | u32::from(clamped[0]) << 16 | u32::from(clamped[1]) << 17;
    out[3] = bias.to_bits();
    let mut at = first;
    for level in 0..tiles.levels {
        out[4 + level as usize] = at;
        at += tiles.pages(level).iter().product::<u32>();
    }
    out[14] = tiles.columns | tiles.rows << 16;
    out
}

/// The header: the pixel of each square that asks, the view mode, where the table begins.
fn header(frame: u32, view: u32, table: u32) -> [u32; DESCRIPTOR] {
    // All the pixels of a square in as many frames, each far from the one before.
    let k = frame.wrapping_mul(37) % (FEEDBACK_STEP * FEEDBACK_STEP);
    let mut out = [0; DESCRIPTOR];
    out[..3].copy_from_slice(&[k % FEEDBACK_STEP | (k / FEEDBACK_STEP) << 8, view, table]);
    out
}

/// Every frame, before anybody binds the atlases.
pub(crate) fn stream(
    mut streamer: ResMut<TileStreamer>,
    mut bindings: ResMut<VirtualTextureBindings>,
    input: Res<VirtualInput>,
    shared: Option<Res<VirtualTextureShared>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let streamer = &mut *streamer;
    let had = !streamer.is_empty();
    for id in &input.gone {
        streamer.remove(*id);
    }
    for (id, file, clamped) in &input.loaded {
        streamer.add(*id, file.clone(), *clamped);
    }
    let looked = std::mem::replace(&mut streamer.view, input.view) != input.view;
    if streamer.is_empty() && !had && !looked {
        return;
    }
    streamer.frame = streamer.frame.wrapping_add(1);
    if streamer.make_room(&input.settings, &mut bindings, &device, &queue) {
        streamer.generation.fetch_add(1, Ordering::Relaxed);
    }
    streamer.cache.begin_frame();
    for index in streamer.requests.read(&device) {
        streamer.cache.ask(index);
    }
    streamer.install(input.settings.upload_tiles.max(1), &queue);
    streamer.read();
    for pool in Pool::ALL {
        let bias = streamer.cache.balance(pool as usize);
        if std::mem::replace(&mut streamer.bias[pool as usize], bias) != bias {
            streamer.dirty = true;
        }
        if let Some(shared) = &shared {
            let atlas = &streamer.atlases[pool as usize];
            let stats = streamer.cache.stats(pool as usize);
            shared.write(pool.name(), (atlas.layers > 0).then(|| stats_of(&stats, u64::from(atlas.layers) * LAYER_BYTES)));
        }
    }

    let table = bindings.room[0] * DESCRIPTOR as u32;
    let changes = streamer.cache.take_changes();
    if std::mem::take(&mut streamer.dirty) {
        queue.write_buffer(&bindings.words, 0, bytemuck::cast_slice(&streamer.descriptors(bindings.room[0])));
    }
    if std::mem::take(&mut streamer.whole) {
        let mut whole = streamer.cache.table().to_vec();
        whole.resize(bindings.room[1] as usize, 0);
        queue.write_buffer(&bindings.words, u64::from(table) * 4, bytemuck::cast_slice(&whole));
    } else {
        for run in changes {
            queue.write_buffer(&bindings.words, (u64::from(table) + run.start as u64) * 4, bytemuck::cast_slice(&streamer.cache.table()[run]));
        }
    }
    queue.write_buffer(&bindings.words, 0, bytemuck::cast_slice(&header(streamer.frame, input.view, table)));
}

/// Before the first shader that asks, and after the last one.
pub(crate) fn clear_requests(streamer: Res<TileStreamer>, mut ctx: RenderContext) {
    if !streamer.is_empty() {
        streamer.requests.clear(&mut ctx);
    }
}

pub(crate) fn copy_requests(mut streamer: ResMut<TileStreamer>, mut ctx: RenderContext) {
    if !streamer.is_empty() {
        streamer.requests.copy(&mut ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture_files::ktx2::tests::sample;
    use crate::texture_files::tiles::Set;

    fn tiles(side: u32) -> TileFile {
        let bytes = Set::one(sample(side, side, 146)).cut().unwrap().unwrap().tiles;
        TileFile::open(|offset, len| Ok(bytes[offset as usize..(offset + len) as usize].to_vec())).unwrap()
    }

    #[test]
    fn a_texture_keeps_its_number() {
        let textures = VirtualTextures::default();
        textures.set_tiled(["wall.ktx2".to_owned(), "roof.ktx2".to_owned()]);
        assert!(textures.is_tiled("wall.ktx2") && !textures.is_tiled("floor.ktx2"));
        let wall = "@2/wall.stream.ktx2";
        assert_eq!((textures.reserve(wall), textures.reserve(wall), textures.reserve("roof.stream.ktx2")), (1, 1, 2));
        assert!(textures.file(wall).is_none(), "not loaded yet");
        let bytes = Set::one(sample(1024, 1024, 146)).cut().unwrap().unwrap().tiles;
        let read = |offset: u64, len: u64| Ok(bytes[offset as usize..(offset + len) as usize].to_vec());
        textures.open(wall, read).unwrap();
        let old = textures.file(wall).unwrap();
        assert_eq!((old.index, old.tiles.width, textures.paths()), (1, 1024, vec![wall.to_owned()]));
        // Loaded again before the old one is gone.
        textures.open(wall, read).unwrap();
        textures.release(&old);
        let now = textures.file(wall).unwrap();
        textures.release(&now);
        assert!(textures.file(wall).is_none());
        assert_eq!(textures.reserve(wall), 1);
        // The switch was turned off.
        textures.open(wall, read).unwrap();
        textures.set_tiled(["roof.ktx2".to_owned()]);
        assert!(textures.file(wall).is_none());
    }

    #[test]
    fn the_numbers_of_what_is_gone_are_used_again_at_the_end() {
        let textures = VirtualTextures::default();
        for k in 0..MAX_VIRTUAL_TEXTURES {
            textures.reserve(&k.to_string());
        }
        assert_eq!(textures.reserve("one more"), 0);
        let file = Arc::new(VirtualFile { path: "7".into(), index: 8, tiles: tiles(1024) });
        textures.release(&file);
        assert_eq!((textures.reserve("one more"), textures.reserve("another")), (8, 0));
    }

    #[test]
    fn the_descriptor_says_where_each_level_is() {
        let file = tiles(2048);
        let words = descriptor_of(&file, 100, [true, false], 0.5);
        assert_eq!(words[..4], [2048, 2048, 2 | 1 << 16, 0.5f32.to_bits()]);
        assert_eq!(words[4..7], [100, 100 + 256, 0]);
        assert_eq!(words[14], 1 | 1 << 16);
        // The same numbers as the page cache.
        let mut cache = PageCache::default();
        let pool = cache.add_pool(8);
        cache.add_space(Shape::Grid(Grid::new(UVec2::splat(128), 1)), pool);
        let space = cache.add_space(Shape::Grid(Grid::new(UVec2::splat(2048), 2)), pool);
        let words = descriptor_of(&file, space.first(), [false; 2], 0.0);
        cache.begin_frame();
        cache.ask(words[5] + 3 * 8 + 2);
        assert_eq!(cache.missing(), [(space, Page { level: 1, x: 2, y: 3 })]);
    }

    #[test]
    fn the_atlases_share_the_memory() {
        let mib = |layers: u32| (u64::from(layers) * LAYER_BYTES).div_ceil(1 << 20) as u32;
        assert_eq!(layers_for([0, 0], 256), [0, 0]);
        assert_eq!(layers_for([200, 0], 256), [1, 0], "no more than what the textures fill");
        assert_eq!(layers_for([700, 300], 256), [4, 2]);
        assert_eq!(layers_for([100_000, 100_000], mib(30)), [20, 10]);
        assert_eq!(layers_for([100_000, 0], mib(30)), [30, 0], "nobody else needs it");
        assert_eq!(layers_for([100_000, 400], mib(30)), [28, 2]);
        assert_eq!(layers_for([400, 100_000], mib(30)), [2, 28]);
        assert!(layers_for([u32::MAX, u32::MAX], 32768).iter().all(|&layers| layers <= MAX_LAYERS && layers * LAYER_SLOTS <= MAX_SLOTS));
    }

    #[test]
    fn five_numbers_fit_in_two_words() {
        let numbers = [4095, 1, 0xabc, 2048, 77];
        let [x, y] = pack(numbers);
        // As `vt_packed` reads them.
        assert_eq!([x & 0xfff, x >> 12 & 0xfff, x >> 24 | (y & 0xf) << 8, y >> 4 & 0xfff, y >> 16 & 0xfff], numbers);
    }

    #[test]
    fn the_tiles_are_next_to_the_texture() {
        assert_eq!(tiles_path("@2/props/oak.stream.ktx2").as_deref(), Some("@2/props/oak.vt"));
        assert_eq!(tiles_path("oak.ktx2").as_deref(), Some("oak.vt"));
        assert_eq!(tiles_path("oak.png"), None);
        assert_eq!(processed("@2/props/oak.stream.ktx2").as_deref(), Some("props/oak.ktx2"));
        assert_eq!(processed("@mine/oak.ktx2").as_deref(), Some("@mine/oak.ktx2"));
    }

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(collect).initialize(&mut World::new());
        IntoSystem::into_system(stream).initialize(&mut World::new());
        IntoSystem::into_system(clear_requests).initialize(&mut World::new());
        IntoSystem::into_system(copy_requests).initialize(&mut World::new());
    }
}
