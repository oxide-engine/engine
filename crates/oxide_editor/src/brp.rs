//! Client del Bevy Remote Protocol (JSON-RPC su HTTP locale).
//!
//! Le chiamate sono bloccanti: vanno fatte fuori dal thread dell'interfaccia
//! (`cx.background_executor()`), mai dentro `render` o un listener.

use anyhow::{Context as _, Result, bail};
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

pub struct BrpClient {
    agent: ureq::Agent,
    url: String,
}

/// Un'entità per l'outliner.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRow {
    pub id: u64,
    pub name: Option<String>,
    pub parent: Option<u64>,
}

/// I componenti di un'entità, come li serve il BRP.
#[derive(Debug, Clone, Default)]
pub struct EntityComponents {
    /// Componenti letti, per nome completo del tipo.
    pub values: Vec<(String, Value)>,
    /// Componenti presenti ma non leggibili (non serializzabili), con il motivo.
    pub unreadable: Vec<(String, String)>,
}

impl BrpClient {
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .into();
        Self {
            agent,
            url: format!("http://127.0.0.1:{port}"),
        }
    }

    pub fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let mut request = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        let mut response = self.agent.post(&self.url).send_json(&request)?;
        let reply: Value = response.body_mut().with_config().limit(64 * 1024 * 1024).read_json()?;
        if let Some(error) = reply.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            bail!("{method}: {message}");
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    fn call_typed<R: DeserializeOwned>(&self, method: &str, params: impl Serialize) -> Result<R> {
        let value = self.call(method, Some(serde_json::to_value(params)?))?;
        serde_json::from_value(value).with_context(|| format!("{method}: risposta inattesa"))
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

    pub fn select(&self, entity: Option<u64>) -> Result<()> {
        self.call(methods::EDITOR_SELECT, Some(serde_json::to_value(Selection { entity, entities: Vec::new() })?))?;
        Ok(())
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

    pub fn load_scene(&self, path: &str) -> Result<SceneLoaded> {
        self.call_typed(methods::SCENE_LOAD, ScenePath { path: path.to_owned() })
    }

    /// Le entità della scena (con un `Transform`, escluse quelle dell'editor).
    pub fn list_entities(&self) -> Result<Vec<EntityRow>> {
        let result = self.call(
            "world.query",
            Some(json!({
                "data": { "option": [NAME, CHILD_OF] },
                "filter": { "with": [TRANSFORM], "without": [EDITOR_ONLY] },
            })),
        )?;
        let rows = result.as_array().context("world.query: risposta inattesa")?;
        let mut entities: Vec<EntityRow> = rows.iter().filter_map(parse_row).collect();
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
    Some(EntityRow { id, name, parent })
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
    fn parses_rows_with_name_and_parent() {
        let named = json!({
            "entity": 7,
            "components": { NAME: "Cube", CHILD_OF: 3 }
        });
        assert_eq!(
            parse_row(&named),
            Some(EntityRow { id: 7, name: Some("Cube".into()), parent: Some(3) })
        );

        let unnamed = json!({ "entity": 9, "components": {} });
        assert_eq!(parse_row(&unnamed), Some(EntityRow { id: 9, name: None, parent: None }));
    }

    #[test]
    fn labels_like_bevy() {
        // Bevy stampa questa entità come "465v0".
        assert_eq!(entity_label(4_294_966_830), "Entity 465v0");
    }
}
