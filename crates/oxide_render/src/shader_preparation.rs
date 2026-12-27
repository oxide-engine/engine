//! Shaders ready before they are needed (`docs/shader-preparation.md`).
//!
//! What the graphics card runs is made of a shader and of how it is used, and is known only when
//! something is drawn that way for the first time: compiling it then is a stutter, or an object
//! that shows up late. So the game writes down what it asked for, and at the next start asks for
//! all of it at once, before the level is seen. The text of each shader with everything it
//! imports is written down too: putting it together takes longer than the rest.
//!
//! The file of a project is made while it is developed and goes in the package of the game;
//! what a player's machine asks for besides that is added in the player's own folder.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::{Composed, ComposedShaders, PipelineCache, RecordedPipeline};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The file, in its folder and in the package of the game.
pub const FILE: &str = "shaders.oxshaders";

/// The shaders that the engine writes from a graph: they come with the material, the effect or
/// the ground they are for, so their text is kept too.
const WRITTEN_BY_THE_ENGINE: &[&str] = &["oxide_material_graph/", "oxide_particles/", "oxide_terrain/"];
/// What only the editor draws.
const OF_THE_EDITOR: &[&str] = &["oxide_remote/", "oxide_runtime/"];

/// After how many runs without being asked for something is forgotten.
const FORGOTTEN_AFTER: u16 = 40;
/// The same for what is written by the engine: while a material is edited each change is a new one.
const WRITTEN_FORGOTTEN_AFTER: u16 = 6;

/// For how many frames in a row, and for how long, nothing must be compiling or loading.
const QUIET_FRAMES: u32 = 10;
const QUIET_TIME: Duration = Duration::from_millis(300);
/// Something that never arrives does not keep the player out.
const STUCK: Duration = Duration::from_secs(15);
/// How often what is new is written.
const SAVE_EVERY: Duration = Duration::from_secs(3);

/// Where the shaders to prepare are. To be inserted before the renderer starts.
#[derive(Resource, Clone, Default)]
pub struct ShaderFiles {
    /// The file that came with the game.
    pub shipped: Option<Arc<Vec<u8>>>,
    /// The folder of the file that this machine writes.
    pub folder: Option<PathBuf>,
    /// Without what only the editor draws.
    pub game_only: bool,
}

/// How far the compilation of the shaders is, for a loading screen: in a UI document it is
/// `ShaderCompilation.fraction`, in Tarsia `shaders.progress()`.
///
/// It is over when `ready` is true: all that is known is compiled, and the level in view has
/// everything it needs. Then it stays true, whatever is compiled later.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct ShaderCompilation {
    /// How many there are. It can grow while the level loads.
    pub total: u32,
    pub done: u32,
    /// From 0 to 1. It never goes back.
    pub fraction: f32,
    /// `fraction` from 0 to 100, to be written.
    pub percent: u32,
    /// What was known from the runs before is compiled: the level can load.
    pub known_ready: bool,
    pub ready: bool,
    /// The level is not there yet: nothing is ready.
    pub level_to_come: bool,
}

impl ShaderCompilation {
    /// For another loading screen, in front of another level: `ready` is false until that one
    /// has everything it needs.
    pub fn start_again(&mut self) {
        *self = Self::default();
    }
}

/// A condition for systems: `.run_if(shaders_ready)`.
pub fn shaders_ready(compilation: Option<Res<ShaderCompilation>>) -> bool {
    compilation.is_none_or(|compilation| compilation.ready)
}

/// The shaders of what is in view and of what was drawn in the runs before are compiled.
#[derive(Message, Clone, Debug)]
pub struct ShadersReady;

/// What the two worlds tell each other.
#[derive(Default)]
struct Shared {
    total: usize,
    done: usize,
    at_work: usize,
    /// Frames drawn since the start.
    frames: u64,
    /// Shaders of the project that something waits for.
    missing: Vec<String>,
    /// Nobody is playing yet: as fast as possible.
    hurry: bool,
}

#[derive(Resource, Clone, Default)]
struct Link(Arc<Mutex<Shared>>);

impl Link {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct ShaderPreparationPlugin;

impl Plugin for ShaderPreparationPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ShaderCompilation>()
            .init_resource::<ShaderCompilation>()
            .init_resource::<ShaderFiles>()
            .add_message::<ShadersReady>()
            .add_systems(First, follow);
    }

    fn finish(&self, app: &mut App) {
        let files = app.world().resource::<ShaderFiles>().clone();
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            // Nobody draws: a dedicated server, a test.
            let compilation = ShaderCompilation { fraction: 1.0, percent: 100, known_ready: true, ready: true, ..default() };
            app.insert_resource(compilation);
            return;
        };
        let link = Link(Arc::new(Mutex::new(Shared { hurry: true, ..default() })));
        let folder = files.folder.clone();
        let reading = std::thread::Builder::new().name("Shaders file".into()).spawn(move || Kept::of(&files));
        render_app
            .insert_resource(link.clone())
            .insert_resource(Keeper { reading: reading.ok(), folder, ..default() })
            .add_systems(RenderStartup, start)
            .add_systems(Render, watch.in_set(RenderSystems::Cleanup));
        app.insert_resource(link);
    }
}

// ---------------------------------------------------------------------------------------------
// The file

struct Aged<T> {
    it: T,
    /// In how many runs in a row nobody asked for it.
    unused: u16,
    /// It came with the game.
    shipped: bool,
}

#[derive(Default)]
struct Kept {
    pipelines: HashMap<u128, Aged<RecordedPipeline>>,
    sources: BTreeMap<String, String>,
    composed: HashMap<u128, Aged<Composed>>,
}

/// The first part of the file, in JSON; the texts follow.
#[derive(Serialize, Deserialize, Default)]
struct Head {
    pipelines: Vec<(RecordedPipeline, u16)>,
    sources: BTreeMap<String, String>,
    composed: Vec<ComposedHead>,
}

#[derive(Serialize, Deserialize)]
struct ComposedHead {
    key: String,
    /// Of the text, in bytes.
    length: usize,
    modules: Vec<(String, String)>,
    unused: u16,
}

fn written_by_the_engine(shader: &str) -> bool {
    WRITTEN_BY_THE_ENGINE.iter().any(|prefix| shader.starts_with(prefix))
}

fn of_the_editor(pipeline: &RecordedPipeline) -> bool {
    pipeline.shaders().any(|shader| {
        let path = shader.strip_prefix("embedded://").unwrap_or(shader);
        OF_THE_EDITOR.iter().any(|prefix| path.starts_with(prefix))
    })
}

impl Kept {
    fn of(files: &ShaderFiles) -> Self {
        let mut kept = Self::default();
        if let Some(shipped) = &files.shipped {
            match Self::read(shipped, true) {
                Ok(shipped) => kept = shipped,
                Err(error) => warn!("the shaders that came with the game cannot be read: {error}"),
            }
        }
        if let Some(path) = files.folder.as_ref().map(|folder| folder.join(FILE))
            && let Ok(bytes) = std::fs::read(&path)
        {
            match Self::read(&bytes, false) {
                Ok(own) => kept.add(own),
                Err(error) => warn!("{} cannot be read, it is made again: {error}", path.display()),
            }
        }
        if files.game_only {
            kept.pipelines.retain(|_, pipeline| !of_the_editor(&pipeline.it));
        }
        kept
    }

    fn add(&mut self, other: Self) {
        for (key, pipeline) in other.pipelines {
            self.pipelines.entry(key).or_insert(pipeline);
        }
        for (key, composed) in other.composed {
            self.composed.entry(key).or_insert(composed);
        }
        self.sources.extend(other.sources);
    }

    fn read(bytes: &[u8], shipped: bool) -> std::io::Result<Self> {
        let broken = || std::io::Error::from(std::io::ErrorKind::InvalidData);
        let mut whole = Vec::new();
        zstd::Decoder::new(bytes)?.read_to_end(&mut whole)?;
        let (length, rest) = whole.split_first_chunk::<8>().ok_or_else(broken)?;
        let (head, mut texts) = rest.split_at_checked(u64::from_le_bytes(*length) as usize).ok_or_else(broken)?;
        let head: Head = serde_json::from_slice(head)?;
        let number = |text: &str| u128::from_str_radix(text, 16).map_err(|_| broken());
        let mut composed = HashMap::default();
        for it in head.composed {
            let (text, after) = texts.split_at_checked(it.length).ok_or_else(broken)?;
            texts = after;
            let modules = it.modules.into_iter().map(|(name, hash)| Ok((name, number(&hash)?))).collect::<std::io::Result<_>>()?;
            let text = Composed { wgsl: String::from_utf8(text.to_vec()).map_err(|_| broken())?, modules };
            composed.insert(number(&it.key)?, Aged { it: text, unused: it.unused.saturating_add(1), shipped });
        }
        let pipelines = head.pipelines.into_iter().map(|(it, unused)| (it.key(), Aged { it, unused: unused.saturating_add(1), shipped })).collect();
        Ok(Self { pipelines, sources: head.sources, composed })
    }

    /// What did not come with the game, and is still of use.
    fn write(&self) -> std::io::Result<Vec<u8>> {
        let mut head = Head::default();
        let mut texts = Vec::new();
        for pipeline in self.pipelines.values().filter(|pipeline| !pipeline.shipped) {
            let written = pipeline.it.shaders().any(written_by_the_engine);
            if pipeline.unused < if written { WRITTEN_FORGOTTEN_AFTER } else { FORGOTTEN_AFTER } {
                for shader in pipeline.it.shaders() {
                    if let Some(source) = self.sources.get(shader) {
                        head.sources.insert(shader.to_owned(), source.clone());
                    }
                }
                head.pipelines.push((pipeline.it.clone(), pipeline.unused));
            }
        }
        for (key, composed) in self.composed.iter().filter(|(_, composed)| !composed.shipped && composed.unused < WRITTEN_FORGOTTEN_AFTER) {
            head.composed.push(ComposedHead {
                key: format!("{key:x}"),
                length: composed.it.wgsl.len(),
                modules: composed.it.modules.iter().map(|(name, hash)| (name.clone(), format!("{hash:x}"))).collect(),
                unused: composed.unused,
            });
            texts.extend_from_slice(composed.it.wgsl.as_bytes());
        }
        let head = serde_json::to_vec(&head)?;
        let mut out = zstd::Encoder::new(Vec::new(), 3)?;
        out.write_all(&(head.len() as u64).to_le_bytes())?;
        out.write_all(&head)?;
        out.write_all(&texts)?;
        out.finish()
    }

}

fn save_in(folder: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    // Two games of the same project can be open: each writes a whole file.
    let new = folder.join(format!("{FILE}.{}", std::process::id()));
    std::fs::write(&new, bytes)?;
    std::fs::rename(&new, folder.join(FILE))
}

/// The composed shaders, for the renderer.
#[derive(Default)]
struct Store(Mutex<StoreInner>);

#[derive(Default)]
struct StoreInner {
    kept: Kept,
    changed: bool,
}

impl Store {
    fn lock(&self) -> std::sync::MutexGuard<'_, StoreInner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ComposedShaders for Store {
    fn get(&self, key: u128) -> Option<Composed> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let composed = inner.kept.composed.get_mut(&key)?;
        // One a run is written only when there is something else to write.
        composed.unused = 0;
        Some(composed.it.clone())
    }

    fn put(&self, key: u128, composed: &Composed) {
        let mut inner = self.lock();
        inner.kept.composed.insert(key, Aged { it: composed.clone(), unused: 0, shipped: false });
        inner.changed = true;
    }
}

// ---------------------------------------------------------------------------------------------
// The render world

#[derive(Resource, Default)]
struct Keeper {
    reading: Option<JoinHandle<Kept>>,
    folder: Option<PathBuf>,
    store: Arc<Store>,
    /// Pipelines asked for, at the last save.
    saved: usize,
    last_save: Option<Instant>,
    writing: Option<JoinHandle<()>>,
}

fn start(mut keeper: ResMut<Keeper>, mut cache: ResMut<PipelineCache>) {
    let Some(kept) = keeper.reading.take().and_then(|reading| reading.join().ok()) else { return };
    if !kept.pipelines.is_empty() {
        info!("shaders: {} to prepare, {} already put together", kept.pipelines.len(), kept.composed.len());
    }
    for (name, source) in &kept.sources {
        cache.prepare_source(name, source.clone());
    }
    cache.prepare(kept.pipelines.values().map(|pipeline| pipeline.it.clone()));
    keeper.store.lock().kept = kept;
    cache.keep_composed_shaders_in(keeper.store.clone());
}

fn watch(mut keeper: ResMut<Keeper>, mut cache: ResMut<PipelineCache>, link: Res<Link>) {
    let progress = cache.progress();
    {
        let mut shared = link.lock();
        shared.total = progress.total;
        shared.done = progress.done;
        shared.at_work = progress.at_work;
        shared.frames += 1;
        shared.missing.clear();
        let of_the_project = |name: &&str| !name.contains("://") && !written_by_the_engine(name);
        shared.missing.extend(cache.missing_shaders().filter(of_the_project).map(str::to_owned));
        cache.hurry(shared.hurry);
    }
    save(&mut keeper, &cache, progress.at_work > 0);
}

fn save(keeper: &mut Keeper, cache: &PipelineCache, busy: bool) {
    let Some(folder) = keeper.folder.clone() else { return };
    let changed = cache.asked() != keeper.saved || keeper.store.lock().changed;
    let soon = keeper.last_save.is_some_and(|last| last.elapsed() < SAVE_EVERY);
    if busy || soon || !changed || keeper.writing.as_ref().is_some_and(|writing| !writing.is_finished()) {
        return;
    }
    keeper.saved = cache.asked();
    keeper.last_save = Some(Instant::now());
    let mut new = false;
    {
        let mut inner = keeper.store.lock();
        new |= std::mem::take(&mut inner.changed);
        for pipeline in cache.recorded() {
            for shader in pipeline.shaders().filter(|shader| written_by_the_engine(shader)) {
                if !inner.kept.sources.contains_key(shader)
                    && let Some(source) = cache.source(shader)
                {
                    inner.kept.sources.insert(shader.to_owned(), source);
                }
            }
            let key = pipeline.key();
            let known = inner.kept.pipelines.get(&key);
            new |= known.is_none_or(|known| known.unused > 0 && !known.shipped);
            let shipped = known.is_some_and(|known| known.shipped);
            inner.kept.pipelines.insert(key, Aged { it: pipeline, unused: 0, shipped });
        }
    }
    if !new {
        return;
    }
    let store = keeper.store.clone();
    let write = move || {
        // Whoever compiles meanwhile does not wait for the disk.
        let bytes = store.lock().kept.write();
        if let Err(error) = bytes.and_then(|bytes| save_in(&folder, &bytes)) {
            debug!("the shaders cannot be written in {}: {error}", folder.display());
        }
    };
    keeper.writing = std::thread::Builder::new().name("Shaders file".into()).spawn(write).ok();
}

// ---------------------------------------------------------------------------------------------
// The main world

#[derive(Default)]
struct Following {
    quiet: u32,
    frames: u64,
    before: (usize, usize, usize, bool),
    moved: Option<Instant>,
    /// Shaders of the project that were loaded because something waits for them.
    shaders: HashMap<String, Handle<Shader>>,
}

fn follow(
    link: Option<Res<Link>>,
    mut compilation: ResMut<ShaderCompilation>,
    meshes: Query<&Mesh3d>,
    server: Option<Res<AssetServer>>,
    mut arrived: MessageReader<AssetEvent<Mesh>>,
    mut ready: MessageWriter<ShadersReady>,
    mut following: Local<Following>,
) {
    let Some(link) = link else { return };
    if compilation.ready {
        return;
    }
    let mut shared = link.lock();
    shared.hurry = true;
    if let Some(server) = &server {
        for name in shared.missing.drain(..) {
            following.shaders.entry(name).or_insert_with_key(|name| server.load(name.clone()));
        }
    }
    let loading = server.as_ref().map_or(0, |server| meshes.iter().filter(|mesh| server.load_state(&mesh.0).is_loading()).count());
    let drawn = shared.frames != following.frames;
    following.frames = shared.frames;
    let now = (shared.done, shared.total, loading, compilation.level_to_come);
    let arrived = arrived.read().filter(|event| matches!(event, AssetEvent::Added { .. })).count() > 0;
    if now != following.before || arrived {
        following.before = now;
        following.moved = Some(Instant::now());
        following.quiet = 0;
    } else if shared.at_work == 0 && loading == 0 && drawn {
        following.quiet += 1;
    }
    let still = following.moved.map_or(Duration::ZERO, |moved| moved.elapsed());
    let stuck = still > STUCK;
    let mut next = compilation.clone();
    next.total = shared.total as u32;
    next.done = shared.done as u32;
    next.fraction = next.fraction.max(shared.done as f32 / shared.total.max(1) as f32).min(0.99);
    // What was known does not wait for a level that is not there.
    let quiet = following.quiet >= QUIET_FRAMES && (next.level_to_come || still > QUIET_TIME);
    if quiet || stuck {
        if stuck {
            warn!("shaders: {} of {} are still missing, the game starts without", shared.total - shared.done, shared.total);
        }
        next.known_ready = true;
        if !next.level_to_come {
            next.ready = true;
            next.fraction = 1.0;
            shared.hurry = false;
            info!("shaders: {} ready", shared.done);
            ready.write(ShadersReady);
            *following = default();
        }
    }
    next.percent = (next.fraction * 100.0) as u32;
    compilation.set_if_neq(next);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composed(text: &str) -> Composed {
        Composed { wgsl: text.to_owned(), modules: vec![("bevy_pbr::utils".to_owned(), 7)] }
    }

    fn pipeline(shader: &str) -> RecordedPipeline {
        let stage = serde_json::json!({ "shader": shader, "defs": [{ "Bool": ["FOG", true] }, { "UInt": ["CASCADES", 4] }], "entry_point": "main", "constants": [["scale", 0.5]] });
        serde_json::from_value(serde_json::json!({
            "label": "test", "layout": [], "immediate_size": 0, "zero_initialize_workgroup_memory": true, "stages": { "Compute": stage },
        }))
        .unwrap()
    }

    fn kept(pipelines: &[&str], unused: u16) -> Kept {
        let mut kept = Kept::default();
        for name in pipelines {
            let it = pipeline(name);
            kept.pipelines.insert(it.key(), Aged { it, unused, shipped: false });
            kept.sources.insert((*name).to_owned(), format!("// {name}"));
        }
        kept.composed.insert(u128::MAX - 3, Aged { it: composed("fn è() {}"), unused, shipped: false });
        kept.composed.insert(9, Aged { it: composed(""), unused, shipped: false });
        kept
    }

    #[test]
    fn what_is_written_is_read_back() {
        let kept = kept(&["shaders/wave.wesl", "oxide_material_graph/m01.wesl"], 0);
        let read = Kept::read(&kept.write().unwrap(), false).unwrap();
        assert_eq!(read.pipelines.len(), 2);
        for (key, pipeline) in &kept.pipelines {
            assert_eq!((&read.pipelines[key].it, read.pipelines[key].unused), (&pipeline.it, 1), "one run older");
        }
        assert_eq!(read.composed[&(u128::MAX - 3)].it, composed("fn è() {}"));
        assert_eq!(read.composed[&9].it, composed(""));
        assert_eq!(read.sources.into_keys().collect::<Vec<_>>(), ["oxide_material_graph/m01.wesl", "shaders/wave.wesl"]);
    }

    #[test]
    fn what_nobody_asks_for_is_forgotten() {
        let written = |unused| {
            let mut names: Vec<String> = Kept::read(&kept(&["shaders/wave.wesl", "oxide_particles/s1.wesl"], unused).write().unwrap(), false)
                .unwrap()
                .pipelines
                .values()
                .flat_map(|pipeline| pipeline.it.shaders().map(str::to_owned).collect::<Vec<_>>())
                .collect();
            names.sort();
            names
        };
        assert_eq!(written(0).len(), 2);
        assert_eq!(written(WRITTEN_FORGOTTEN_AFTER), ["shaders/wave.wesl"]);
        assert!(written(FORGOTTEN_AFTER).is_empty());
    }

    #[test]
    fn what_came_with_the_game_is_not_written_again() {
        let shipped = Arc::new(kept(&["shaders/wave.wesl", "embedded://oxide_remote/grid.wesl"], 0).write().unwrap());
        let folder = std::env::temp_dir().join(format!("oxide_shaders_{}", std::process::id()));
        save_in(&folder, &kept(&["shaders/other.wesl"], 0).write().unwrap()).unwrap();
        let both = Kept::of(&ShaderFiles { shipped: Some(shipped), folder: Some(folder.clone()), game_only: true });
        assert_eq!(both.pipelines.len(), 2, "without what is of the editor");
        let own = Kept::read(&both.write().unwrap(), false).unwrap();
        assert_eq!(own.pipelines.values().flat_map(|pipeline| pipeline.it.shaders()).collect::<Vec<_>>(), ["shaders/other.wesl"]);
        assert!(own.composed.is_empty());
        std::fs::remove_file(folder.join(FILE)).unwrap();
        let _ = std::fs::remove_dir(&folder);
    }

    #[test]
    fn a_broken_file_is_not_the_end_of_the_game() {
        let bytes = kept(&["shaders/wave.wesl"], 0).write().unwrap();
        for end in [0, 3, bytes.len() / 2, bytes.len() - 1] {
            assert!(Kept::read(&bytes[..end], false).is_err(), "{end}");
        }
    }

    #[test]
    fn without_a_renderer_everything_is_ready() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), ShaderPreparationPlugin)).init_asset::<Mesh>();
        app.finish();
        app.update();
        assert!(app.world().resource::<ShaderCompilation>().ready);
    }

    #[test]
    fn it_is_ready_when_nothing_moves_and_the_level_is_there() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<Mesh>();
        let link = Link::default();
        app.init_resource::<ShaderCompilation>().add_message::<ShadersReady>().insert_resource(link.clone()).add_systems(First, follow);
        app.world_mut().resource_mut::<ShaderCompilation>().level_to_come = true;
        let frame = |done: usize, total: usize, app: &mut App| {
            let mut shared = link.lock();
            (shared.done, shared.total, shared.at_work) = (done, total, total - done);
            shared.frames += 1;
            drop(shared);
            app.update();
            app.world().resource::<ShaderCompilation>().clone()
        };
        let half = frame(50, 100, &mut app);
        assert_eq!((half.total, half.done, half.fraction, half.ready), (100, 50, 0.5, false));
        // More turn up: the bar waits, it does not go back.
        assert_eq!(frame(50, 200, &mut app).fraction, 0.5);
        let mut last = half;
        for _ in 0..QUIET_FRAMES + 2 {
            last = frame(200, 200, &mut app);
        }
        assert!(last.known_ready && !last.ready, "the level is to come");
        app.world_mut().resource_mut::<ShaderCompilation>().level_to_come = false;
        assert!(!frame(200, 200, &mut app).ready);
        std::thread::sleep(QUIET_TIME);
        for _ in 0..QUIET_FRAMES + 2 {
            last = frame(200, 200, &mut app);
        }
        assert!(last.ready);
        assert_eq!(last.fraction, 1.0);
        assert!(!link.lock().hurry);
    }

    #[test]
    fn the_systems_can_run() {
        let mut world = World::new();
        IntoSystem::into_system(start).initialize(&mut world);
        IntoSystem::into_system(watch).initialize(&mut world);
        IntoSystem::into_system(follow).initialize(&mut world);
    }
}
