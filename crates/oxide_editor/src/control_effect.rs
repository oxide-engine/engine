//! Control API of particle effects (`effect.*`): an agent edits the open
//! document as the user would with the module stack, with undo and the live
//! preview.

use crate::control_material::{value_from_json, value_to_json};
use crate::effect::{self, EffectEditor};
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use oxide_render::effect_model::{EffectDef, MODULE_KINDS, ModuleInfo, Widget, codegen};
use serde_json::{Value, json};

/// `Some` if the method belongs here.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    method.starts_with("effect.").then(|| run(method, params, cx))
}

fn editor(params: &Value, cx: &mut App) -> Result<Entity<EffectEditor>> {
    let path = params.get("path").and_then(Value::as_str).context("path required")?.replace('\\', "/");
    if let Some(editor) = effect::editor_for(&path) {
        return Ok(editor);
    }
    ensure!(path.ends_with(".oxfx"), "{path} is not a particle effect (.oxfx)");
    let workspace = Workspace::try_global(cx).context("no project is open")?;
    workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
    // The panel makes the editor at its first drawing: here it is needed now.
    effect::ensure_editor(&path, cx).map_err(|error| anyhow::anyhow!(error))
}

fn widget_name(widget: Widget) -> &'static str {
    match widget {
        Widget::Number { .. } => "number",
        Widget::Range => "range",
        Widget::Vector => "vector",
        Widget::Color => "color",
        Widget::Toggle => "toggle",
        Widget::Choice(_) => "choice",
        Widget::Asset(_) => "asset",
    }
}

/// A kind of module and its parameters (`effect.modules`).
fn kind_json(info: &ModuleInfo) -> Value {
    let params: Vec<Value> = info
        .params
        .iter()
        .map(|param| {
            let mut entry = json!({
                "name": param.name,
                "label": param.label,
                "unit": param.unit,
                "widget": widget_name(param.widget),
                "min": param.min,
                "max": param.max,
                "tip": param.tip,
            });
            if let Widget::Choice(choices) = param.widget {
                entry["choices"] = choices.iter().map(|(value, _)| json!(value)).collect();
            }
            entry
        })
        .collect();
    json!({ "kind": info.key, "title": info.title, "stage": info.stage.key(), "description": info.description, "params": params })
}

/// The stack as the panel shows it: ids, kinds, on or off, values.
fn modules_json(editor: &EffectEditor) -> Vec<Value> {
    let def = editor.doc.model();
    def.module_ids()
        .into_iter()
        .zip(&def.modules)
        .enumerate()
        .map(|(index, (id, module))| {
            let info = module.info();
            let values: serde_json::Map<String, Value> = info
                .params
                .iter()
                .filter_map(|param| Some((param.name.to_owned(), value_to_json(&def.get(&format!("{id}.{}", param.name))?))))
                .collect();
            json!({
                "index": index,
                "id": id,
                "kind": info.key,
                "title": info.title,
                "stage": info.stage.key(),
                "enabled": module.enabled(),
                "selected": editor.selected() == Some(index),
                "collapsed": editor.is_collapsed(&id),
                "params": values,
            })
        })
        .collect()
}

fn state(editor: &EffectEditor) -> Value {
    let (doc, preview) = (&editor.doc, &editor.preview);
    json!({
        "path": doc.path,
        "dirty": doc.is_dirty(),
        "can_undo": doc.can_undo(),
        "can_redo": doc.can_redo(),
        "as_text": editor.as_text(),
        "error": doc.error,
        "capacity": doc.model().capacity,
        "needed": doc.model().steady_count().ceil(),
        "modules": modules_json(editor),
        "preview": {
            "connected": preview.connected,
            "has_image": preview.image.is_some(),
            "images": preview.images,
            "alive": preview.alive,
            "time": preview.time,
            "paused": preview.paused,
            "speed": preview.speed,
            "looping": preview.looping,
            "floor": preview.floor,
            "yaw": preview.yaw,
            "pitch": preview.pitch,
            "distance": preview.distance,
            "error": preview.error,
        },
    })
}

/// A module named by id (`gravity_2`) or by index.
fn module_index(def: &EffectDef, params: &Value) -> Result<usize> {
    let module = params.get("module").context("module required: its id (gravity, attractor_2) or its index")?;
    let index = match module {
        Value::Number(n) => n.as_u64().map(|n| n as usize),
        Value::String(id) => def.find(id).or_else(|| id.parse().ok()),
        _ => None,
    };
    index.filter(|i| *i < def.modules.len()).with_context(|| format!("no module {module} in the effect: {}", def.module_ids().join(", ")))
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    match method {
        methods::EFFECT_LIST => {
            return Ok(effect::open_editors().into_iter().map(|(path, editor)| json!({ "path": path, "dirty": editor.read(cx).doc.is_dirty() })).collect());
        }
        methods::EFFECT_MODULES => return Ok(MODULE_KINDS.iter().map(kind_json).collect()),
        _ => {}
    }
    let editor = editor(params, cx)?;
    editor.update(cx, |this, cx| {
        let flag = |key: &str| params.get(key).and_then(Value::as_bool);
        let valid = |this: &EffectEditor| match &this.doc.error {
            Some(error) => bail!("the text of the effect is not valid, fix it first (effect.text): {error}"),
            None => Ok(()),
        };
        let mut reply = None;
        match method {
            methods::EFFECT_STATE => {}
            methods::EFFECT_SET => {
                valid(this)?;
                let name = params.get("field").and_then(Value::as_str).context("field required")?;
                let like = this.doc.model().get(name).with_context(|| {
                    let ids = this.doc.model().module_ids();
                    format!("unknown parameter '{name}': write <module>.<parameter>, with the modules {}, or capacity", ids.join(", "))
                })?;
                let value = value_from_json(params.get("value").context("value required")?, Some(&like))?;
                ensure!(this.doc.set(name, &value), "wrong value for {name}: now it is {}", value_to_json(&like));
            }
            methods::EFFECT_MODULE_ADD => {
                valid(this)?;
                let kind = params.get("kind").and_then(Value::as_str).context("kind required (see effect.modules)")?;
                ensure!(ModuleInfo::find(kind).is_some(), "unknown kind '{kind}': {}", MODULE_KINDS.iter().map(|k| k.key).collect::<Vec<_>>().join(", "));
                let at = params.get("index").and_then(Value::as_u64).map(|i| i as usize);
                let index = this.add_module(kind, at, cx).context("cannot add the module")?;
                reply = Some(json!({ "index": index, "id": this.doc.model().module_ids()[index] }));
            }
            methods::EFFECT_MODULE_REMOVE => {
                valid(this)?;
                let index = module_index(this.doc.model(), params)?;
                ensure!(this.remove_module(index, cx), "cannot remove the module");
            }
            methods::EFFECT_MODULE_MOVE => {
                valid(this)?;
                let index = module_index(this.doc.model(), params)?;
                let to = params.get("to").and_then(Value::as_u64).context("to required: the new index")? as usize;
                ensure!(to < this.doc.model().modules.len(), "to must be below {}", this.doc.model().modules.len());
                ensure!(this.move_module_to(index, to, cx), "cannot move the module");
            }
            methods::EFFECT_MODULE_ENABLE => {
                valid(this)?;
                let index = module_index(this.doc.model(), params)?;
                let on = flag("enabled").context("enabled required")?;
                ensure!(this.enable_module(index, on), "cannot switch the module");
            }
            methods::EFFECT_MODULE_SELECT => {
                let index = match params.get("module") {
                    None | Some(Value::Null) => None,
                    Some(_) => Some(module_index(this.doc.model(), params)?),
                };
                this.select_module(index, flag("collapsed"), cx);
            }
            methods::EFFECT_SHADER => {
                let def = this.doc.model();
                return Ok(json!({
                    "path": this.doc.path,
                    "stack": codegen::StackKey::of(def).0,
                    "slots": codegen::slot_count(def),
                    "wesl": codegen::wesl(def),
                }));
            }
            methods::EFFECT_PREVIEW => {
                let number = |key: &str| params.get(key).and_then(Value::as_f64).map(|x| x as f32);
                if flag("reset") == Some(true) {
                    this.preview.reset_view(this.doc.model());
                }
                if flag("restart") == Some(true) {
                    this.preview.restart();
                }
                let preview = &mut this.preview;
                preview.paused = flag("paused").unwrap_or(preview.paused);
                preview.looping = flag("looping").unwrap_or(preview.looping);
                preview.floor = flag("floor").unwrap_or(preview.floor);
                preview.speed = number("speed").unwrap_or(preview.speed).clamp(0.01, 10.);
                preview.yaw = number("yaw").unwrap_or(preview.yaw).rem_euclid(360.);
                preview.pitch = number("pitch").unwrap_or(preview.pitch).clamp(-85., 85.);
                preview.distance = number("distance").unwrap_or(preview.distance).clamp(0.1, 300.);
            }
            methods::EFFECT_TEXT => {
                if let Some(text) = params.get("text").and_then(Value::as_str) {
                    this.replace_text(text.to_owned(), cx);
                }
                if let Some(edit) = flag("edit") {
                    ensure!(this.set_as_text(edit, cx), "the text is not valid: {}", this.doc.error.clone().unwrap_or_default());
                }
                this.sync_draft(cx);
                return Ok(json!({ "path": this.doc.path, "text": this.doc.text(), "error": this.doc.error, "dirty": this.doc.is_dirty() }));
            }
            methods::EFFECT_UNDO => ensure!(this.undo(cx), "nothing to undo"),
            methods::EFFECT_REDO => ensure!(this.redo(cx), "nothing to redo"),
            methods::EFFECT_SAVE => ensure!(this.save(cx), "cannot save {}", this.doc.path),
            methods::EFFECT_REVERT => this.revert(cx),
            _ => bail!("unknown method '{method}'"),
        }
        this.sync_draft(cx);
        cx.notify();
        let mut state = state(this);
        if let Some(reply) = reply {
            state["added"] = reply;
        }
        Ok(state)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modules_are_found_by_id_or_index() {
        let mut def = EffectDef::default();
        def.add_module("gravity", None);
        def.add_module("gravity", None);
        let gravity_2 = def.find("gravity_2").unwrap();
        assert_eq!(module_index(&def, &json!({ "module": "gravity_2" })).unwrap(), gravity_2);
        assert_eq!(module_index(&def, &json!({ "module": 0 })).unwrap(), 0);
        assert_eq!(module_index(&def, &json!({ "module": "1" })).unwrap(), 1);
        assert!(module_index(&def, &json!({ "module": "vortex" })).unwrap_err().to_string().contains("gravity_2"));
        assert!(module_index(&def, &json!({})).is_err());
    }

    #[test]
    fn the_catalog_lists_every_kind() {
        let catalog: Vec<Value> = MODULE_KINDS.iter().map(kind_json).collect();
        assert_eq!(catalog.len(), MODULE_KINDS.len());
        let shape = catalog.iter().find(|k| k["kind"] == "shape").unwrap();
        assert_eq!(shape["stage"], "spawn");
        assert!(shape["params"][0]["choices"].as_array().is_some_and(|c| c.contains(&json!("Disc"))));
    }
}
