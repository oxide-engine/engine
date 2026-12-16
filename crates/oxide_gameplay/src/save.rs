//! Saves: `Reflect` components and resources in slots on disk.
//!
//! - Entities with [`Saveable`] are saved. The identity is `Saveable::id`, or
//!   the `Name` if the id is empty: on loading a saved entity finds
//!   the one with the same id; if it no longer exists it is recreated.
//! - For each entity the components that [`SavePolicy`] accepts are saved: by
//!   default those of the game (crates outside the engine) plus `Transform`,
//!   `Visibility` and the AI and match state of this crate. Resources
//!   with the same criterion.
//! - The file is JSON with a header: format, Oxide's format version
//!   and the game's data version ([`SaveSettings::data_version`]).
//!   An older save goes through the game's [`SaveMigrations`]
//!   before being applied; a newer one is rejected.
//! - Capturing the state is on the main thread (the world is needed), but
//!   encoding, writing (atomic), reading, decoding and migrations run
//!   in the IO pool. Results arrive as [`SaveFinished`] and
//!   [`LoadFinished`] messages and are also in [`SaveStatus`].
//!
//! ```ignore
//! fn quick_save(keys: Res<ButtonInput<KeyCode>>, mut save: MessageWriter<SaveRequest>) {
//!     if keys.just_pressed(KeyCode::F5) {
//!         save.write(SaveRequest::save("quick"));
//!     }
//! }
//! ```

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::ecs::component::ComponentId;
use bevy::prelude::*;
use bevy::reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer};
use bevy::reflect::{TypePath, TypeRegistry};
use bevy::tasks::{IoTaskPool, Task, block_on, futures_lite::future};
use serde::de::DeserializeSeed;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of the file format (the envelope). The game's data has its
/// own version, [`SaveSettings::data_version`].
pub const SAVE_FORMAT_VERSION: u32 = 1;
const SAVE_FORMAT: &str = "oxide-save";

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
    /// Folder of the slots (`<slot>.json`).
    pub directory: PathBuf,
    /// Version of the game's data: it must be raised when the saved components
    /// change in an incompatible way, together with a migration.
    pub data_version: u32,
    /// On loading, destroys the `Saveable` entities that the save does not
    /// contain (for example an enemy created after the save).
    pub despawn_missing: bool,
}

impl Default for SaveSettings {
    fn default() -> Self {
        Self { directory: PathBuf::from("saves"), data_version: 1, despawn_missing: false }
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
            exclude: [Saveable::type_path()].into_iter().map(str::to_owned).collect(),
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

/// The content of a save file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SaveFile {
    pub format: String,
    pub format_version: u32,
    pub data_version: u32,
    pub slot: String,
    /// Seconds since 1/1/1970 (UTC).
    pub saved_at: u64,
    /// Free label for menus ("Level 2 - 3 coins").
    pub label: String,
    pub entities: Vec<SavedEntity>,
    /// type path → value.
    pub resources: BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SavedEntity {
    pub id: String,
    /// type path → value.
    pub components: BTreeMap<String, Value>,
}

/// Summary of a slot, for menus and BRP.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Reflect)]
pub struct SlotInfo {
    pub slot: String,
    pub saved_at: u64,
    pub label: String,
    pub data_version: u32,
    pub entities: usize,
    pub bytes: u64,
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
    Loaded(String, Result<(SaveFile, Option<u32>), String>),
    Deleted(String, Result<(), String>),
    Slots(Result<Vec<SlotInfo>, String>),
}

#[derive(Resource, Default)]
struct SaveTasks(Vec<Task<IoResult>>);

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<SaveSettings>()
        .init_resource::<SavePolicy>()
        .init_resource::<SaveMigrations>()
        .init_resource::<SaveStatus>()
        .init_resource::<SaveTasks>()
        .add_message::<SaveRequest>()
        .add_message::<SaveFinished>()
        .add_message::<LoadFinished>()
        .add_systems(Last, (start_requests, finish_tasks).chain());
}

/// Captures the state to save (main thread).
pub fn capture(world: &mut World, slot: &str, label: &str) -> SaveFile {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let policy = world.resource::<SavePolicy>().clone();
    let data_version = world.resource::<SaveSettings>().data_version;

    let mut rows: Vec<(Entity, String)> = world
        .query::<(Entity, &Saveable, Option<&Name>)>()
        .iter(world)
        .map(|(entity, saveable, name)| {
            let id = if saveable.id.is_empty() { name.map(|n| n.as_str().to_owned()).unwrap_or_default() } else { saveable.id.clone() };
            (entity, id)
        })
        .collect();
    rows.sort_by_key(|(entity, _)| *entity);
    let mut seen = HashSet::new();
    let entities = rows
        .into_iter()
        .filter(|(_, id)| {
            if id.is_empty() {
                warn_once!("save: a Saveable entity without id or Name is not saved");
                return false;
            }
            if !seen.insert(id.clone()) {
                warn!("save: id \"{id}\" is repeated, only the first entity is saved");
                return false;
            }
            true
        })
        .map(|(entity, id)| {
            let ids: Vec<ComponentId> = world.entity(entity).archetype().components().to_vec();
            let components = ids.into_iter().filter_map(|c| serialize_component(world, entity, c, &registry, &policy)).collect();
            SavedEntity { id, components }
        })
        .collect();
    let resources = world
        .resource_entities()
        .iter()
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|(id, entity)| serialize_component(world, entity, id, &registry, &policy))
        .collect();
    SaveFile {
        format: SAVE_FORMAT.into(),
        format_version: SAVE_FORMAT_VERSION,
        data_version,
        slot: slot.into(),
        saved_at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        label: label.into(),
        entities,
        resources,
    }
}

fn serialize_component(
    world: &World,
    entity: Entity,
    component: ComponentId,
    registry: &TypeRegistry,
    policy: &SavePolicy,
) -> Option<(String, Value)> {
    let type_id = world.components().get_info(component)?.type_id()?;
    let registration = registry.get(type_id)?;
    let type_path = registration.type_info().type_path();
    if !policy.saves(type_path) {
        return None;
    }
    let reflected = registration.data::<ReflectComponent>()?.reflect(world.entity(entity))?;
    match serde_json::to_value(TypedReflectSerializer::new(reflected.as_partial_reflect(), registry)) {
        Ok(value) => Some((type_path.to_owned(), value)),
        Err(err) => {
            warn_once!("save: `{type_path}` cannot be serialized: {err}");
            None
        }
    }
}

fn deserialize(registry: &TypeRegistry, type_path: &str, value: &Value) -> Result<Box<dyn PartialReflect>, String> {
    let registration =
        registry.get_with_type_path(type_path).ok_or_else(|| format!("{type_path}: type is not registered"))?;
    if registration.data::<ReflectComponent>().is_none() {
        return Err(format!("{type_path}: missing #[reflect(Component)]"));
    }
    TypedReflectDeserializer::new(registration, registry)
        .deserialize(value)
        .map_err(|err| format!("{type_path}: {err}"))
}

/// Applies a save to the world (main thread).
pub fn apply(world: &mut World, file: &SaveFile) -> LoadReport {
    let mut report = LoadReport::default();
    let despawn_missing = world.resource::<SaveSettings>().despawn_missing;
    let existing: HashMap<String, Entity> = world
        .query::<(Entity, &Saveable, Option<&Name>)>()
        .iter(world)
        .filter_map(|(entity, saveable, name)| {
            let id = if saveable.id.is_empty() { name?.as_str().to_owned() } else { saveable.id.clone() };
            Some((id, entity))
        })
        .collect();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let saved_ids: HashSet<&str> = file.entities.iter().map(|e| e.id.as_str()).collect();

    for saved in &file.entities {
        let entity = match existing.get(&saved.id) {
            Some(&entity) => {
                report.matched += 1;
                entity
            }
            None => {
                report.spawned += 1;
                world.spawn((Name::new(saved.id.clone()), Saveable::with_id(saved.id.clone()))).id()
            }
        };
        for (type_path, value) in &saved.components {
            match deserialize(&registry, type_path, value) {
                Ok(reflected) => {
                    let component = registry
                        .get_with_type_path(type_path)
                        .and_then(|r| r.data::<ReflectComponent>())
                        .expect("checked in deserialize");
                    component.insert(&mut world.entity_mut(entity), &*reflected, &registry);
                    report.values += 1;
                }
                Err(reason) => report.skipped.push(format!("{}: {reason}", saved.id)),
            }
        }
    }
    if despawn_missing {
        for (id, entity) in &existing {
            if !saved_ids.contains(id.as_str()) {
                world.despawn(*entity);
                report.despawned += 1;
            }
        }
    }
    for (type_path, value) in &file.resources {
        let reflected = match deserialize(&registry, type_path, value) {
            Ok(reflected) => reflected,
            Err(reason) => {
                report.skipped.push(format!("resource {reason}"));
                continue;
            }
        };
        let component = registry.get_with_type_path(type_path).and_then(|r| world.components().get_id(r.type_id()));
        match component.filter(|id| world.resource_entities().get(*id).is_some()) {
            Some(id) => {
                world.insert_reflect_resource(id, reflected);
                report.values += 1;
            }
            None => report.skipped.push(format!("resource {type_path}: not present in this game")),
        }
    }
    report
}

/// Writes a file atomically: first a temporary file next to it, then the
/// rename. A crash halfway leaves the old file intact.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn slot_path(directory: &Path, slot: &str) -> Result<PathBuf, String> {
    let valid = !slot.is_empty() && slot.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if !valid {
        return Err(format!("invalid slot name \"{slot}\" (use letters, digits, - and _)"));
    }
    Ok(directory.join(format!("{slot}.json")))
}

fn summary(file: &SaveFile, bytes: u64) -> SlotInfo {
    SlotInfo {
        slot: file.slot.clone(),
        saved_at: file.saved_at,
        label: file.label.clone(),
        data_version: file.data_version,
        entities: file.entities.len(),
        bytes,
    }
}

/// Reads, verifies and migrates a save (IO thread).
fn read_save(path: &Path, current: u32, migrations: &[(u32, Migration)]) -> Result<(SaveFile, Option<u32>), String> {
    let bytes = std::fs::read(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let mut file: SaveFile = serde_json::from_slice(&bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    if file.format != SAVE_FORMAT {
        return Err(format!("{}: not an Oxide save", path.display()));
    }
    if file.format_version > SAVE_FORMAT_VERSION {
        return Err(format!("save format {} is newer than {SAVE_FORMAT_VERSION}", file.format_version));
    }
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
    Ok((file, (original != current).then_some(original)))
}

fn list_slots(directory: &Path) -> Result<Vec<SlotInfo>, String> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };
    let mut slots: Vec<SlotInfo> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let bytes = std::fs::read(e.path()).ok()?;
            let file: SaveFile = serde_json::from_slice(&bytes).ok()?;
            (file.format == SAVE_FORMAT).then(|| summary(&file, bytes.len() as u64))
        })
        .collect();
    slots.sort_by_key(|s| std::cmp::Reverse(s.saved_at));
    Ok(slots)
}

fn start_requests(world: &mut World) {
    let requests: Vec<SaveRequest> = world.resource_mut::<Messages<SaveRequest>>().drain().collect();
    if requests.is_empty() {
        return;
    }
    let settings = world.resource::<SaveSettings>().clone();
    let migrations = world.resource::<SaveMigrations>().0.clone();
    let pool = IoTaskPool::get();
    let mut tasks = Vec::new();
    for request in requests {
        let directory = settings.directory.clone();
        let task = match request {
            SaveRequest::Save { slot, label } => {
                let file = capture(world, &slot, &label);
                pool.spawn(async move {
                    let result = slot_path(&directory, &slot).and_then(|path| {
                        let bytes = serde_json::to_vec_pretty(&file).map_err(|err| err.to_string())?;
                        write_atomic(&path, &bytes).map_err(|err| format!("{}: {err}", path.display()))?;
                        Ok(summary(&file, bytes.len() as u64))
                    });
                    IoResult::Saved(slot, result)
                })
            }
            SaveRequest::Load { slot } => {
                let current = settings.data_version;
                let migrations = migrations.clone();
                pool.spawn(async move {
                    let result = slot_path(&directory, &slot).and_then(|path| read_save(&path, current, &migrations));
                    IoResult::Loaded(slot, result)
                })
            }
            SaveRequest::Delete { slot } => pool.spawn(async move {
                let result = slot_path(&directory, &slot).and_then(|path| std::fs::remove_file(path).map_err(|err| err.to_string()));
                IoResult::Deleted(slot, result)
            }),
            SaveRequest::RefreshSlots => pool.spawn(async move { IoResult::Slots(list_slots(&directory)) }),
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
                let result = result.map(|(file, migrated_from)| {
                    let mut report = apply(world, &file);
                    report.migrated_from = migrated_from;
                    report
                });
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

    #[derive(Component, Reflect, Default, Debug, PartialEq, Clone)]
    #[reflect(Component, Default)]
    struct Health(f32);

    #[derive(Resource, Reflect, Default, Debug, PartialEq)]
    #[reflect(Resource, Default)]
    struct Coins(u32);

    fn app(directory: &Path) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin)).add_plugins(plugin);
        app.register_type::<Health>().register_type::<Coins>().register_type::<Saveable>();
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

    #[test]
    fn save_load_round_trip_with_migration() {
        let dir = std::env::temp_dir().join(format!("oxide-save-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
}
