//! Texture streaming: a texture keeps on the GPU only the mips that are seen.
//!
//! The textures of the models (`.gltf`) load with their small mips alone, up to
//! [`START_SIZE`] texels: a level opens without waiting for the large ones. From then on
//! this module decides which mip each texture needs, reads it from the project's files (or
//! from the `.oxpak`) on threads of its own, and puts in the place of the texture a larger
//! or a smaller one. A mip that is not there yet is seen as blur, never as a hole.
//!
//! **What a texture needs** is measured where it is drawn:
//!
//! - in Facet by the GPU, on a pixel out of [`FEEDBACK_STEP`]² of the visibility buffer: the
//!   mip the material samples there, hidden surfaces excluded (`facet/texture_feedback.rs`);
//! - on ordinary meshes by the CPU, from the distance of the mesh and from how many texels
//!   of the texture there are in a metre of it (`density.rs`);
//! - a texture that nobody measures keeps all its mips.
//!
//! **The pool** (`r.streaming.pool_mib`) is how much memory they may take together. Mips
//! that are no longer seen stay as long as there is room, so turning back costs nothing;
//! when what is seen does not fit, the largest textures give up a mip first.
//!
//! **No hitches.** The reading, the decompression and the copy into the staging buffer
//! happen on the threads. The render thread only records copies, at most
//! `r.streaming.upload_mib` a frame, and exchanges the texture when it is whole.
//!
//! The file of an import is a KTX2 with every level compressed on its own ([`ktx2`]). The
//! asset reader asks [`StreamedTextures::open`] for the ones whose name ends as
//! `oxide_project::STREAMED_TEXTURE` says: whoever loads a texture by its plain name
//! (terrains, decals, the UI, material graphs, scripts) gets all of it.

mod density;
mod streamer;

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Mutex};

use bevy::asset::AssetMut;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::prepare_assets;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};

pub use crate::texture_files::ktx2;
use ktx2::{HEAD_BYTES, KtxFile, level_size};
pub(crate) use streamer::TextureStreamer;

/// The largest side of a texture when it loads.
pub const START_SIZE: u32 = 128;
/// One pixel out of this many, in both directions, says which mip it wants.
pub(crate) const FEEDBACK_STEP: u32 = 8;

/// A texture that streams: its file, and the level it loaded with.
#[derive(Debug)]
pub struct StreamedFile {
    /// The path the asset has in Bevy.
    pub path: String,
    pub ktx: KtxFile,
    /// The level the texture starts from when it loads.
    pub first: u32,
}

/// The textures that load with their small mips alone. The asset reader writes it, the
/// streaming reads it.
#[derive(Resource, Clone, Default)]
pub struct StreamedTextures(Arc<Mutex<HashMap<String, Arc<StreamedFile>>>>);

impl StreamedTextures {
    /// The bytes to load for the texture in `path`, whose file is `size` bytes long: a KTX2
    /// with its small mips. `None` if it is to be read whole, because it is small or
    /// because it is of a kind that does not stream.
    pub fn open(&self, path: &str, size: u64, read: impl Fn(u64, u64) -> io::Result<Vec<u8>>) -> io::Result<Option<Vec<u8>>> {
        // The file may have changed since the last time.
        self.0.lock().map_err(|_| io::Error::other("streamed textures"))?.remove(path);
        let head = read(0, size.min(HEAD_BYTES))?;
        let Some(ktx) = KtxFile::read_head(&head)? else { return Ok(None) };
        let first = whole_blocks(&ktx, ktx.level_for(START_SIZE));
        if first == 0 {
            return Ok(None);
        }
        let end = ktx.end_of(first);
        let bytes = if end <= head.len() as u64 { head } else { read(0, end)? };
        let tail = ktx.tail(&bytes, first)?;
        let file = Arc::new(StreamedFile { path: path.to_owned(), ktx, first });
        self.0.lock().map_err(|_| io::Error::other("streamed textures"))?.insert(path.to_owned(), file);
        Ok(Some(tail))
    }

    /// The paths of the textures that loaded with their small mips alone.
    pub fn paths(&self) -> Vec<String> {
        self.0.lock().map(|files| files.keys().cloned().collect()).unwrap_or_default()
    }

    fn get(&self, path: &str) -> Option<Arc<StreamedFile>> {
        self.0.lock().ok()?.get(path).cloned()
    }
}

/// The last level up to `wanted` that a texture may start from: the GPU wants the sides of
/// a compressed texture to be multiples of four.
fn whole_blocks(ktx: &KtxFile, wanted: u32) -> u32 {
    (0..=wanted)
        .take_while(|&level| {
            let (width, height) = level_size(ktx.width, ktx.height, level);
            width % 4 == 0 && height % 4 == 0
        })
        .last()
        .unwrap_or(0)
}

/// A texture changed on the GPU: whoever keeps a bind group with it must make it again.
/// Facet makes its own at every frame, and the materials Bevy draws are taken care of here.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureStreamed(pub AssetId<Image>);

/// How the streaming is doing, for the Profiler and for `r.streaming.list`.
#[derive(Clone, Debug, Default)]
pub struct StreamingState {
    /// The memory of the textures that stream, as they are now and if they were whole.
    pub resident: u64,
    pub whole: u64,
    /// What is seen would need this much.
    pub wanted: u64,
    pub pool: u64,
    /// Textures on their way.
    pub loading: u32,
    pub textures: Vec<TextureState>,
}

#[derive(Clone, Debug)]
pub struct TextureState {
    pub path: String,
    /// The size of the whole texture, and the size it has now.
    pub size: (u32, u32),
    pub now: (u32, u32),
    pub bytes: u64,
}

/// What passes between the main world and the renderer without an extraction.
#[derive(Resource, Clone, Default)]
pub struct StreamingShared(Arc<Mutex<Shared>>);

#[derive(Default)]
struct Shared {
    /// Textures exchanged in the last frames.
    changed: Vec<AssetId<Image>>,
    state: StreamingState,
}

impl StreamingShared {
    pub fn state(&self) -> StreamingState {
        self.0.lock().map(|shared| shared.state.clone()).unwrap_or_default()
    }
}

/// What the main world tells the streaming in a frame.
#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct StreamingInput {
    pub(crate) settings: crate::scalability::StreamingScalability,
    /// Textures just loaded (or loaded again).
    pub(crate) loaded: Vec<(AssetId<Image>, Arc<StreamedFile>)>,
    pub(crate) gone: Vec<AssetId<Image>>,
    /// The level the ordinary meshes in view need, and when it was measured.
    pub(crate) meshes: Arc<HashMap<AssetId<Image>, f32>>,
    pub(crate) measured: u32,
    /// Textures that only standard materials use: the others are not measured by anybody.
    pub(crate) known: Arc<HashSet<AssetId<Image>>>,
}

pub struct TextureStreamingPlugin;

impl Plugin for TextureStreamingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StreamedTextures>()
            .init_resource::<StreamingShared>()
            .init_resource::<StreamingInput>()
            .init_resource::<density::MeshDensities>()
            .add_message::<TextureStreamed>()
            .add_plugins(ExtractResourcePlugin::<StreamingInput>::default())
            .add_systems(PreUpdate, (tell_the_materials, refresh_materials).chain())
            .add_systems(
                PostUpdate,
                (density::measure_meshes, collect)
                    .chain()
                    .after(bevy::asset::AssetEventSystems)
                    .after(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
            );
        oxide_cvar::CommandAppExt::add_console_command(
            app,
            "r.streaming.list",
            "[count]",
            "The textures that load their large mips only when seen: how much memory they take, and the largest ones.",
            list,
        );
    }

    fn finish(&self, app: &mut App) {
        let shared = app.world().resource::<StreamingShared>().clone();
        let source = app.world().get_resource::<crate::facet::FacetPageSource>().map(|source| source.0.clone());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        let Some(device) = render_app.world().get_resource::<RenderDevice>().cloned() else { return };
        render_app
            .insert_resource(shared)
            .insert_resource(TextureStreamer::new(source.map(|source| (source, device))))
            .add_systems(Render, streamer::stream.in_set(RenderSystems::PrepareAssets).after(prepare_assets::<GpuImage>));
    }
}

/// The textures that loaded, and the ones the standard materials use.
fn collect(
    mut events: MessageReader<AssetEvent<Image>>,
    mut materials_changed: MessageReader<AssetEvent<StandardMaterial>>,
    server: Option<Res<AssetServer>>,
    files: Res<StreamedTextures>,
    materials: Option<Res<Assets<StandardMaterial>>>,
    custom: Option<Res<Assets<crate::materials::CustomMaterial>>>,
    graphs: Option<Res<Assets<crate::material_graph::GraphMaterialAsset>>>,
    scalability: Option<Res<crate::scalability::RenderScalability>>,
    mut input: ResMut<StreamingInput>,
) {
    let input = &mut *input;
    input.loaded.clear();
    input.gone.clear();
    if let Some(scalability) = scalability {
        input.settings = scalability.streaming.clone();
    }
    for event in events.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                let path = server.as_ref().and_then(|server| server.get_path(*id));
                if let Some(file) = path.and_then(|path| files.get(&path.path().to_string_lossy().replace('\\', "/"))) {
                    input.loaded.push((*id, file));
                }
            }
            AssetEvent::Removed { id } => input.gone.push(*id),
            _ => {}
        }
    }
    let mut changed = materials_changed.read().any(|event| !matches!(event, AssetEvent::LoadedWithDependencies { .. }));
    changed |= custom.as_ref().is_some_and(|custom| custom.is_changed()) || graphs.as_ref().is_some_and(|graphs| graphs.is_changed());
    if changed && let Some(materials) = materials {
        let mut known: HashSet<_> = materials.iter().flat_map(|(_, material)| textures_of(material)).collect();
        // The same texture in a material that nobody measures keeps all its mips.
        let custom = custom.iter().flat_map(|custom| custom.iter().flat_map(|(_, material)| textures_of(&material.base)));
        let graphs = graphs.iter().flat_map(|graphs| graphs.iter().flat_map(|(_, material)| textures_of(&material.base)));
        custom.chain(graphs).for_each(|texture| {
            known.remove(&texture);
        });
        input.known = Arc::new(known);
    }
}

fn list(world: &mut World, args: &[String]) -> Result<String, String> {
    let count = match args.first() {
        Some(count) => count.parse().map_err(|_| format!("Not a number: {count}"))?,
        None => 20usize,
    };
    let state = world.get_resource::<StreamingShared>().map(StreamingShared::state).unwrap_or_default();
    let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
    let mut out = format!(
        "{} textures, {:.0} MiB of {:.0} (pool {:.0}, seen {:.0}), {} on their way",
        state.textures.len(),
        mib(state.resident),
        mib(state.whole),
        mib(state.pool),
        mib(state.wanted),
        state.loading
    );
    for texture in state.textures.iter().take(count) {
        let ((width, height), (w, h)) = (texture.size, texture.now);
        out += &format!("\n{:7.1} MiB  {w}x{h} of {width}x{height}  {}", mib(texture.bytes), texture.path);
    }
    Ok(out)
}

/// The textures of a standard material that a glTF file gives it.
pub(crate) fn textures_of(material: &StandardMaterial) -> impl Iterator<Item = AssetId<Image>> + '_ {
    [
        &material.base_color_texture,
        &material.metallic_roughness_texture,
        &material.normal_map_texture,
        &material.emissive_texture,
        &material.occlusion_texture,
        &material.depth_map,
    ]
    .into_iter()
    .flatten()
    .map(|handle| handle.id())
}

fn tell_the_materials(shared: Res<StreamingShared>, mut messages: MessageWriter<TextureStreamed>) {
    let changed = shared.0.lock().map(|mut shared| std::mem::take(&mut shared.changed)).unwrap_or_default();
    messages.write_batch(changed.into_iter().map(TextureStreamed));
}

/// Bevy makes the bind group of a material once: a material whose texture was exchanged
/// counts as changed. Until then the old texture stays alive in the old bind group.
fn refresh_materials(
    mut messages: MessageReader<TextureStreamed>,
    in_use: Query<&MeshMaterial3d<StandardMaterial>, Without<crate::facet::FacetMesh3d>>,
    standard: Option<ResMut<Assets<StandardMaterial>>>,
    custom: Option<ResMut<Assets<crate::materials::CustomMaterial>>>,
) {
    let changed: HashSet<AssetId<Image>> = messages.read().map(|message| message.0).collect();
    if changed.is_empty() {
        return;
    }
    if let Some(mut standard) = standard {
        let in_use: HashSet<_> = in_use.iter().map(|material| material.id()).collect();
        let touched: Vec<_> =
            in_use.into_iter().filter(|&id| standard.get(id).is_some_and(|m| textures_of(m).any(|t| changed.contains(&t)))).collect();
        for id in touched {
            // Writing is what marks an asset as changed.
            standard.get_mut(id).map(AssetMut::into_inner);
        }
    }
    if let Some(mut custom) = custom {
        let touched: Vec<_> =
            custom.iter().filter(|(_, m)| textures_of(&m.base).any(|t| changed.contains(&t))).map(|(id, _)| id).collect();
        for id in touched {
            custom.get_mut(id).map(AssetMut::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::ktx2::tests::sample;

    #[test]
    fn a_texture_loads_with_its_small_mips() {
        let textures = StreamedTextures::default();
        let file = sample(1024, 512, 146);
        let furthest = std::cell::Cell::new(0);
        let read = |offset: u64, bytes: u64| {
            furthest.set(furthest.get().max(offset + bytes));
            Ok(file[offset as usize..(offset + bytes) as usize].to_vec())
        };
        let small = textures.open("a.stream.ktx2", file.len() as u64, read).unwrap().unwrap();
        let small = KtxFile::read_head(&small).unwrap().unwrap();
        assert_eq!((small.width, small.height), (START_SIZE, START_SIZE / 2));
        assert_eq!(textures.get("a.stream.ktx2").unwrap().first, 3);
        assert!(furthest.get() < file.len() as u64, "the large mips are not read");
        // The file becomes a small one: it is read whole, and it does not stream any more.
        let file = sample(64, 64, 146);
        let read = |offset: u64, bytes: u64| Ok(file[offset as usize..(offset + bytes) as usize].to_vec());
        assert!(textures.open("a.stream.ktx2", file.len() as u64, read).unwrap().is_none());
        assert!(textures.get("a.stream.ktx2").is_none());
    }

    #[test]
    fn a_texture_starts_from_a_mip_of_whole_blocks() {
        // 1000 → 500 → 250 is not a multiple of four.
        let ktx = KtxFile::read_head(&sample(1000, 1000, 145)).unwrap().unwrap();
        assert_eq!(whole_blocks(&ktx, ktx.level_for(START_SIZE)), 1);
    }

    #[test]
    fn the_systems_start() {
        IntoSystem::into_system(collect).initialize(&mut World::new());
        IntoSystem::into_system(tell_the_materials).initialize(&mut World::new());
        IntoSystem::into_system(refresh_materials).initialize(&mut World::new());
        IntoSystem::into_system(density::measure_meshes).initialize(&mut World::new());
    }
}
