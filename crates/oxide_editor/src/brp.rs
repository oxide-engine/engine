//! Client del Bevy Remote Protocol (JSON-RPC su HTTP locale).
//!
//! Le chiamate sono bloccanti: vanno fatte fuori dal thread dell'interfaccia
//! (`cx.background_executor()`), mai dentro `render` o un listener.

use anyhow::{Context as _, Result, bail};
use oxide_protocol::editing;
use oxide_protocol::{
    EditorPoll, GizmoMode, Hello, PickRequest, PickResult, SceneLoaded, ScenePath, SceneSaved, Selection,
    Simulation, ViewportAttach, methods,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::time::Duration;

pub const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
pub const NAME: &str = "bevy_ecs::name::Name";
pub const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
pub const EDITOR_ONLY: &str = "oxide_remote::editor::EditorOnly";
/// The component that runs a Tarsia script on an entity.
pub const TARSIA_SCRIPT: &str = "oxide_tarsia::bevy_runtime::TarsiaScript";
/// La cartella dell'Outliner di un'entità (`oxide_runtime::folders`).
pub const EDITOR_FOLDER: &str = "oxide_runtime::folders::EditorFolder";
/// I pezzi di un'istanza di asset (i nodi di un glTF): l'Outliner mostra l'istanza.
pub const ASSET_PART: &str = "oxide_remote::editor::AssetPart";

pub struct BrpClient {
    agent: ureq::Agent,
    url: String,
    /// Ultimo tempo di frame del gioco, in ms: il gioco risponde al BRP una
    /// volta per frame, quindi un gioco lento ha bisogno di più tempo.
    frame_ms: std::sync::atomic::AtomicU32,
}

/// Il timeout di una chiamata: almeno 3 s, o 40 frame del gioco, al più 30 s.
fn call_timeout(frame_ms: u32) -> Duration {
    Duration::from_millis((u64::from(frame_ms) * 40).clamp(3_000, 30_000))
}

/// Un'entità per l'outliner.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRow {
    pub id: u64,
    pub name: Option<String>,
    pub parent: Option<u64>,
    /// I tipi riconosciuti fra i componenti dell'entità (per l'icona).
    pub kinds: Vec<crate::icons::EntityIcon>,
    /// Lo script Tarsia dell'entità (`TarsiaScript.script`), se ne ha uno.
    pub script: Option<String>,
    /// La cartella dell'Outliner (`EditorFolder`), per le radici.
    pub folder: Option<String>,
}

/// I componenti di un'entità, come li serve il BRP.
#[derive(Debug, Clone, Default)]
pub struct EntityComponents {
    /// Componenti letti, per nome completo del tipo.
    pub values: Vec<(String, Value)>,
    /// Componenti presenti ma non leggibili (non serializzabili), con il motivo.
    pub unreadable: Vec<(String, String)>,
    /// Gli asset del Content usati attraverso gli handle.
    pub assets: Vec<String>,
    /// The settings of the entity's Tarsia script (`oxide.tarsia.fields`).
    pub script_fields: Option<Value>,
}

impl BrpClient {
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder().build().into();
        Self {
            agent,
            url: format!("http://127.0.0.1:{port}"),
            frame_ms: std::sync::atomic::AtomicU32::new(16),
        }
    }

    /// Aggiorna il tempo di frame del gioco (dalle statistiche del viewport).
    pub fn set_frame_time(&self, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.frame_ms.store(ms.round() as u32, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let mut request = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        let timeout = call_timeout(self.frame_ms.load(std::sync::atomic::Ordering::Relaxed));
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

    pub fn hello(&self) -> Result<Hello> {
        Ok(serde_json::from_value(self.call(methods::HELLO, None)?)?)
    }

    pub fn attach_viewport(&self, attach: ViewportAttach) -> Result<()> {
        self.call(methods::VIEWPORT_ATTACH, Some(serde_json::to_value(attach)?))?;
        Ok(())
    }

    pub fn poll(&self) -> Result<EditorPoll> {
        Ok(serde_json::from_value(self.call(methods::EDITOR_POLL, None)?)?)
    }


    #[allow(dead_code)]
    pub fn pick(&self, x: f32, y: f32) -> Result<PickResult> {
        self.call_typed(methods::PICK, PickRequest { x, y })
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
        self.call_typed(methods::SCENE_SAVE, ScenePath { path: path.to_owned() })
    }

    pub fn copy_scene(&self) -> Result<editing::SceneCopy> {
        self.call_typed(editing::methods::SCENE_COPY, Value::Null)
    }

    pub fn recover_scene(&self, copy: &editing::SceneCopy) -> Result<editing::SceneRecovered> {
        self.call_typed(editing::methods::SCENE_RECOVER, copy)
    }

    pub fn set_editor_camera(&self, pose: &editing::CameraPose) -> Result<()> {
        self.call(editing::methods::VIEW_CAMERA, Some(serde_json::to_value(pose)?))?;
        Ok(())
    }

    pub fn frame_selection(&self) -> Result<()> {
        self.call(editing::methods::VIEW_FRAME, None)?;
        Ok(())
    }

    pub fn new_scene(&self) -> Result<SceneLoaded> {
        Ok(serde_json::from_value(self.call(methods::SCENE_NEW, None)?)?)
    }

    pub fn load_scene(&self, path: &str) -> Result<SceneLoaded> {
        self.call_typed(methods::SCENE_LOAD, ScenePath { path: path.to_owned() })
    }

    /// Le entità della scena (con un `Transform`, escluse quelle dell'editor).
    /// Le entità della scena. `detect` sono i componenti (con il percorso
    /// completo dallo schema) che danno l'icona dell'Outliner.
    /// `folders`: il gioco conosce `EditorFolder` (uno compilato con un engine
    /// più vecchio no, e la query fallirebbe).
    pub fn list_entities(&self, detect: &[(crate::icons::EntityIcon, String)], folders: bool) -> Result<Vec<EntityRow>> {
        let has: Vec<&str> = detect.iter().map(|(_, path)| path.as_str()).collect();
        // Lo script si legge (non basta sapere che c'è): l'Outliner ne mostra il nome.
        let script = detect.iter().find(|(kind, _)| *kind == crate::icons::EntityIcon::Script).map(|(_, path)| path.clone());
        let mut option = vec![NAME.to_owned(), CHILD_OF.to_owned()];
        if folders {
            option.push(EDITOR_FOLDER.to_owned());
        }
        option.extend(script.clone());
        let result = self.call(
            "world.query",
            Some(json!({
                "data": { "option": option, "has": has },
                "filter": { "with": [TRANSFORM], "without": [EDITOR_ONLY, ASSET_PART] },
            })),
        )?;
        let rows = result.as_array().context("world.query: unexpected response")?;
        let mut entities: Vec<EntityRow> = rows
            .iter()
            .filter_map(|row| {
                let mut entity = parse_row(row)?;
                if let Some(flags) = row.get("has").and_then(Value::as_object) {
                    entity.kinds = detect
                        .iter()
                        .filter(|(_, path)| flags.get(path).and_then(Value::as_bool) == Some(true))
                        .map(|(kind, _)| *kind)
                        .collect();
                }
                if let Some(path) = &script {
                    entity.script = row
                        .get("components")
                        .and_then(|components| components.get(path))
                        .and_then(|value| value.get("script"))
                        .and_then(Value::as_str)
                        .filter(|script| !script.is_empty())
                        .map(str::to_owned);
                }
                Some(entity)
            })
            .collect();
        entities.sort_by_key(|row| row.id);
        Ok(entities)
    }

    /// Lo schema di reflection di tutti i tipi registrati nel gioco.
    pub fn registry_schema(&self) -> Result<Value> {
        self.call("registry.schema", Some(json!({})))
    }

    pub fn entity_components(&self, entity: u64) -> Result<EntityComponents> {
        let names = self.call("world.list_components", Some(json!({ "entity": entity })))?;
        let names: Vec<String> = serde_json::from_value(names)?;
        let result = self.call(
            "world.get_components",
            Some(json!({ "entity": entity, "components": names, "strict": false })),
        )?;
        let mut out = EntityComponents::default();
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
        // Un gioco compilato con un engine più vecchio non lo sa dire.
        if let Ok(used) = self.call(oxide_protocol::editing::methods::ENTITY_ASSETS, Some(json!({ "entity": entity }))) {
            out.assets = serde_json::from_value::<oxide_protocol::editing::EntityAssets>(used)?.assets;
        }
        if out.values.iter().any(|(name, _)| name == TARSIA_SCRIPT) {
            out.script_fields = self.call(oxide_protocol::editing::methods::TARSIA_FIELDS, Some(json!({ "entity": entity }))).ok();
        }
        out.values.sort_by(|a, b| a.0.cmp(&b.0));
        out.unreadable.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Scrive `value` nel campo `path` (sintassi dei percorsi di reflection,
    /// per esempio `.translation`) del componente. Con `path` vuoto sostituisce
    /// l'intero componente.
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

fn parse_row(row: &Value) -> Option<EntityRow> {
    let id = row.get("entity")?.as_u64()?;
    let components = row.get("components")?;
    // `Name` è arrivato sia come stringa sia come oggetto `{ name, hash }`
    // a seconda della versione di Bevy.
    let name = match components.get(NAME) {
        Some(Value::String(name)) => Some(name.clone()),
        Some(Value::Object(fields)) => fields.get("name").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    };
    let parent = components.get(CHILD_OF).and_then(Value::as_u64);
    let folder = components
        .get(EDITOR_FOLDER)
        .and_then(|folder| folder.get("path"))
        .and_then(Value::as_str)
        .map(crate::folders::normalize)
        .filter(|path| !path.is_empty());
    Some(EntityRow { id, name, parent, kinds: Vec::new(), script: None, folder })
}

/// Etichetta di un'entità senza nome, nel formato di Bevy (`indice v generazione`).
pub fn entity_label(id: u64) -> String {
    // Nei bit di `Entity` l'indice è salvato negato (è un `NonMaxU32`), la
    // generazione sta nella metà alta.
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
    fn parses_rows_with_name_and_parent() {
        let named = json!({
            "entity": 7,
            "components": { NAME: "Cube", CHILD_OF: 3 }
        });
        assert_eq!(
            parse_row(&named),
            Some(EntityRow { id: 7, name: Some("Cube".into()), parent: Some(3), kinds: Vec::new(), script: None, folder: None })
        );

        let unnamed = json!({ "entity": 9, "components": {} });
        assert_eq!(parse_row(&unnamed), Some(EntityRow { id: 9, name: None, parent: None, kinds: Vec::new(), script: None, folder: None }));
    }

    #[test]
    fn labels_like_bevy() {
        // Bevy stampa questa entità come "465v0".
        assert_eq!(entity_label(4_294_966_830), "Entity 465v0");
    }
}

/// Operazioni di editing (protocollo 3, `oxide_protocol::editing`).
impl BrpClient {
    pub fn select_many(&self, entities: &[u64]) -> Result<()> {
        let selection = Selection {
            entity: entities.last().copied(),
            entities: entities.to_vec(),
        };
        self.call(methods::EDITOR_SELECT, Some(serde_json::to_value(selection)?))?;
        Ok(())
    }

    pub fn play_start(&self) -> Result<()> {
        self.call(editing::methods::PLAY_START, None)?;
        Ok(())
    }

    pub fn play_stop(&self) -> Result<editing::SceneRecovered> {
        Ok(serde_json::from_value(self.call(editing::methods::PLAY_STOP, None)?)?)
    }

    pub fn play_view(&self, view: editing::PlayView) -> Result<editing::PlayView> {
        self.call_typed(editing::methods::PLAY_VIEW, view)
    }

    pub fn create_entity(&self, kind: editing::EntityKind, parent: Option<u64>) -> Result<u64> {
        let created: editing::EntityId = self.call_typed(editing::methods::ENTITY_CREATE, editing::CreateEntity { kind, parent })?;
        Ok(created.entity)
    }

    pub fn spawn_asset(&self, request: &editing::SpawnAsset) -> Result<u64> {
        let created: editing::EntityId = self.call_typed(editing::methods::ASSET_SPAWN, request)?;
        Ok(created.entity)
    }

    pub fn reload_assets(&self, paths: &[String]) -> Result<editing::ReloadedAssets> {
        self.call_typed(editing::methods::ASSET_RELOAD, editing::ReloadAssets { paths: paths.to_vec() })
    }

    pub fn serialize_entities(&self, entities: &[u64]) -> Result<editing::SerializedEntities> {
        self.call_typed(editing::methods::ENTITY_SERIALIZE, editing::EntityList { entities: entities.to_vec() })
    }

    pub fn spawn_entities(&self, request: &editing::SpawnEntities) -> Result<editing::SpawnedEntities> {
        self.call_typed(editing::methods::ENTITY_SPAWN, request)
    }

    pub fn despawn_entities(&self, entities: &[u64]) -> Result<editing::SerializedEntities> {
        self.call_typed(editing::methods::ENTITY_DESPAWN, editing::EntityList { entities: entities.to_vec() })
    }

    pub fn reparent(&self, entities: &[u64], parent: Option<u64>) -> Result<Vec<u64>> {
        let changed: editing::EntityList =
            self.call_typed(editing::methods::ENTITY_REPARENT, editing::Reparent { entities: entities.to_vec(), parent })?;
        Ok(changed.entities)
    }

    /// Crea un terreno e un'entità che lo mostra.
    pub fn create_terrain(&self, request: &oxide_protocol::terrain::CreateTerrain) -> Result<(u64, editing::SerializedEntities)> {
        let reply = self.call(oxide_protocol::terrain::methods::CREATE, Some(serde_json::to_value(request)?))?;
        let created: editing::EntityId = serde_json::from_value(reply)?;
        Ok((created.entity, self.serialize_entities(&[created.entity])?))
    }

    /// Una modifica del terreno; `None` se non ha cambiato niente.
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

    /// I visualizer del renderer che il gioco sa disegnare. Un gioco senza
    /// renderer di Oxide non ha il metodo: allora l'elenco è vuoto.
    pub fn view_modes(&self) -> Result<Vec<oxide_protocol::visualization::VisualizationInfo>> {
        Ok(serde_json::from_value(self.call(oxide_protocol::visualization::methods::VIEW_MODES, None)?)?)
    }

    pub fn stats(&self) -> Result<editing::Stats> {
        Ok(serde_json::from_value(self.call(editing::methods::STATS, None)?)?)
    }
}
