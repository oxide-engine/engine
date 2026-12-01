//! Client del Bevy Remote Protocol (JSON-RPC su HTTP locale).
//!
//! Le chiamate sono bloccanti: vanno fatte fuori dal thread dell'interfaccia.

use anyhow::{Context as _, Result, bail};
use oxide_protocol::{Hello, ViewportBounds, methods};
use serde_json::{Value, json};
use std::time::Duration;

const TRANSFORM: &str = "bevy_transform::components::transform::Transform";
const NAME: &str = "bevy_ecs::name::Name";

pub struct BrpClient {
    agent: ureq::Agent,
    url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntityRow {
    pub id: u64,
    pub name: String,
    pub translation: [f64; 3],
}

impl BrpClient {
    pub fn new(port: u16) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .into();
        Self {
            agent,
            url: format!("http://127.0.0.1:{port}"),
        }
    }

    fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let mut request = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        let mut response = self.agent.post(&self.url).send_json(&request)?;
        let reply: Value = response.body_mut().read_json()?;
        if let Some(error) = reply.get("error") {
            bail!("{method}: {error}");
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    pub fn hello(&self) -> Result<Hello> {
        Ok(serde_json::from_value(self.call(methods::HELLO, None)?)?)
    }

    pub fn set_viewport_bounds(&self, bounds: ViewportBounds) -> Result<()> {
        self.call(methods::VIEWPORT_SET_BOUNDS, Some(serde_json::to_value(bounds)?))?;
        Ok(())
    }

    /// Tutte le entità con un `Transform`, con il nome se ne hanno uno.
    pub fn list_entities(&self) -> Result<Vec<EntityRow>> {
        let result = self.call(
            "world.query",
            Some(json!({ "data": { "components": [TRANSFORM], "option": [NAME] } })),
        )?;
        let rows = result.as_array().context("world.query: risposta inattesa")?;
        let mut entities: Vec<EntityRow> = rows.iter().filter_map(parse_row).collect();
        entities.sort_by_key(|row| row.id);
        Ok(entities)
    }

    pub fn set_translation_x(&self, entity: u64, x: f64) -> Result<()> {
        self.call(
            "world.mutate_components",
            Some(json!({
                "entity": entity,
                "component": TRANSFORM,
                "path": ".translation.x",
                "value": x,
            })),
        )?;
        Ok(())
    }
}

fn parse_row(row: &Value) -> Option<EntityRow> {
    let id = row.get("entity")?.as_u64()?;
    let components = row.get("components")?;
    let translation = components.get(TRANSFORM)?.get("translation")?.as_array()?;
    let axis = |index: usize| translation.get(index).and_then(Value::as_f64);
    // `Name` è arrivato sia come stringa sia come oggetto `{ name, hash }`
    // a seconda della versione di Bevy.
    let name = match components.get(NAME) {
        Some(Value::String(name)) => name.clone(),
        Some(Value::Object(fields)) => fields.get("name")?.as_str()?.to_owned(),
        _ => format!("Entity {id}"),
    };
    Some(EntityRow {
        id,
        name,
        translation: [axis(0)?, axis(1)?, axis(2)?],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_and_unnamed_rows() {
        let named = json!({
            "entity": 7,
            "components": {
                TRANSFORM: { "translation": [1.0, 2.0, 3.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1] },
                NAME: "Cube",
            }
        });
        assert_eq!(
            parse_row(&named),
            Some(EntityRow { id: 7, name: "Cube".into(), translation: [1.0, 2.0, 3.0] })
        );

        let unnamed = json!({
            "entity": 9,
            "components": { TRANSFORM: { "translation": [0.0, 0.0, 0.0] } }
        });
        assert_eq!(parse_row(&unnamed).map(|row| row.name), Some("Entity 9".to_owned()));
    }
}
