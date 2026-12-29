//! Bevy Remote Protocol client (JSON-RPC over local HTTP).
//!
//! The calls are blocking: they must be made outside the interface thread
//! (`cx.background_executor()`), never inside `render` or a listener.

use anyhow::{Context as _, Result, bail};
use oxide_protocol::editing;
use oxide_protocol::{
    EditorPoll, EditorPollRequest, GizmoMode, Hello, PickRequest, PickResult, SceneLoaded, ScenePath, SceneSaved, Selection,
    Simulation, ViewportAttach, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::time::Duration;

pub const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
pub const NAME: &str = "bevy_ecs::name::Name";
pub const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
/// The component that runs a Tarsia script on an entity.
pub const TARSIA_SCRIPT: &str = "oxide_tarsia::bevy_runtime::TarsiaScript";
/// The Outliner folder of an entity (`oxide_runtime::folders`).
pub const EDITOR_FOLDER: &str = "oxide_runtime::folders::EditorFolder";
/// The pieces of an asset instance (the nodes of a glTF): the Outliner shows the instance.
pub const ASSET_PART: &str = "oxide_remote::editor::AssetPart";
/// On an instance of an actor whose objects are in the world, and on those objects.
const ACTOR_STATE: &str = "oxide_runtime::actors::ActorState";
const ACTOR_PART: &str = "oxide_runtime::actors::ActorPart";
/// On the objects of an actor open in its window.
const DISABLED: &str = "bevy_ecs::entity_disabling::Disabled";

pub struct BrpClient {
    agent: ureq::Agent,
    url: String,
    /// Last frame time of the game, in ms: the game answers BRP once
    /// per frame, so a slow game needs more time.
    frame_ms: std::sync::atomic::AtomicU32,
    /// The default values of the components, by type: they do not change
    /// while the game runs. `None`: the type has no default.
    defaults: std::sync::Mutex<std::collections::HashMap<String, Option<Value>>>,
}

/// The timeout of a call: at least 3 s, or 40 game frames, at most 30 s.
fn call_timeout(frame_ms: u32) -> Duration {
    Duration::from_millis((u64::from(frame_ms) * 40).clamp(3_000, 30_000))
}

/// How long whoever has the whole level read or written waits, or objects that may all have
/// to be loaded first. The game answers once per frame, and the frame in which a large level
/// loads or its shaders are made takes as long as it takes: the time of the frames before says
/// nothing about it. A game that closed closes the connection, and that is known at once.
const LEVEL_TIMEOUT: Duration = Duration::from_secs(120);

/// An entity for the outliner.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRow {
    pub id: u64,
    pub name: Option<String>,
    pub parent: Option<u64>,
    /// The recognized types among the components of the entity (for the icon).
    pub kinds: Vec<crate::icons::EntityIcon>,
    /// The Tarsia script of the entity (`TarsiaScript.script`), if it has one.
    pub script: Option<String>,
    /// The actor it is an instance of (`Actor.actor`).
    pub actor: Option<String>,
    /// The Outliner folder (`EditorFolder`), for the roots.
    pub folder: Option<String>,
    /// An object of a large world that is not loaded, because nobody is near it.
    pub away: bool,
}

/// The components of an entity, as BRP serves them.
#[derive(Debug, Clone, Default)]
pub struct EntityComponents {
    /// Components read, by full type name.
    pub values: Vec<(String, Value)>,
    /// Components present but not readable (not serializable), with the reason.
    pub unreadable: Vec<(String, String)>,
    /// The Content assets used through handles.
    pub assets: Vec<String>,
    /// The settings of the entity's Tarsia script (`oxide.tarsia.fields`).
    pub script_fields: Option<Value>,
    /// The material slots of a model placed in the level (an asset instance).
    pub material_slots: Option<Vec<oxide_protocol::material::Slot>>,
    /// The default value of the components that have one (Reset to Default).
    pub defaults: std::collections::HashMap<String, Value>,
    /// It has vertex colours of its own (`oxide_protocol::paint::VERTEX_PAINT`).
    pub vertex_paint: bool,
    /// The objects of the actor instance it is, or is a piece of.
    pub actor: Option<oxide_protocol::actors::ActorTree>,
}

impl BrpClient {
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder().build().into();
        Self {
            agent,
            url: format!("http://127.0.0.1:{port}"),
            frame_ms: std::sync::atomic::AtomicU32::new(16),
            defaults: Default::default(),
        }
    }

    /// Updates the game frame time (from the viewport statistics).
    pub fn set_frame_time(&self, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.frame_ms.store(ms.round() as u32, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        self.call_within(method, params, call_timeout(self.frame_ms.load(std::sync::atomic::Ordering::Relaxed)))
    }

    fn call_within(&self, method: &str, params: Option<Value>, timeout: Duration) -> Result<Value> {
        let mut request = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        let mut response = self.agent.post(&self.url).config().timeout_global(Some(timeout)).build().send_json(&request)?;
        let reply: Value = response.body_mut().with_config().limit(64 * 1024 * 1024).read_json()?;
        if let Some(error) = reply.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            bail!("{method}: {message}");
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    fn call_typed<R: DeserializeOwned>(&self, method: &str, params: impl Serialize) -> Result<R> {
        let value = self.call(method, Some(serde_json::to_value(params)?))?;
        serde_json::from_value(value).with_context(|| format!("{method}: unexpected response"))
    }

    /// [`Self::call`] with typed parameters and reply.
    pub fn call_as<R: DeserializeOwned>(&self, method: &str, params: impl Serialize) -> Result<R> {
        self.call_typed(method, params)
    }

    fn call_level<R: DeserializeOwned>(&self, method: &str, params: impl Serialize) -> Result<R> {
        let value = self.call_within(method, Some(serde_json::to_value(params)?), LEVEL_TIMEOUT)?;
        serde_json::from_value(value).with_context(|| format!("{method}: unexpected response"))
    }

    pub fn hello(&self) -> Result<Hello> {
        Ok(serde_json::from_value(self.call(methods::HELLO, None)?)?)
    }

    pub fn attach_viewport(&self, attach: ViewportAttach) -> Result<()> {
        self.call(methods::VIEWPORT_ATTACH, Some(serde_json::to_value(attach)?))?;
        Ok(())
    }

    /// `selection_revision`: the selection that the editor knows.
    pub fn poll(&self, selection_revision: u64) -> Result<EditorPoll> {
        self.call_typed(methods::EDITOR_POLL, EditorPollRequest { selection_revision: Some(selection_revision) })
    }


    #[allow(dead_code)]
    pub fn pick(&self, x: f32, y: f32) -> Result<PickResult> {
        self.call_typed(methods::PICK, PickRequest { x, y })
    }

    /// The box around the meshes of an entity, in its own axes (`None` without meshes).
    pub fn entity_bounds(&self, entity: u64) -> Result<Option<editing::EntityBounds>> {
        self.call_typed(editing::methods::ENTITY_BOUNDS, editing::EntityId { entity })
    }

    /// The mesh vertex nearest on screen to a viewport point (physical
    /// pixels), the meshes of `exclude` left out.
    pub fn pick_vertex(&self, x: f32, y: f32, exclude: Vec<u64>) -> Result<Option<editing::VertexPick>> {
        self.call_typed(editing::methods::PICK_VERTEX, editing::VertexPickRequest { x, y, radius: None, exclude })
    }

    pub fn set_gizmo_mode(&self, mode: GizmoMode) -> Result<()> {
        self.call(methods::GIZMO_SET_MODE, Some(serde_json::to_value(mode)?))?;
        Ok(())
    }

    pub fn set_paused(&self, paused: bool) -> Result<()> {
        self.call(methods::SIMULATION_SET, Some(serde_json::to_value(Simulation { paused })?))?;
        Ok(())
    }

    pub fn save_scene(&self, path: &str) -> Result<SceneSaved> {
        self.call_level(methods::SCENE_SAVE, ScenePath { path: path.to_owned() })
    }

    /// What somebody else has changed in the files of the open level.
    pub fn level_on_disk(&self) -> Result<oxide_protocol::LevelOnDisk> {
        self.call_level(methods::SCENE_ON_DISK, Value::Null)
    }

    pub fn copy_scene(&self) -> Result<editing::SceneCopy> {
        self.call_level(editing::methods::SCENE_COPY, Value::Null)
    }

    pub fn recover_scene(&self, copy: &editing::SceneCopy) -> Result<editing::SceneRecovered> {
        self.call_level(editing::methods::SCENE_RECOVER, copy)
    }

    pub fn set_editor_camera(&self, pose: &editing::CameraPose) -> Result<()> {
        self.call(editing::methods::VIEW_CAMERA, Some(serde_json::to_value(pose)?))?;
        Ok(())
    }

    pub fn frame_selection(&self) -> Result<()> {
        self.call(editing::methods::VIEW_FRAME, None)?;
        Ok(())
    }

    pub fn new_scene(&self, large_world: bool) -> Result<SceneLoaded> {
        let request = serde_json::to_value(oxide_protocol::NewScene { large_world })?;
        Ok(serde_json::from_value(self.call(methods::SCENE_NEW, Some(request))?)?)
    }

    pub fn load_scene(&self, path: &str) -> Result<SceneLoaded> {
        self.call_level(methods::SCENE_LOAD, ScenePath { path: path.to_owned() })
    }

    /// The entities of the scene (with a `Transform`, excluding those of the editor).
    /// `detect` are the components (with the full path from the schema) that give the
    /// Outliner icon.
    pub fn list_entities(&self, detect: &[(crate::icons::EntityIcon, String)]) -> Result<Vec<EntityRow>> {
        use crate::icons::EntityIcon;
        let path = |is_it: fn(&EntityIcon) -> bool| detect.iter().find(|(kind, _)| is_it(kind)).map(|(_, path)| path.clone()).unwrap_or_default();
        // In the order of [`rows`]. Knowing that a script, a shape or an actor is there is not
        // enough: the Outliner shows the name of the first, a sphere as a sphere, and the name
        // of the actor decides the icon.
        let read = [
            (EDITOR_FOLDER.to_owned(), "path"),
            (path(|kind| *kind == EntityIcon::Script), "script"),
            (path(|kind| *kind == EntityIcon::Actor), "actor"),
            (path(|kind| kind.is_shape()), ""),
        ];
        let asked = editing::ListEntities {
            has: detect.iter().map(|(_, path)| path.clone()).collect(),
            read: read.into_iter().map(|(path, field)| (path, field.to_owned())).collect(),
        };
        Ok(rows(self.call_typed(editing::methods::ENTITY_LIST, asked)?, detect))
    }

    /// The objects of a large world as its files say they are, loaded or not. `detect` as in
    /// [`Self::list_entities`].
    pub fn world_objects(&self, detect: &[(crate::icons::EntityIcon, String)]) -> Result<Vec<EntityRow>> {
        let world: oxide_protocol::mosaic::WorldObjects = serde_json::from_value(self.call_level(oxide_protocol::mosaic::methods::OBJECTS, Value::Null)?)?;
        let kinds: Vec<Vec<crate::icons::EntityIcon>> = world
            .kinds
            .iter()
            .map(|types| detect.iter().filter(|(_, path)| types.contains(path)).map(|(kind, _)| *kind).collect())
            .collect();
        let word = |index: Option<u32>| world.words.get(index? as usize).cloned();
        let mut rows: Vec<EntityRow> = world
            .objects
            .iter()
            .map(|object| EntityRow {
                id: object.entity,
                name: object.name.clone(),
                parent: object.parent,
                kinds: kinds.get(object.kind as usize).cloned().unwrap_or_default(),
                script: None,
                actor: word(object.actor),
                folder: word(object.folder).map(|path| crate::folders::normalize(&path)).filter(|path| !path.is_empty()),
                away: true,
            })
            .collect();
        rows.sort_by_key(|row| row.id);
        Ok(rows)
    }

    /// The reflection schema of all the types registered in the game.
    pub fn registry_schema(&self) -> Result<Value> {
        self.call("registry.schema", Some(json!({})))
    }

    /// The material slots of an asset instance, and the slot of `part`.
    pub fn material_slots(&self, entity: u64, part: Option<u64>) -> Result<oxide_protocol::material::Slots> {
        let params = oxide_protocol::material::SlotsParams { entity, part };
        Ok(serde_json::from_value(self.call(oxide_protocol::material::methods::SLOTS, Some(serde_json::to_value(params)?))?)?)
    }

    /// The full names of the components of an entity.
    pub fn component_names(&self, entity: u64) -> Result<Vec<String>> {
        Ok(serde_json::from_value(self.call("world.list_components", Some(json!({ "entity": entity })))?)?)
    }

    pub fn entity_components(&self, entity: u64) -> Result<EntityComponents> {
        let mut names = self.component_names(entity)?;
        let all = names.len();
        // Long lists of colours, that the Vertex Paint panel shows: here only that they are there.
        names.retain(|name| name != oxide_protocol::paint::VERTEX_PAINT);
        let vertex_paint = names.len() < all;
        let result = self.call(
            "world.get_components",
            Some(json!({ "entity": entity, "components": names, "strict": false })),
        )?;
        let mut out = EntityComponents { vertex_paint, ..Default::default() };
        if let Some(values) = result.get("components").and_then(Value::as_object) {
            out.values = values.iter().map(|(name, value)| (name.clone(), value.clone())).collect();
        }
        if let Some(errors) = result.get("errors").and_then(Value::as_object) {
            out.unreadable = errors
                .iter()
                .map(|(name, error)| {
                    let message = error.get("message").and_then(Value::as_str).unwrap_or("").to_owned();
                    (name.clone(), message)
                })
                .collect();
        }
        // A game compiled with an older engine cannot say it.
        if let Ok(used) = self.call(oxide_protocol::editing::methods::ENTITY_ASSETS, Some(json!({ "entity": entity }))) {
            out.assets = serde_json::from_value::<oxide_protocol::editing::EntityAssets>(used)?.assets;
        }
        if out.values.iter().any(|(name, _)| name.ends_with("::AssetInstance"))
            && let Ok(slots) = self.material_slots(entity, None)
        {
            out.material_slots = Some(slots.slots);
        }
        if out.values.iter().any(|(name, _)| name == TARSIA_SCRIPT) {
            out.script_fields = self.call(oxide_protocol::editing::methods::TARSIA_FIELDS, Some(json!({ "entity": entity }))).ok();
        }
        let names: Vec<String> = out.values.iter().map(|(name, _)| name.clone()).collect();
        out.defaults = self.component_defaults(&names);
        // An object of an actor goes back to what the actor says.
        if names.iter().any(|name| name == ACTOR_STATE || name == ACTOR_PART)
            && let Ok(mut tree) = self.call_typed::<oxide_protocol::actors::ActorTree>(oxide_protocol::actors::methods::TREE, editing::EntityId { entity })
        {
            out.defaults.extend(std::mem::take(&mut tree.values));
            out.actor = Some(tree);
        }
        out.values.retain(|(name, _)| ![ACTOR_STATE, ACTOR_PART, ASSET_PART, DISABLED].contains(&name.as_str()));
        out.values.sort_by(|a, b| a.0.cmp(&b.0));
        out.unreadable.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// The default values of the components (those that have one), asked to
    /// the game once per type.
    pub fn component_defaults(&self, components: &[String]) -> std::collections::HashMap<String, Value> {
        let missing: Vec<String> = {
            let cache = self.defaults.lock().unwrap_or_else(|poison| poison.into_inner());
            components.iter().filter(|name| !cache.contains_key(*name)).cloned().collect()
        };
        if !missing.is_empty() {
            let request = editing::ComponentDefaultsRequest { components: missing.clone() };
            // A game that cannot answer: no defaults, asked again next time.
            if let Ok(reply) = self.call(editing::methods::COMPONENT_DEFAULTS, serde_json::to_value(request).ok())
                && let Ok(mut reply) = serde_json::from_value::<editing::ComponentDefaults>(reply)
            {
                let mut cache = self.defaults.lock().unwrap_or_else(|poison| poison.into_inner());
                for name in missing {
                    let value = reply.defaults.remove(&name);
                    cache.insert(name, value);
                }
            }
        }
        let cache = self.defaults.lock().unwrap_or_else(|poison| poison.into_inner());
        components.iter().filter_map(|name| Some((name.clone(), cache.get(name)?.clone()?))).collect()
    }

    /// Writes `value` to the field `path` (reflection path syntax,
    /// for example `.translation`) of the component. With an empty `path` it replaces
    /// the whole component.
    pub fn write_field(&self, entity: u64, component: &str, path: &str, value: Value) -> Result<()> {
        if path.is_empty() {
            self.call(
                "world.insert_components",
                Some(json!({ "entity": entity, "components": { component: value } })),
            )?;
        } else {
            self.call(
                "world.mutate_components",
                Some(json!({ "entity": entity, "component": component, "path": path, "value": value })),
            )?;
        }
        Ok(())
    }
}

/// The entities as the game lists them ([`BrpClient::list_entities`]), by id.
fn rows(list: editing::ListedEntities, detect: &[(crate::icons::EntityIcon, String)]) -> Vec<EntityRow> {
    let icon = |place: &u32| detect.get(*place as usize).map(|(kind, _)| *kind);
    let kinds: Vec<Vec<crate::icons::EntityIcon>> = list.kinds.iter().map(|kind| kind.iter().filter_map(icon).collect()).collect();
    let words = &list.words;
    let row = |entity: editing::ListedEntity| {
        let word = |place: usize| words.get((*entity.words.get(place)?)? as usize).map(String::as_str).filter(|word| !word.is_empty());
        let mut kinds = kinds.get(entity.kind as usize).cloned().unwrap_or_default();
        for kind in kinds.iter_mut().filter(|kind| kind.is_shape()) {
            *kind = crate::icons::shape_called(word(3));
        }
        EntityRow {
            id: entity.entity,
            parent: entity.parent,
            kinds,
            folder: word(0).map(crate::folders::normalize).filter(|path| !path.is_empty()),
            script: word(1).map(str::to_owned),
            actor: word(2).map(str::to_owned),
            away: false,
            name: entity.name,
        }
    };
    let mut rows: Vec<EntityRow> = list.entities.into_iter().map(row).collect();
    rows.sort_by_key(|row| row.id);
    rows
}

/// The rows of what is loaded and, for the rest, of what is known of it. Both by id.
pub fn with_the_rest(live: Vec<EntityRow>, known: &[EntityRow]) -> Vec<EntityRow> {
    let mut out = Vec::with_capacity(live.len().max(known.len()));
    let mut known = known.iter().peekable();
    for row in live {
        out.extend(std::iter::from_fn(|| known.next_if(|other| other.id < row.id)).cloned());
        known.next_if(|other| other.id == row.id);
        out.push(row);
    }
    out.extend(known.cloned());
    out
}

/// Label of an unnamed entity, in the Bevy format (`index v generation`).
pub fn entity_label(id: u64) -> String {
    // In the bits of `Entity` the index is stored negated (it is a `NonMaxU32`), the
    // generation is in the upper half.
    let index = u32::MAX - id as u32;
    let generation = (id >> 32) as u32;
    format!("Entity {index}v{generation}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_timeout_follows_the_frame_time() {
        assert_eq!(call_timeout(16), Duration::from_secs(3));
        assert_eq!(call_timeout(110), Duration::from_millis(4_400));
        assert_eq!(call_timeout(2_000), Duration::from_secs(30));
    }

    #[test]
    fn reads_the_list_of_the_game() {
        use crate::icons::EntityIcon;
        let detect = [(EntityIcon::Script, "a::Script".to_owned()), (EntityIcon::Cube, "a::Shape".to_owned())];
        let list = json!({
            "kinds": [[], [0, 1]],
            "words": ["Village//Houses", "door.ox", "Sphere", ""],
            "entities": [{ "e": 9, "k": 0 }, { "e": 7, "n": "Ball", "p": 9, "k": 1, "w": [0, 1, 3, 2] }],
        });
        let plain = |id: u64| EntityRow { id, name: None, parent: None, kinds: Vec::new(), script: None, actor: None, folder: None, away: false };
        let ball = EntityRow {
            name: Some("Ball".into()),
            parent: Some(9),
            kinds: vec![EntityIcon::Script, EntityIcon::Sphere],
            script: Some("door.ox".into()),
            folder: Some("Village/Houses".into()),
            ..plain(7)
        };
        assert_eq!(rows(serde_json::from_value(list).unwrap(), &detect), [ball, plain(9)]);
    }

    #[test]
    fn labels_like_bevy() {
        // Bevy prints this entity as "465v0".
        assert_eq!(entity_label(4_294_966_830), "Entity 465v0");
    }
}

/// Editing operations (protocol 3, `oxide_protocol::editing`).
impl BrpClient {
    pub fn select_many(&self, entities: &[u64]) -> Result<()> {
        let selection = Selection {
            entity: entities.last().copied(),
            entities: entities.to_vec(),
        };
        self.call(methods::EDITOR_SELECT, Some(serde_json::to_value(selection)?))?;
        Ok(())
    }

    /// Keys, mouse and gamepad for the running game; it answers at once.
    pub fn play_input(&self, input: &editing::PlayInput) -> Result<editing::PlayInputState> {
        self.call_typed(editing::methods::PLAY_INPUT, input)
    }

    pub fn play_input_state(&self, id: u64) -> Result<editing::PlayInputState> {
        self.call_typed(editing::methods::PLAY_INPUT_STATE, editing::PlayInputState { id, ..Default::default() })
    }

    pub fn play_start(&self, request: &editing::PlayStart) -> Result<editing::PlayStarted> {
        self.call_typed(editing::methods::PLAY_START, request)
    }

    pub fn play_stop(&self) -> Result<editing::SceneRecovered> {
        Ok(serde_json::from_value(self.call(editing::methods::PLAY_STOP, None)?)?)
    }

    pub fn play_view(&self, view: editing::PlayView) -> Result<editing::PlayView> {
        self.call_typed(editing::methods::PLAY_VIEW, view)
    }

    pub fn create_entity(&self, kind: editing::EntityKind, parent: Option<u64>) -> Result<u64> {
        self.create_entities(kind, parent, None, None, None)?.first().copied().context("nothing was created")
    }

    /// The new entity, then what came with it.
    /// `position`, `viewport` and `ground`: see [`editing::CreateEntity`].
    pub fn create_entities(&self, kind: editing::EntityKind, parent: Option<u64>, position: Option<[f32; 3]>, viewport: Option<[f32; 2]>, ground: Option<[f32; 2]>) -> Result<Vec<u64>> {
        let created: editing::EntityList = self.call_typed(editing::methods::ENTITY_CREATE, editing::CreateEntity { kind, parent, position, viewport, ground })?;
        Ok(created.entities)
    }

    pub fn change_mesh(&self, request: &editing::ChangeMesh) -> Result<editing::ChangedMeshes> {
        self.call_typed(editing::methods::ENTITY_CHANGE_MESH, request)
    }

    pub fn spawn_asset(&self, request: &editing::SpawnAsset) -> Result<u64> {
        let created: editing::EntityId = self.call_typed(editing::methods::ASSET_SPAWN, request)?;
        Ok(created.entity)
    }

    pub fn reload_assets(&self, paths: &[String], moved: &[(String, String)]) -> Result<editing::ReloadedAssets> {
        self.call_typed(editing::methods::ASSET_RELOAD, editing::ReloadAssets { paths: paths.to_vec(), moved: moved.to_vec() })
    }

    pub fn serialize_entities(&self, entities: &[u64]) -> Result<editing::SerializedEntities> {
        self.call_level(editing::methods::ENTITY_SERIALIZE, editing::EntityList { entities: entities.to_vec() })
    }

    pub fn spawn_entities(&self, request: &editing::SpawnEntities) -> Result<editing::SpawnedEntities> {
        self.call_level(editing::methods::ENTITY_SPAWN, request)
    }

    pub fn despawn_entities(&self, entities: &[u64]) -> Result<editing::SerializedEntities> {
        self.call_level(editing::methods::ENTITY_DESPAWN, editing::EntityList { entities: entities.to_vec() })
    }

    pub fn reparent(&self, entities: &[u64], parent: Option<u64>) -> Result<Vec<u64>> {
        let changed: editing::EntityList =
            self.call_level(editing::methods::ENTITY_REPARENT, editing::Reparent { entities: entities.to_vec(), parent })?;
        Ok(changed.entities)
    }

    /// Creates a terrain and an entity that shows it.
    pub fn create_terrain(&self, request: &oxide_protocol::terrain::CreateTerrain) -> Result<(u64, editing::SerializedEntities)> {
        let reply = self.call(oxide_protocol::terrain::methods::CREATE, Some(serde_json::to_value(request)?))?;
        let created: editing::EntityId = serde_json::from_value(reply)?;
        Ok((created.entity, self.serialize_entities(&[created.entity])?))
    }

    /// A terrain change; `None` if nothing changed.
    pub fn edit_terrain(&self, method: &str, params: Value) -> Result<Option<oxide_protocol::terrain::TerrainEdit>> {
        Ok(serde_json::from_value(self.call(method, Some(params))?)?)
    }

    pub fn add_default_component(&self, entity: u64, component: &str) -> Result<Value> {
        self.call(
            editing::methods::COMPONENT_ADD_DEFAULT,
            Some(serde_json::to_value(editing::ComponentRef { entity, component: component.to_owned() })?),
        )
    }

    pub fn insert_component(&self, entity: u64, component: &str, value: Value) -> Result<()> {
        self.call(
            "world.insert_components",
            Some(json!({ "entity": entity, "components": { component: value } })),
        )?;
        Ok(())
    }

    pub fn remove_component(&self, entity: u64, component: &str) -> Result<()> {
        self.call(
            "world.remove_components",
            Some(json!({ "entity": entity, "components": [component] })),
        )?;
        Ok(())
    }

    pub fn set_gizmo_space(&self, space: oxide_protocol::GizmoSpace) -> Result<()> {
        self.call(editing::methods::GIZMO_SET_SPACE, Some(serde_json::to_value(space)?))?;
        Ok(())
    }

    pub fn set_snap(&self, snap: editing::Snap) -> Result<()> {
        self.call(editing::methods::GIZMO_SET_SNAP, Some(serde_json::to_value(snap)?))?;
        Ok(())
    }

    pub fn set_view_mode(&self, mode: editing::ViewMode) -> Result<()> {
        self.call(editing::methods::VIEW_SET_MODE, Some(serde_json::to_value(mode)?))?;
        Ok(())
    }

    pub fn set_camera_speed(&self, speed: f32) -> Result<()> {
        self.call(editing::methods::VIEW_CAMERA_SPEED, Some(serde_json::to_value(editing::CameraSpeed { speed })?))?;
        Ok(())
    }

    pub fn set_view_quality(&self, quality: editing::ViewQuality) -> Result<()> {
        self.call(editing::methods::VIEW_QUALITY, Some(serde_json::to_value(quality)?))?;
        Ok(())
    }

    /// The renderer visualizers the game knows how to draw. A game without the
    /// Oxide renderer does not have the method: then the list is empty.
    pub fn view_modes(&self) -> Result<Vec<oxide_protocol::visualization::VisualizationInfo>> {
        Ok(serde_json::from_value(self.call(oxide_protocol::visualization::methods::VIEW_MODES, None)?)?)
    }

    pub fn stats(&self) -> Result<editing::Stats> {
        Ok(serde_json::from_value(self.call(editing::methods::STATS, None)?)?)
    }
}
