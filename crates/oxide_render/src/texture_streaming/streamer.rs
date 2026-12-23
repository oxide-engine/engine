//! Which mips are on the GPU, and how they get there.

use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::io;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;

use super::ktx2::level_size;
use super::{StreamedFile, StreamingInput, StreamingShared, StreamingState, TextureState};
use crate::facet::FacetPageReader;

/// Frames a texture keeps the mips it wanted after nobody looks at it any more: what goes
/// behind a tree and comes back must not flicker.
const HOLD: u32 = 90;
/// Textures being read at once.
const READING: usize = 8;
const IO_THREADS: usize = 2;
/// Copies from a buffer to a texture want rows of blocks this far apart.
const ROW: usize = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
/// Frames between two looks at the pool, and at the state for whoever asks.
const PERIOD: u32 = 8;

struct Streamed {
    file: Arc<StreamedFile>,
    /// First level on the GPU.
    resident: u32,
    /// First level that is needed, and when it was last.
    wanted: u32,
    wanted_at: u32,
    /// Level being read or copied.
    loading: Option<u32>,
    /// Which loading of the asset this is: what was asked for an older one is thrown away.
    age: u32,
    failed: bool,
}

struct Job {
    id: AssetId<Image>,
    age: u32,
    file: Arc<StreamedFile>,
    level: u32,
}

/// Where a level is in the staging buffer.
struct Place {
    offset: u64,
    row_bytes: u32,
    width: u32,
    height: u32,
}

/// The levels of a texture from `level` on, in a buffer the GPU can copy from.
struct Ready {
    id: AssetId<Image>,
    age: u32,
    level: u32,
    levels: io::Result<(Buffer, Vec<Place>)>,
}

/// A texture being filled, a slice of rows at a time, from its smallest level.
struct Filling {
    id: AssetId<Image>,
    age: u32,
    level: u32,
    buffer: Buffer,
    places: Vec<Place>,
    texture: Texture,
    /// The next rows of blocks to copy.
    at: (usize, u32),
}

#[derive(Resource)]
pub(crate) struct TextureStreamer {
    textures: HashMap<AssetId<Image>, Streamed>,
    /// What Facet saw since the last frame: see [`TextureStreamer::saw`].
    seen: Vec<(AssetId<Image>, f32)>,
    jobs: Option<Sender<Job>>,
    ready: Mutex<Receiver<Ready>>,
    filling: VecDeque<Filling>,
    reading: usize,
    frame: u32,
    age: u32,
    measured: u32,
}

impl TextureStreamer {
    /// Without somewhere to read from, the textures stay as they loaded.
    pub(crate) fn new(source: Option<(Arc<dyn FacetPageReader>, RenderDevice)>) -> Self {
        let (results, ready) = channel();
        let jobs = source.map(|(source, device)| {
            let (jobs, queue) = channel::<Job>();
            let queue = Arc::new(Mutex::new(queue));
            for k in 0..IO_THREADS {
                let (queue, results, source, device) = (queue.clone(), results.clone(), source.clone(), device.clone());
                // The threads end when the streamer (and with it `jobs`) goes away.
                let spawned = std::thread::Builder::new().name(format!("texture-io-{k}")).spawn(move || {
                    loop {
                        let job = queue.lock().map_err(|_| ()).and_then(|queue| queue.recv().map_err(|_| ()));
                        let Ok(job) = job else { break };
                        let levels = read_levels(&job.file, job.level, &*source, &device);
                        if results.send(Ready { id: job.id, age: job.age, level: job.level, levels }).is_err() {
                            break;
                        }
                    }
                });
                if let Err(error) = spawned {
                    error!("texture streaming: {error}");
                }
            }
            jobs
        });
        Self {
            textures: HashMap::new(),
            seen: Vec::new(),
            jobs,
            ready: Mutex::new(ready),
            filling: VecDeque::new(),
            reading: 0,
            frame: 0,
            age: 0,
            measured: 0,
        }
    }

    /// Whether this is a texture whose mips are decided here: Facet measures only these.
    pub(crate) fn streams(&self, id: &AssetId<Image>) -> bool {
        self.textures.contains_key(id)
    }

    /// The shape of a texture as its materials see it, whatever is on the GPU now: the
    /// square root of the ratio of its sides.
    pub(crate) fn aspect(&self, id: &AssetId<Image>) -> Option<f32> {
        self.textures.get(id).map(|t| (t.file.ktx.width as f32 / t.file.ktx.height as f32).sqrt())
    }

    /// Somebody saw this texture: `need` is the base two logarithm of the part of it that
    /// is in a pixel.
    pub(crate) fn saw(&mut self, id: AssetId<Image>, need: f32) {
        self.seen.push((id, need));
    }

    /// Takes note of what the last frames needed.
    fn note(&mut self, input: &StreamingInput) {
        let frame = self.frame;
        let want = |textures: &mut HashMap<AssetId<Image>, Streamed>, id: &AssetId<Image>, need: f32| {
            let Some(texture) = textures.get_mut(id) else { return };
            let level = level_of(&texture.file, need);
            // Sharper at once, coarser only when nobody needed it for a while.
            if level <= texture.wanted || frame.wrapping_sub(texture.wanted_at) > HOLD {
                texture.wanted = level;
                texture.wanted_at = frame;
            }
        };
        for (id, need) in std::mem::take(&mut self.seen) {
            want(&mut self.textures, &id, need);
        }
        if input.measured != self.measured {
            self.measured = input.measured;
            for (id, need) in input.meshes.iter() {
                want(&mut self.textures, id, *need);
            }
        }
        for (id, texture) in &mut self.textures {
            if !input.settings.enabled || !input.known.contains(id) {
                (texture.wanted, texture.wanted_at) = (0, frame);
            } else if frame.wrapping_sub(texture.wanted_at) > HOLD {
                texture.wanted = texture.file.first;
            }
        }
    }

    /// The first level each texture is to have. Who has more than it needs keeps it as long
    /// as there is room; if what is needed does not fit, the largest give up a level first.
    fn targets(&self, pool: u64) -> Vec<(AssetId<Image>, u32)> {
        let mut targets: HashMap<AssetId<Image>, u32> = self.textures.iter().map(|(&id, t)| (id, t.wanted.min(t.resident))).collect();
        let memory = |id: &AssetId<Image>, level: u32| self.textures[id].file.ktx.memory(level);
        let mut total: u64 = targets.iter().map(|(id, &level)| memory(id, level)).sum();
        if total > pool {
            let mut spare: Vec<_> = self.textures.iter().filter(|(_, t)| t.wanted > t.resident).collect();
            spare.sort_by_key(|(_, t)| std::cmp::Reverse(self.frame.wrapping_sub(t.wanted_at)));
            for (id, texture) in spare {
                if total <= pool {
                    break;
                }
                total -= memory(id, texture.resident) - memory(id, texture.wanted);
                targets.insert(*id, texture.wanted);
            }
        }
        if total > pool {
            let mut largest: BinaryHeap<(u64, u32, AssetId<Image>)> =
                targets.iter().filter(|(id, level)| **level < self.textures[*id].file.first).map(|(&id, &level)| (memory(&id, level), level, id)).collect();
            while total > pool
                && let Some((bytes, level, id)) = largest.pop()
            {
                let less = memory(&id, level + 1);
                total -= bytes - less;
                targets.insert(id, level + 1);
                if level + 1 < self.textures[&id].file.first {
                    largest.push((less, level + 1, id));
                }
            }
        }
        targets.into_iter().collect()
    }

    /// Asks for what is missing: first what is furthest from what it should be.
    fn ask(&mut self, targets: Vec<(AssetId<Image>, u32)>) {
        let Some(jobs) = &self.jobs else { return };
        let mut missing: Vec<_> = targets
            .into_iter()
            .filter_map(|(id, level)| {
                let texture = &self.textures[&id];
                (level != texture.resident && texture.loading.is_none() && !texture.failed).then_some((id, level, texture.resident))
            })
            .collect();
        missing.sort_by_key(|&(_, level, resident)| std::cmp::Reverse(i64::from(resident) - i64::from(level)));
        for (id, level, _) in missing {
            if self.reading >= READING {
                break;
            }
            let Some(texture) = self.textures.get_mut(&id) else { continue };
            texture.loading = Some(level);
            self.reading += 1;
            let _ = jobs.send(Job { id, age: texture.age, file: texture.file.clone(), level });
        }
    }

    fn state(&self, pool: u64) -> StreamingState {
        let mut state = StreamingState { pool, ..default() };
        for texture in self.textures.values() {
            let ktx = &texture.file.ktx;
            let bytes = ktx.memory(texture.resident);
            state.resident += bytes;
            state.whole += ktx.memory(0);
            state.wanted += ktx.memory(texture.wanted);
            state.loading += u32::from(texture.loading.is_some());
            state.textures.push(TextureState {
                path: texture.file.path.clone(),
                size: (ktx.width, ktx.height),
                now: level_size(ktx.width, ktx.height, texture.resident),
                bytes,
            });
        }
        state.textures.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
        state
    }
}

/// The level to sample when a pixel holds `2^need` of the texture, one way and the other.
fn level_of(file: &StreamedFile, need: f32) -> u32 {
    let texels = 0.5 * (file.ktx.width as f32 * file.ktx.height as f32).log2();
    (texels + need).floor().clamp(0.0, file.first as f32) as u32
}

/// On a thread: reads the levels from `level` on and unpacks them in a buffer for the GPU.
fn read_levels(file: &StreamedFile, level: u32, source: &dyn FacetPageReader, device: &RenderDevice) -> io::Result<(Buffer, Vec<Place>)> {
    let ktx = &file.ktx;
    let bytes = source.read_range(&file.path, 0, ktx.end_of(level))?;
    let mut size = 0u64;
    let places: Vec<Place> = (level..ktx.levels.len() as u32)
        .map(|level| {
            let (width, height) = level_size(ktx.width, ktx.height, level);
            let row_bytes = (width.div_ceil(4) as usize * 16).next_multiple_of(ROW);
            let place = Place { offset: size, row_bytes: row_bytes as u32, width, height };
            size += (row_bytes * height.div_ceil(4) as usize) as u64;
            place
        })
        .collect();
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("texture_streaming_staging"),
        size,
        usage: BufferUsages::COPY_SRC,
        mapped_at_creation: true,
    });
    {
        let mut view = buffer.slice(..).get_mapped_range_mut().map_err(io::Error::other)?;
        let mut unpacked = vec![0u8; size as usize];
        for (k, place) in places.iter().enumerate() {
            let entry = ktx.levels[level as usize + k];
            let packed = bytes
                .get(entry.offset as usize..(entry.offset + entry.bytes) as usize)
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            let rows = place.height.div_ceil(4) as usize * place.row_bytes as usize;
            ktx.unpack(level + k as u32, packed, &mut unpacked[place.offset as usize..][..rows], place.row_bytes as usize)?;
        }
        view.copy_from_slice(&unpacked);
    }
    buffer.unmap();
    Ok((buffer, places))
}

/// Every frame, after Bevy prepared the textures and before anybody binds them.
pub(crate) fn stream(
    mut streamer: ResMut<TextureStreamer>,
    input: Res<StreamingInput>,
    shared: Res<StreamingShared>,
    mut images: ResMut<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let streamer = &mut *streamer;
    streamer.frame = streamer.frame.wrapping_add(1);
    for id in &input.gone {
        streamer.textures.remove(id);
    }
    for (id, file) in &input.loaded {
        streamer.age += 1;
        let first = file.first;
        streamer.textures.insert(
            *id,
            Streamed { file: file.clone(), resident: first, wanted: first, wanted_at: streamer.frame, loading: None, age: streamer.age, failed: false },
        );
    }
    streamer.note(&input);

    // What the threads have read.
    let ready: Vec<Ready> = streamer.ready.lock().map(|ready| ready.try_iter().collect()).unwrap_or_default();
    for ready in ready {
        streamer.reading -= 1;
        let Some(texture) = streamer.textures.get_mut(&ready.id).filter(|texture| texture.age == ready.age) else { continue };
        let Some(image) = images.get(ready.id) else {
            texture.loading = None;
            continue;
        };
        match ready.levels {
            Ok((buffer, places)) => {
                let (width, height) = (places[0].width, places[0].height);
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("streamed_texture"),
                    size: Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: places.len() as u32,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: image.texture_descriptor.format,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                let at = (places.len() - 1, 0);
                streamer.filling.push_back(Filling { id: ready.id, age: ready.age, level: ready.level, buffer, places, texture, at });
            }
            Err(error) => {
                (texture.loading, texture.failed) = (None, true);
                warn!("Texture streaming: {} stays at a lower resolution, {error}", texture.file.path);
            }
        }
    }

    // Some more rows of the ones on their way.
    let mut budget = u64::from(input.settings.upload_mib.max(1)) << 20;
    let mut encoder = None;
    let mut exchanged = Vec::new();
    while budget > 0
        && let Some(filling) = streamer.filling.front_mut()
    {
        let valid = streamer.textures.get(&filling.id).is_some_and(|texture| texture.age == filling.age);
        if !valid {
            streamer.filling.pop_front();
            continue;
        }
        let encoder = encoder.get_or_insert_with(|| {
            device.create_command_encoder(&CommandEncoderDescriptor { label: Some("texture_streaming") })
        });
        if copy_rows(filling, encoder, &mut budget) {
            exchanged.extend(streamer.filling.pop_front());
        }
    }
    if let Some(encoder) = encoder {
        queue.submit([encoder.finish()]);
    }
    let mut changed = Vec::new();
    for filling in exchanged {
        let (Some(texture), Some(image)) = (streamer.textures.get_mut(&filling.id), images.get_mut(filling.id)) else { continue };
        image.texture_descriptor.size = filling.texture.size();
        image.texture_descriptor.mip_level_count = filling.places.len() as u32;
        let view = image.texture_view_descriptor.clone().unwrap_or_default();
        image.texture_view = filling.texture.create_view(&view);
        image.texture = filling.texture;
        (texture.resident, texture.loading) = (filling.level, None);
        changed.push(filling.id);
    }

    let pool = u64::from(input.settings.pool_mib) << 20;
    let look = streamer.frame % PERIOD == 0;
    if look || !changed.is_empty() {
        let targets = streamer.targets(pool);
        streamer.ask(targets);
    }
    if (look || !changed.is_empty())
        && let Ok(mut shared) = shared.0.lock()
    {
        shared.changed.append(&mut changed);
        shared.state = streamer.state(pool);
    }
}

/// Copies rows until the budget or the texture ends; whether the texture is whole.
fn copy_rows(filling: &mut Filling, encoder: &mut CommandEncoder, budget: &mut u64) -> bool {
    loop {
        let (level, row) = filling.at;
        let place = &filling.places[level];
        let rows = place.height.div_ceil(4);
        let count = ((*budget / u64::from(place.row_bytes)) as u32).clamp(1, rows - row);
        // The sides of a copy are whole blocks, also in the levels smaller than one.
        encoder.copy_buffer_to_texture(
            TexelCopyBufferInfo {
                buffer: &filling.buffer,
                layout: TexelCopyBufferLayout {
                    offset: place.offset + u64::from(row) * u64::from(place.row_bytes),
                    bytes_per_row: Some(place.row_bytes),
                    rows_per_image: None,
                },
            },
            TexelCopyTextureInfo {
                texture: &filling.texture,
                mip_level: level as u32,
                origin: Origin3d { x: 0, y: row * 4, z: 0 },
                aspect: TextureAspect::All,
            },
            Extent3d { width: place.width.next_multiple_of(4), height: count * 4, depth_or_array_layers: 1 },
        );
        *budget = budget.saturating_sub(u64::from(count) * u64::from(place.row_bytes));
        filling.at.1 += count;
        if filling.at.1 == rows {
            if level == 0 {
                return true;
            }
            filling.at = (level - 1, 0);
        }
        if *budget == 0 {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::texture_streaming::START_SIZE;
    use crate::texture_streaming::ktx2::{KtxFile, tests::sample};

    fn id(k: u128) -> AssetId<Image> {
        AssetId::Uuid { uuid: bevy::asset::uuid::Uuid::from_u128(k) }
    }

    /// A streamer that holds square textures of these sizes, whole or just loaded.
    fn streamer(sizes: &[u32], whole: bool) -> TextureStreamer {
        let mut streamer = TextureStreamer::new(None);
        for (k, &size) in sizes.iter().enumerate() {
            let ktx = KtxFile::read_head(&sample(size, size, 145)).unwrap().unwrap();
            let first = ktx.level_for(START_SIZE);
            let resident = if whole { 0 } else { first };
            let file = Arc::new(StreamedFile { path: format!("{k}.ktx2"), ktx, first });
            let texture = Streamed { file, resident, wanted: first, wanted_at: 0, loading: None, age: 1, failed: false };
            streamer.textures.insert(id(k as u128), texture);
        }
        streamer
    }

    fn input(textures: u128) -> StreamingInput {
        StreamingInput { known: Arc::new((0..textures).map(id).collect()), ..default() }
    }

    fn target(streamer: &TextureStreamer, k: u128, pool: u64) -> u32 {
        streamer.targets(pool).into_iter().find(|(texture, _)| *texture == id(k)).unwrap().1
    }

    #[test]
    fn a_texture_gets_the_mip_of_the_pixels_that_see_it() {
        let mut streamer = streamer(&[1024], false);
        assert_eq!(streamer.textures[&id(0)].resident, 3, "128 texels");
        // A pixel holds a 512th of the texture: two texels, the second mip.
        streamer.saw(id(0), -9.0);
        streamer.note(&input(1));
        assert_eq!(target(&streamer, 0, u64::MAX), 1);
        // Another pixel sees it closer, and a third one farther: the closest wins.
        streamer.saw(id(0), -10.0);
        streamer.saw(id(0), -6.0);
        streamer.note(&input(1));
        assert_eq!(target(&streamer, 0, u64::MAX), 0);
    }

    #[test]
    fn a_mip_nobody_sees_stays_while_there_is_room() {
        let mut streamer = streamer(&[1024, 1024], true);
        streamer.frame = HOLD + 1;
        streamer.saw(id(0), -10.0);
        streamer.note(&input(2));
        assert_eq!((target(&streamer, 0, u64::MAX), target(&streamer, 1, u64::MAX)), (0, 0));
        let whole = streamer.textures[&id(0)].file.ktx.memory(0);
        // Room for one and a half: the one in view keeps its mips, the other goes back.
        assert_eq!((target(&streamer, 0, whole * 3 / 2), target(&streamer, 1, whole * 3 / 2)), (0, 3));
    }

    #[test]
    fn what_does_not_fit_loses_the_largest_mips_first() {
        let mut streamer = streamer(&[2048, 512], false);
        streamer.saw(id(0), -11.0);
        streamer.saw(id(1), -9.0);
        streamer.note(&input(2));
        let large = streamer.textures[&id(0)].file.ktx.memory(1);
        assert_eq!((target(&streamer, 0, large * 2), target(&streamer, 1, large * 2)), (1, 0));
        // However small the pool, nobody goes below what it loaded with.
        assert_eq!((target(&streamer, 0, 0), target(&streamer, 1, 0)), (4, 2));
    }

    #[test]
    fn textures_that_nobody_measures_and_those_of_a_game_without_streaming_are_whole() {
        let mut one = streamer(&[1024], false);
        one.note(&input(0));
        assert_eq!(target(&one, 0, u64::MAX), 0);
        let mut off = input(1);
        off.settings.enabled = false;
        let mut two = streamer(&[1024], false);
        two.note(&off);
        assert_eq!(target(&two, 0, u64::MAX), 0);
    }

    #[test]
    fn the_system_starts() {
        IntoSystem::into_system(stream).initialize(&mut World::new());
    }
}
