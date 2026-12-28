//! The terrain control API (`terrain.*`, `foliage.*`): the same operations
//! as the Landscape panel, for the CLI and agents. Every change goes into the
//! undo history.

use crate::brp::BrpClient;
use crate::control::{Step, client};
use crate::panels::Panels;
use crate::project::ProjectState;
use crate::session::Session;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::terrain::{
    self, CHUNK_QUADS, CreateTerrain, FoliageType, SetTerrain, StrokeTerrain, TerrainDef, TerrainEdit, TerrainInfo, TerrainLayer, TerrainList, Tool, ToolBrush,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    if !method.starts_with("terrain.") && !method.starts_with("foliage.") {
        return None;
    }
    Some(run(method, params.clone(), cx))
}

fn run(method: &str, params: Value, cx: &mut App) -> Result<Step> {
    let client = client(cx)?;
    Ok(match method {
        methods::TERRAIN_LIST => ask(move || client.call(terrain::methods::STATE, None)),
        methods::TERRAIN_SAMPLE => ask(move || client.call(terrain::methods::SAMPLE, Some(params))),
        methods::TERRAIN_AREA => ask(move || client.call(terrain::methods::AREA, Some(params))),
        methods::TERRAIN_SCATTER => ask(move || client.call(terrain::methods::SCATTER, Some(params))),
        methods::TERRAIN_CREATE => {
            let size = number(&params, "size")?.unwrap_or(512.0) as u32;
            let chunks = (size / CHUNK_QUADS).max(1);
            let request = CreateTerrain {
                asset: text(&params, "asset").unwrap_or_default(),
                def: Some(TerrainDef { chunks: [chunks; 2], ..Default::default() }),
                heightmap: text(&params, "heightmap"),
            };
            Session::global(cx).update(cx, |session, cx| session.create_terrain(request, cx));
            Step::Done(json!("creating"))
        }
        methods::TERRAIN_SET => change(client, params, |def, patch| merge(def, patch)),
        methods::TERRAIN_LAYER => change(client, params, |def, patch| {
            let layer = patch.remove("layer").context("`layer`: name or index, or a new name")?;
            let i = match layer_index(def, &layer) {
                Some(i) => i,
                None => {
                    let name = layer.as_str().context("there is no such layer")?.to_owned();
                    if def.layers.len() == terrain::MAX_LAYERS {
                        bail!("a terrain has at most {} layers", terrain::MAX_LAYERS);
                    }
                    def.layers.push(TerrainLayer { name, ..Default::default() });
                    def.layers.len() - 1
                }
            };
            if patch.remove("remove") == Some(json!(true)) {
                def.layers.remove(i);
                return Ok(());
            }
            merge(&mut def.layers[i], patch)
        }),
        methods::FOLIAGE_SET => {
            if let Some(mesh) = text(&params, "mesh")
                && !mesh.is_empty()
                && ProjectState::global(cx).read(cx).current.as_ref().is_some_and(|open| open.record(&mesh).is_none())
            {
                bail!("{mesh} is not in the project");
            }
            if let Some(material) = text(&params, "material")
                && !material.is_empty()
                && ProjectState::global(cx).read(cx).current.as_ref().is_some_and(|open| open.record(&material).is_none())
            {
                bail!("{material} is not in the project");
            }
            change(client, params, |def, patch| {
                let name = patch.get("name").and_then(Value::as_str).context("`name` required")?.to_owned();
                let found = def.foliage.iter().position(|kind| kind.name == name);
                if patch.remove("remove") == Some(json!(true)) {
                    def.foliage.remove(found.context("there is no such plant")?);
                    return Ok(());
                }
                let i = found.unwrap_or_else(|| def.add_foliage(FoliageType::default()));
                // The id is the plant's own: a patch does not change it.
                patch.remove("id");
                merge(&mut def.foliage[i], patch)
            })
        }
        methods::TERRAIN_IMPORT => {
            let file = text(&params, "file").context("`file` required")?;
            edit(move || {
                let asset = find(&client, &params)?.asset;
                client.edit_terrain(terrain::methods::IMPORT, json!({ "asset": asset, "file": file }))
            })
        }
        methods::TERRAIN_STROKE | methods::FOLIAGE_PAINT => {
            let foliage = method == methods::FOLIAGE_PAINT;
            edit(move || {
                let info = find(&client, &params)?;
                let mut brush = brush(&info, &params)?;
                if foliage {
                    brush.tool = Tool::Foliage;
                }
                let points = serde_json::from_value(params.get("points").cloned().context("`points`: [[x, y], …]")?)?;
                let seconds = number(&params, "seconds")?.unwrap_or(0.5);
                client.edit_terrain(terrain::methods::STROKE, serde_json::to_value(StrokeTerrain { asset: info.asset, brush, points, seconds })?)
            })
        }
        // The mouse tool: the Landscape panel holds it.
        methods::TERRAIN_TOOL => {
            if params.get("tool").is_some_and(Value::is_null) {
                let panel = cx.global::<Panels>().landscape.clone();
                panel.update(cx, |panel, cx| panel.choose(None, cx));
                return Ok(Step::Done(json!({ "brush": null })));
            }
            Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(brush(&find(&client, &params)?, &params)?)?)),
                after: Some(Box::new(|value, cx| {
                    let brush = serde_json::from_value(value.clone()).ok();
                    let panel = cx.global::<Panels>().landscape.clone();
                    panel.update(cx, |panel, cx| panel.choose(brush, cx));
                })),
            }
        }
        other => bail!("unknown method {other}"),
    })
}

fn text(params: &Value, key: &str) -> Option<String> {
    params.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(params: &Value, key: &str) -> Result<Option<f32>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_f64().map(|v| Some(v as f32)).ok_or_else(|| anyhow!("`{key}` must be a number")),
    }
}

fn ask(work: impl FnOnce() -> Result<Value> + Send + 'static) -> Step {
    Step::Offload { work: Box::new(work), after: None }
}

/// A change: the game makes it, the editor history remembers it.
fn edit(work: impl FnOnce() -> Result<Option<TerrainEdit>> + Send + 'static) -> Step {
    Step::Offload {
        work: Box::new(move || Ok(serde_json::to_value(work()?)?)),
        after: Some(Box::new(|value, cx| {
            if let Ok(Some(edit)) = serde_json::from_value::<Option<TerrainEdit>>(value.clone()) {
                Session::global(cx).update(cx, |session, cx| session.record_terrain(edit, cx));
            }
        })),
    }
}

/// Changes the definition with the received fields (all except `terrain`).
fn change(client: std::sync::Arc<BrpClient>, params: Value, apply: impl FnOnce(&mut TerrainDef, &mut Map<String, Value>) -> Result<()> + Send + 'static) -> Step {
    edit(move || {
        let info = find(&client, &params)?;
        let mut def = info.def.context("the terrain is still loading")?;
        let mut patch = params.as_object().cloned().unwrap_or_default();
        patch.remove("terrain");
        apply(&mut def, &mut patch)?;
        client.edit_terrain(terrain::methods::SET, serde_json::to_value(SetTerrain { asset: info.asset, def })?)
    })
}

/// The terrain given by `terrain` (file or name), or the first.
fn find(client: &BrpClient, params: &Value) -> Result<TerrainInfo> {
    let list: TerrainList = serde_json::from_value(client.call(terrain::methods::STATE, None)?)?;
    let wanted = text(params, "terrain");
    let found = list.terrains.into_iter().find(|info| wanted.as_ref().is_none_or(|wanted| info.asset == *wanted || info.name == *wanted));
    found.context("there is no such terrain in the level: create it with terrain.create")
}

/// Changes the given fields; those that do not exist are an error.
fn merge<T: Serialize + DeserializeOwned>(value: &mut T, patch: &Map<String, Value>) -> Result<()> {
    let mut whole = serde_json::to_value(&*value)?;
    merge_fields(whole.as_object_mut().context("not an object")?, patch)?;
    *value = serde_json::from_value(whole)?;
    Ok(())
}

/// The fields of a group (`virtual_texture`) that are not in the patch stay as they are.
fn merge_fields(fields: &mut Map<String, Value>, patch: &Map<String, Value>) -> Result<()> {
    for (key, new) in patch {
        match (fields.get_mut(key), new) {
            (Some(Value::Object(old)), Value::Object(new)) => merge_fields(old, new)?,
            (Some(old), new) => *old = new.clone(),
            (None, _) => bail!("unknown field `{key}`; one of {}", fields.keys().cloned().collect::<Vec<_>>().join(", ")),
        }
    }
    Ok(())
}

fn layer_index(def: &TerrainDef, layer: &Value) -> Option<usize> {
    match layer {
        Value::Number(i) => i.as_u64().map(|i| i as usize).filter(|i| *i < def.layers.len()),
        Value::String(name) => def.layers.iter().position(|layer| layer.name == *name),
        _ => None,
    }
}

/// The brush described by the parameters; the layer can be given by name.
fn brush(info: &TerrainInfo, params: &Value) -> Result<ToolBrush> {
    let mut brush = ToolBrush::default();
    let mut patch = params.as_object().cloned().unwrap_or_default();
    for other in ["terrain", "points", "seconds"] {
        patch.remove(other);
    }
    if let Some(layer) = patch.get_mut("layer") {
        let def = info.def.as_ref().context("the terrain is still loading")?;
        *layer = json!(layer_index(def, layer).context("there is no such layer")?);
    }
    merge(&mut brush, &patch)?;
    Ok(brush)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_named_fields_change() {
        let mut layer = TerrainLayer::default();
        merge(&mut layer, json!({ "tiling": 8.0, "color": [1.0, 0.0, 0.0] }).as_object().unwrap()).unwrap();
        assert_eq!((layer.tiling, layer.color), (8.0, [1.0, 0.0, 0.0]));
        assert!(merge(&mut layer, json!({ "colour": 1 }).as_object().unwrap()).is_err());
    }

    #[test]
    fn a_field_of_a_group_changes_alone() {
        let mut def = TerrainDef::default();
        def.virtual_texture.memory = 64;
        merge(&mut def, json!({ "virtual_texture": { "enabled": false, "area": [0.0, 0.0, 8.0, 8.0] } }).as_object().unwrap()).unwrap();
        assert!(!def.virtual_texture.enabled);
        assert_eq!((def.virtual_texture.memory, def.virtual_texture.area), (64, Some([0.0, 0.0, 8.0, 8.0])));
        merge(&mut def, json!({ "virtual_texture": { "area": null } }).as_object().unwrap()).unwrap();
        assert_eq!(def.virtual_texture.area, None);
        assert!(merge(&mut def, json!({ "virtual_texture": { "size": 1 } }).as_object().unwrap()).is_err());
    }

    #[test]
    fn layers_by_name_or_index() {
        let def = TerrainDef::default();
        assert_eq!(layer_index(&def, &json!("Rock")), Some(2));
        assert_eq!(layer_index(&def, &json!(1)), Some(1));
        assert_eq!(layer_index(&def, &json!(9)), None);
    }
}
