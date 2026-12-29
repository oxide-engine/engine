//! Saves: the world of a game in slots on disk.
//!
//! - **What is saved**, and what is not, is in [`world`]: what play changed, nothing of what
//!   is in the level and in the actors. A component that the others see
//!   ([`share`](oxide_net::ShareAppExt::share)) and one of the game are saved by themselves.
//!   [`Saveable`] marks any other object, and gives it a name of its own if it needs one.
//! - **Who saves.** Whoever decides what happens: the game played alone, who hosts a match, a
//!   server. On the machine of a player who joined a save is refused.
//! - **What is not loaded** of a large world keeps its changes too ([`left`]).
//! - **The people** of the world have their things under their identity ([`players`]): also
//!   who is away.
//! - Reading the world is on the main thread; encoding, writing (atomic), reading, decoding
//!   and migrations run in the IO pool. Results arrive as [`SaveFinished`] and
//!   [`LoadFinished`] messages and are also in [`SaveStatus`].
//! - A save of an older version of the game's data ([`SaveSettings::data_version`]) goes
//!   through the game's [`SaveMigrations`] before being applied; a newer one is rejected.
//! - [`SaveSettings::autosave_minutes`] saves by itself, a little at every frame.
//!
//! ```ignore
//! fn quick_save(keys: Res<ButtonInput<KeyCode>>, mut save: MessageWriter<SaveRequest>) {
//!     if keys.just_pressed(KeyCode::F5) {
//!         save.write(SaveRequest::save("quick"));
//!     }
//! }
//! ```

mod file;
mod left;
mod players;
mod world;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use oxide_platform::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::tasks::{IoTaskPool, Task, block_on, futures_lite::future};
use oxide_net::{Role, has_authority};
use serde::{Deserialize, Serialize};

pub use file::{SaveFile, SavedEntity, SavedPlayer, SavedValues, SlotInfo, write_atomic};
pub use left::{HangsFrom, LeftBehind, arrive, leave, remembers};
pub use players::AwayPlayers;
#[cfg(feature = "online")]
pub(crate) use players::remember;
pub(crate) use players::forget;
pub use world::{AsMade, WorldHooks, id_by_name, name_by_id};

use crate::flow::GameState;
use world::Memory;

/// The slot of the saves that the game makes by itself.
pub const AUTOSAVE_SLOT: &str = "autosave";

/// How long a frame may work at the next automatic save.
const AUTOSAVE_SLICE: Duration = Duration::from_millis(1);

/// An entity to save.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Saveable {
    /// Stable identity in the save; empty = the entity's `Name`.
    pub id: String,
}

impl Saveable {
    pub fn with_id(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }
}

/// Where and how to save.
#[derive(Resource, Clone, Debug)]
pub struct SaveSettings {
    /// Folder of the slots (`<slot>.oxsave`).
    pub directory: PathBuf,
    /// Version of the game's data: it must be raised when the saved components
    /// change in an incompatible way, together with a migration.
    pub data_version: u32,
    /// On loading, destroys the `Saveable` entities that the save does not
    /// contain. Those that a level or an actor made are always right without it.
    pub despawn_missing: bool,
    /// Every how many minutes of play the world is saved by itself; 0: never.
    pub autosave_minutes: f32,
    /// Where: [`AUTOSAVE_SLOT`], or the slot of the world that a server keeps.
    pub autosave_slot: String,
}

impl Default for SaveSettings {
    fn default() -> Self {
        Self { directory: PathBuf::from("saves"), data_version: 1, despawn_missing: false, autosave_minutes: 0.0, autosave_slot: AUTOSAVE_SLOT.into() }
    }
}

/// Which types end up in saves (same criterion as the
/// hot-restart policy of `oxide_runtime`).
#[derive(Resource, Clone, Debug)]
pub struct SavePolicy {
    /// Engine types to save anyway.
    pub include: HashSet<String>,
    /// Types never to save.
    pub exclude: HashSet<String>,
    /// Prefixes of the type paths considered "engine".
    pub engine_prefixes: Vec<String>,
}

impl Default for SavePolicy {
    fn default() -> Self {
        let mut include: HashSet<String> =
            [Transform::type_path(), Visibility::type_path()].into_iter().map(str::to_owned).collect();
        include.extend(crate::persistent_type_paths().into_iter().map(str::to_owned));
        Self {
            include,
            exclude: [
                Saveable::type_path(),
                // How the game is made, not what happened in it.
                crate::flow::GameMode::type_path(),
                // Of the match as it goes on, not of the world.
                "oxide_gameplay::player::ControlledBy",
                "oxide_gameplay::player::Controls",
                "oxide_gameplay::online::CharacterNews",
                "oxide_net::id::ObjectId",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            engine_prefixes: ["bevy", "oxide_", "core::", "alloc::", "std::"]
                .into_iter()
                .chain(oxide_physics::ENGINE_TYPE_PREFIXES.iter().copied())
                .map(str::to_owned)
                .collect(),
        }
    }
}

impl SavePolicy {
    pub fn saves(&self, type_path: &str) -> bool {
        if self.exclude.contains(type_path) {
            return false;
        }
        self.include.contains(type_path) || !self.engine_prefixes.iter().any(|p| type_path.starts_with(p.as_str()))
    }

    pub fn include<T: TypePath>(&mut self) -> &mut Self {
        self.include.insert(T::type_path().to_owned());
        self
    }

    pub fn exclude<T: TypePath>(&mut self) -> &mut Self {
        self.exclude.insert(T::type_path().to_owned());
        self
    }
}

type Migration = std::sync::Arc<dyn Fn(&mut SaveFile) + Send + Sync>;

/// Migrations of the game's data: `(from_version, function)`. A migration
/// takes the data from `from_version` to `from_version + 1`; they run in sequence in the
/// IO thread.
#[derive(Resource, Default)]
pub struct SaveMigrations(Vec<(u32, Migration)>);

impl SaveMigrations {
    pub fn add(&mut self, from_version: u32, migrate: impl Fn(&mut SaveFile) + Send + Sync + 'static) -> &mut Self {
        self.0.push((from_version, std::sync::Arc::new(migrate)));
        self.0.sort_by_key(|(v, _)| *v);
        self
    }
}

/// Requests to the save system.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum SaveRequest {
    Save { slot: String, label: String },
    Load { slot: String },
    Delete { slot: String },
    /// Rereads the list of slots into [`SaveStatus::slots`].
    RefreshSlots,
}

impl SaveRequest {
    pub fn save(slot: impl Into<String>) -> Self {
        Self::Save { slot: slot.into(), label: String::new() }
    }

    pub fn load(slot: impl Into<String>) -> Self {
        Self::Load { slot: slot.into() }
    }
}

/// A save was written (or not).
#[derive(Message, Event, Clone, Debug, PartialEq)]
pub struct SaveFinished {
    pub slot: String,
    pub result: Result<SlotInfo, String>,
}

/// A save was loaded and applied (or not).
#[derive(Message, Event, Clone, Debug, PartialEq)]
pub struct LoadFinished {
    pub slot: String,
    pub result: Result<LoadReport, String>,
}

/// What a load did.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Reflect)]
pub struct LoadReport {
    pub matched: usize,
    pub spawned: usize,
    pub despawned: usize,
    pub values: usize,
    /// Values not applied, with the reason.
    pub skipped: Vec<String>,
    /// Migrations applied (from which version).
    pub migrated_from: Option<u32>,
}

/// State of the save system, readable from the UI, inspector and BRP.
#[derive(Resource, Reflect, Clone, Debug, Default)]
#[reflect(Resource, Default)]
pub struct SaveStatus {
    /// Operations in progress in the IO thread.
    pub pending: usize,
    pub slots: Vec<SlotInfo>,
    pub last_message: String,
}

enum IoResult {
    Saved(String, Result<SlotInfo, String>),
    Loaded(String, Result<(Box<SaveFile>, Option<u32>), String>),
    Deleted(String, Result<(), String>),
    Slots(Result<Vec<SlotInfo>, String>),
}

#[derive(Resource, Default)]
struct SaveTasks(Vec<Task<IoResult>>);

pub(crate) fn plugin(app: &mut App) {
    crate::net_core(app);
    app.init_resource::<SaveSettings>()
        .init_resource::<SavePolicy>()
        .init_resource::<SaveMigrations>()
        .init_resource::<SaveStatus>()
        .init_resource::<SaveTasks>()
        .init_resource::<Memory>()
        .init_resource::<AwayPlayers>()
        .init_resource::<LeftBehind>()
        .init_resource::<Autosave>()
        .register_type::<Saveable>()
        .add_message::<SaveRequest>()
        .add_message::<SaveFinished>()
        .add_message::<LoadFinished>()
        .add_systems(FixedPostUpdate, players::give_back.run_if(players::somebody_is_expected))
        .add_systems(
            Last,
            (autosave.run_if(has_authority).run_if(crate::character::game_running).run_if(resource_exists::<State<GameState>>), start_requests, finish_tasks).chain(),
        );
}

/// Captures the state to save (main thread).
pub fn capture(world: &mut World, slot: &str, label: &str) -> SaveFile {
    draft(world, slot, label).finish()
}

fn draft(world: &mut World, slot: &str, label: &str) -> world::Draft {
    world.resource_scope(|world, mut memory: Mut<Memory>| memory.draft(world, slot, label))
}

/// Saves now, and returns when the file is on disk: for a program that is about to close.
pub fn save_now(world: &mut World, slot: &str, label: &str) -> Result<SlotInfo, String> {
    let directory = world.resource::<SaveSettings>().directory.clone();
    file::write(&directory, &capture(world, slot, label))
}

/// Applies a save to the world (main thread).
pub fn apply(world: &mut World, file: &SaveFile) -> Result<LoadReport, String> {
    let report = world::apply(world, file)?;
    players::expect(world, file.players.clone(), &file.host);
    players::give_back(world);
    crate::flow::players_are_due(world);
    Ok(report)
}

/// Whoever opens levels says so, when the objects of the level are in the world: what
/// changes from now on is what a save remembers. `from_file`: the level can be opened again.
pub fn level_opened(world: &mut World, from_file: bool) {
    if !world.contains_resource::<Memory>() {
        return;
    }
    world.resource_scope(|world, mut memory: Mut<Memory>| memory.begin(world, from_file));
    world.get_resource_or_init::<LeftBehind>().clear();
    // Whoever is away was somewhere in the other level.
    for player in world.resource_mut::<AwayPlayers>().0.values_mut() {
        for piece in player.pawn.iter_mut().filter(|piece| piece.id.is_empty()) {
            piece.components.remove(Transform::type_path());
        }
    }
}

/// How near the next automatic save is.
#[derive(Resource, Default)]
struct Autosave {
    secs: f32,
    /// It is being prepared.
    warm: bool,
    /// Since the last look at what changed.
    since_sweep: f32,
}

/// Bevy forgets when something changed after about a day: what changed is looked for often
/// enough, also in a game that is never saved.
const SWEEP_SECS: f32 = 600.0;

fn autosave(world: &mut World) {
    let secs = world.resource::<Time<Real>>().delta_secs();
    let playing = matches!(world.resource::<State<GameState>>().get(), GameState::Playing | GameState::Paused);
    let settings = world.resource::<SaveSettings>();
    let every = settings.autosave_minutes * 60.0;
    let slot = settings.autosave_slot.clone();
    let mut autosave = world.resource_mut::<Autosave>();
    autosave.since_sweep += secs;
    if autosave.since_sweep >= SWEEP_SECS {
        autosave.since_sweep = 0.0;
        world.resource_scope(|world, mut memory: Mut<Memory>| memory.sweep(world));
        return;
    }
    if every <= 0.0 || !playing {
        return;
    }
    autosave.secs += secs;
    if autosave.secs < every {
        return;
    }
    // First what changed in the last minutes, a little at a time. The save itself is of one
    // frame: it reads again only what changed while this went on.
    if !std::mem::replace(&mut autosave.warm, true) {
        world.resource_scope(|world, mut memory: Mut<Memory>| memory.sweep(world));
        return;
    }
    let until = Instant::now() + AUTOSAVE_SLICE;
    if world.resource_scope(|world, mut memory: Mut<Memory>| memory.refresh(world, None, Some(until))) {
        *world.resource_mut::<Autosave>() = Autosave::default();
        world.write_message(SaveRequest::save(slot));
    }
}

/// Reads, verifies and migrates a save (IO thread).
fn read_save(directory: &Path, slot: &str, current: u32, migrations: &[(u32, Migration)]) -> Result<(Box<SaveFile>, Option<u32>), String> {
    let mut file = file::read(&file::slot_path(directory, slot)?)?;
    if file.data_version > current {
        return Err(format!("save data version {} is newer than the game ({current})", file.data_version));
    }
    let original = file.data_version;
    while file.data_version < current {
        let from = file.data_version;
        let migration = migrations
            .iter()
            .find(|(v, _)| *v == from)
            .ok_or_else(|| format!("no migration from data version {from}"))?;
        (migration.1)(&mut file);
        file.data_version = from + 1;
    }
    Ok((Box::new(file), (original != current).then_some(original)))
}

/// Why a save is refused on the machine of a player who joined.
const NOT_THE_HOST: &str = "the world is saved by whoever hosts the match";

fn start_requests(world: &mut World) {
    let requests: Vec<SaveRequest> = world.resource_mut::<Messages<SaveRequest>>().drain().collect();
    if requests.is_empty() {
        return;
    }
    let joined = world.get_resource::<Role>().is_some_and(|role| !role.has_authority());
    let settings = world.resource::<SaveSettings>().clone();
    let migrations = world.resource::<SaveMigrations>().0.clone();
    let pool = IoTaskPool::get();
    let mut tasks = Vec::new();
    for request in requests {
        let directory = settings.directory.clone();
        let task = match request {
            SaveRequest::Save { slot, .. } if joined => {
                let result = Err(NOT_THE_HOST.to_owned());
                world.resource_mut::<SaveStatus>().last_message = format!("save \"{slot}\" failed: {NOT_THE_HOST}");
                world.write_message(SaveFinished { slot: slot.clone(), result: result.clone() });
                world.trigger(SaveFinished { slot, result });
                continue;
            }
            SaveRequest::Load { slot } if joined => {
                let result = Err(NOT_THE_HOST.to_owned());
                world.resource_mut::<SaveStatus>().last_message = format!("load \"{slot}\" failed: {NOT_THE_HOST}");
                world.write_message(LoadFinished { slot: slot.clone(), result: result.clone() });
                world.trigger(LoadFinished { slot, result });
                continue;
            }
            SaveRequest::Save { slot, label } => {
                let draft = draft(world, &slot, &label);
                pool.spawn(async move {
                    let result = file::write(&directory, &draft.finish());
                    IoResult::Saved(slot, result)
                })
            }
            SaveRequest::Load { slot } => {
                let current = settings.data_version;
                let migrations = migrations.clone();
                pool.spawn(async move {
                    let result = read_save(&directory, &slot, current, &migrations);
                    IoResult::Loaded(slot, result)
                })
            }
            SaveRequest::Delete { slot } => pool.spawn(async move {
                let result = file::slot_path(&directory, &slot).and_then(|path| std::fs::remove_file(path).map_err(|err| err.to_string()));
                IoResult::Deleted(slot, result)
            }),
            SaveRequest::RefreshSlots => pool.spawn(async move { IoResult::Slots(file::list(&directory)) }),
        };
        tasks.push(task);
    }
    world.resource_mut::<SaveTasks>().0.extend(tasks);
    let pending = world.resource::<SaveTasks>().0.len();
    world.resource_mut::<SaveStatus>().pending = pending;
}

fn finish_tasks(world: &mut World) {
    let mut tasks = std::mem::take(&mut world.resource_mut::<SaveTasks>().0);
    let mut done = Vec::new();
    tasks.retain_mut(|task| match block_on(future::poll_once(task)) {
        Some(result) => {
            done.push(result);
            false
        }
        None => true,
    });
    world.resource_mut::<SaveTasks>().0.extend(tasks);
    if done.is_empty() {
        return;
    }
    let mut refresh = false;
    for result in done {
        match result {
            IoResult::Saved(slot, result) => {
                let message = match &result {
                    Ok(info) => format!("saved \"{slot}\" ({} entities, {} bytes)", info.entities, info.bytes),
                    Err(err) => format!("save \"{slot}\" failed: {err}"),
                };
                log(&message, result.is_ok());
                world.resource_mut::<SaveStatus>().last_message = message;
                refresh = true;
                world.write_message(SaveFinished { slot: slot.clone(), result: result.clone() });
                world.trigger(SaveFinished { slot, result });
            }
            IoResult::Loaded(slot, result) => {
                let result = result.and_then(|(file, migrated_from)| Ok(LoadReport { migrated_from, ..apply(world, &file)? }));
                let message = match &result {
                    Ok(r) => format!(
                        "loaded \"{slot}\" ({} matched, {} spawned, {} values, {} skipped)",
                        r.matched,
                        r.spawned,
                        r.values,
                        r.skipped.len()
                    ),
                    Err(err) => format!("load \"{slot}\" failed: {err}"),
                };
                log(&message, result.is_ok());
                world.resource_mut::<SaveStatus>().last_message = message;
                world.write_message(LoadFinished { slot: slot.clone(), result: result.clone() });
                world.trigger(LoadFinished { slot, result });
            }
            IoResult::Deleted(slot, result) => {
                let message = match result {
                    Ok(()) => format!("deleted \"{slot}\""),
                    Err(err) => format!("delete \"{slot}\" failed: {err}"),
                };
                world.resource_mut::<SaveStatus>().last_message = message;
                refresh = true;
            }
            IoResult::Slots(result) => match result {
                Ok(slots) => world.resource_mut::<SaveStatus>().slots = slots,
                Err(err) => world.resource_mut::<SaveStatus>().last_message = format!("slots: {err}"),
            },
        }
    }
    if refresh {
        world.write_message(SaveRequest::RefreshSlots);
    }
    let pending = world.resource::<SaveTasks>().0.len();
    world.resource_mut::<SaveStatus>().pending = pending;
}

fn log(message: &str, ok: bool) {
    if ok {
        info!("save: {message}");
    } else {
        warn!("save: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[derive(Component, Reflect, Default, Debug, PartialEq, Clone)]
    #[reflect(Component, Default)]
    struct Health(f32);

    #[derive(Resource, Reflect, Default, Debug, PartialEq)]
    #[reflect(Resource, Default)]
    struct Coins(u32);

    fn app(directory: &Path) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin)).add_plugins(plugin);
        app.register_type::<Health>().register_type::<Coins>();
        app.insert_resource(SaveSettings { directory: directory.to_owned(), ..default() });
        // The test types live in `oxide_gameplay::`: they are treated as game types.
        app.world_mut().resource_mut::<SavePolicy>().engine_prefixes.retain(|p| p != "oxide_");
        app.world_mut().resource_mut::<SavePolicy>().exclude::<Saveable>();
        app.init_resource::<Coins>();
        app
    }

    fn run_until(app: &mut App, done: impl Fn(&World) -> bool) {
        // Up to 10 s: with the other tests running in parallel the IO pool can be slow.
        for _ in 0..5000 {
            app.update();
            if done(app.world()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("IO operation did not finish");
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("oxide-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn save_load_round_trip_with_migration() {
        let dir = folder("round-trip");
        let mut app = app(&dir);
        let hero = app.world_mut().spawn((Name::new("Hero"), Saveable::default(), Health(80.0), Transform::from_xyz(1.0, 2.0, 3.0))).id();
        app.world_mut().spawn((Saveable::with_id("chest-7"), Health(5.0)));
        app.world_mut().spawn((Name::new("Unsaved"), Health(1.0)));
        app.world_mut().resource_mut::<Coins>().0 = 12;

        app.world_mut().write_message(SaveRequest::save("slot1"));
        run_until(&mut app, |w| w.resource::<SaveStatus>().slots.iter().any(|s| s.slot == "slot1"));
        let info = &app.world().resource::<SaveStatus>().slots[0];
        assert_eq!(info.entities, 2);

        // Change everything, then load.
        app.world_mut().get_mut::<Health>(hero).unwrap().0 = 1.0;
        app.world_mut().get_mut::<Transform>(hero).unwrap().translation = Vec3::ZERO;
        app.world_mut().resource_mut::<Coins>().0 = 0;
        let chest = app.world_mut().query::<(Entity, &Saveable)>().iter(app.world()).find(|(_, s)| s.id == "chest-7").unwrap().0;
        app.world_mut().despawn(chest);

        app.world_mut().write_message(SaveRequest::load("slot1"));
        run_until(&mut app, |w| w.resource::<SaveStatus>().last_message.starts_with("loaded"));
        assert_eq!(app.world().get::<Health>(hero), Some(&Health(80.0)));
        assert_eq!(app.world().get::<Transform>(hero).unwrap().translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(app.world().resource::<Coins>().0, 12);
        let chests: Vec<f32> = app.world_mut().query::<(&Saveable, &Health)>().iter(app.world()).filter(|(s, _)| s.id == "chest-7").map(|(_, h)| h.0).collect();
        assert_eq!(chests, vec![5.0], "the missing entity is spawned again");

        // Data version 2 with a migration that doubles the health.
        app.world_mut().resource_mut::<SaveSettings>().data_version = 2;
        let health_path = Health::type_path().to_owned();
        app.world_mut().resource_mut::<SaveMigrations>().add(1, move |file| {
            for entity in &mut file.entities {
                if let Some(Value::Number(n)) = entity.components.get(&health_path).cloned() {
                    entity.components.insert(health_path.clone(), Value::from(n.as_f64().unwrap() * 2.0));
                }
            }
        });
        app.world_mut().write_message(SaveRequest::load("slot1"));
        run_until(&mut app, |w| w.resource::<SaveStatus>().pending == 0 && w.get::<Health>(hero) == Some(&Health(160.0)));

        // A save from a future version is rejected.
        app.world_mut().resource_mut::<SaveSettings>().data_version = 0;
        app.world_mut().write_message(SaveRequest::load("slot1"));
        run_until(&mut app, |w| w.resource::<SaveStatus>().last_message.contains("newer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Component, Reflect, Debug, PartialEq, Clone)]
    #[reflect(Component)]
    struct Points(#[entities] Entity, oxide_net::Step);

    #[derive(Component, Reflect, Default, Debug, PartialEq, Clone)]
    #[reflect(Component, Default)]
    struct Locked;

    /// An entity in a component is the same object when it comes back, and a step is as far
    /// from now as it was.
    #[test]
    fn entities_and_steps() {
        let mut first = app(&folder("entities"));
        first.register_type::<Points>();
        let chest = first.world_mut().spawn((Saveable::with_id("chest"), Health(1.0))).id();
        first.world_mut().spawn((Saveable::with_id("key"), Points(chest, oxide_net::Step(90))));
        first.world_mut().resource_mut::<oxide_net::Step>().0 = 100;
        let file = capture(first.world_mut(), "a", "");

        let mut second = app(&folder("entities"));
        second.register_type::<Points>();
        second.world_mut().spawn_batch((0..7).map(|_| Health(0.0)));
        second.world_mut().resource_mut::<oxide_net::Step>().0 = 5000;
        let report = apply(second.world_mut(), &file).unwrap();
        assert_eq!((report.spawned, report.skipped.len()), (2, 0), "{report:?}");
        let world = second.world_mut();
        let points = world.query::<&Points>().single(world).unwrap().clone();
        assert_eq!(points.1, oxide_net::Step(4990));
        assert_eq!(world.get::<Saveable>(points.0).unwrap().id, "chest");
    }

    /// Of a level that has a file only what play changed is saved: a level that is
    /// corrected later is corrected in the worlds that exist already.
    #[test]
    fn only_what_changed_in_the_level() {
        let level = |health: f32| {
            let mut app = app(&folder("level"));
            app.register_type::<Locked>();
            for index in 0..100 {
                let id = oxide_net::ObjectId::placed("levels/a.scn.ron", index);
                app.world_mut().spawn((id, Health(health), Locked, Transform::from_xyz(index as f32, 0.0, 0.0)));
            }
            app.update();
            level_opened(app.world_mut(), true);
            app
        };
        let of = |app: &mut App, index: u64| {
            let id = oxide_net::ObjectId::placed("levels/a.scn.ron", index);
            let entity = app.world_mut().query::<(Entity, &oxide_net::ObjectId)>().iter(app.world()).find(|(_, other)| **other == id).unwrap().0;
            let entity = app.world().entity(entity);
            (entity.get::<Health>().unwrap().0, entity.get::<Transform>().unwrap().translation, entity.contains::<Locked>())
        };
        let mut played = level(10.0);
        assert!(capture(played.world_mut(), "a", "").entities.is_empty(), "nothing happened yet");
        let ids = [3, 4, 5].map(|index| oxide_net::ObjectId::placed("levels/a.scn.ron", index));
        let found: Vec<(Entity, oxide_net::ObjectId)> = played.world_mut().query::<(Entity, &oxide_net::ObjectId)>().iter(played.world()).map(|(entity, id)| (entity, *id)).collect();
        let entities = ids.map(|id| found.iter().find(|(_, other)| *other == id).unwrap().0);
        played.world_mut().get_mut::<Health>(entities[0]).unwrap().0 = 2.0;
        played.update();
        played.world_mut().get_mut::<Transform>(entities[1]).unwrap().translation.z = 7.0;
        played.update();
        played.world_mut().entity_mut(entities[2]).remove::<Locked>();
        let file = capture(played.world_mut(), "a", "");
        assert_eq!(file.entities.len(), 3, "{:?}", file.entities);
        assert!(file.entities.iter().all(|entity| entity.components.len() + entity.removed.len() == 1), "{:?}", file.entities);

        // A later version of the level, where everything has more health.
        let mut corrected = level(50.0);
        let report = apply(corrected.world_mut(), &file).unwrap();
        assert_eq!((report.matched, report.spawned, report.values), (3, 0, 3 + file.resources.len()), "{report:?}");
        assert_eq!(of(&mut corrected, 3), (2.0, Vec3::new(3.0, 0.0, 0.0), true));
        assert_eq!(of(&mut corrected, 4), (50.0, Vec3::new(4.0, 0.0, 7.0), true));
        assert_eq!(of(&mut corrected, 5), (50.0, Vec3::new(5.0, 0.0, 0.0), false));
        assert_eq!(of(&mut corrected, 6), (50.0, Vec3::new(6.0, 0.0, 0.0), true));
        // And it is saved again as it is.
        assert_eq!(capture(corrected.world_mut(), "a", "").entities, file.entities);
    }

    #[test]
    fn who_joined_does_not_save() {
        let mut app = app(&folder("joined"));
        app.world_mut().insert_resource(Role::Client);
        app.world_mut().write_message(SaveRequest::save("mine"));
        app.world_mut().write_message(SaveRequest::load("mine"));
        app.update();
        assert!(app.world().resource::<SaveStatus>().last_message.contains(NOT_THE_HOST));
        assert_eq!(app.world().resource::<SaveStatus>().pending, 0);
        assert_eq!(app.world().resource::<Messages<SaveFinished>>().len(), 1);
        assert_eq!(app.world().resource::<Messages<LoadFinished>>().len(), 1);
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let folder = folder("damaged");
        let file = SaveFile { slot: "a".into(), label: "x".repeat(3000), ..default() };
        file::write(&folder, &file).unwrap();
        let path = folder.join("a.oxsave");
        assert_eq!(file::read(&path).unwrap(), file);
        let whole = std::fs::read(&path).unwrap();
        let half = &whole[..whole.len() - 20];
        for bytes in [half.to_vec(), b"OXSAVE1\nxxxx".to_vec(), b"{}".to_vec(), [&whole[..8], &[0xff; 4][..], &whole[12..]].concat()] {
            std::fs::write(&path, bytes).unwrap();
            assert!(file::read(&path).is_err());
        }
        assert!(file::slot_path(&folder, "../a").is_err());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(autosave).initialize(&mut World::new());
        IntoSystem::into_system(start_requests).initialize(&mut World::new());
        IntoSystem::into_system(finish_tasks).initialize(&mut World::new());
        IntoSystem::into_system(players::give_back).initialize(&mut World::new());
    }

    /// Ten thousand objects that play changed, saved while the game goes on. Prints how long
    /// a frame is held (`cargo test -- --nocapture`).
    #[test]
    fn a_big_world_is_saved_a_little_at_a_time() {
        let dir = folder("big");
        let mut app = app(&dir);
        app.init_resource::<State<GameState>>().insert_resource(State::new(GameState::Playing));
        app.world_mut().resource_mut::<SaveSettings>().autosave_minutes = 0.0001;
        app.world_mut().spawn_batch((0..10_000).map(|index| (oxide_net::ObjectId::placed("levels/a.scn.ron", index), Health(index as f32), Transform::from_xyz(index as f32, 0.0, 0.0))));
        let mut longest = Duration::ZERO;
        let mut frames = 0;
        while app.world().resource::<SaveStatus>().pending == 0 {
            let start = Instant::now();
            app.update();
            longest = longest.max(start.elapsed());
            frames += 1;
            assert!(frames < 20_000, "it never ends");
        }
        let start = Instant::now();
        let file = capture(app.world_mut(), "all", "");
        println!("{frames} frames, the longest {longest:?}; again at once {:?}", start.elapsed());
        assert_eq!(file.entities.len(), 10_000);
        run_until(&mut app, |world| world.resource::<SaveStatus>().slots.iter().any(|slot| slot.slot == AUTOSAVE_SLOT && slot.entities == 10_000));
        println!("{} bytes", app.world().resource::<SaveStatus>().slots[0].bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
