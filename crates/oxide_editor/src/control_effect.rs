//! Control API degli effetti di particelle (`effect.*`): un agente modifica il
//! documento aperto come farebbe l'utente con i moduli, con annulla e
//! anteprima dal vivo.

use crate::control_material::{value_from_json, value_to_json};
use crate::effect::{self, EffectEditor};
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use oxide_render::effect_model::FIELDS;
use serde_json::{Value, json};

/// `Some` se il metodo è di questo modulo.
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
    // Il pannello crea l'editor al primo disegno: qui serve subito.
    effect::ensure_editor(&path, cx).map_err(|error| anyhow::anyhow!(error))
}

fn state(editor: &EffectEditor) -> Value {
    let (doc, preview) = (&editor.doc, &editor.preview);
    let fields: serde_json::Map<String, Value> =
        FIELDS.iter().filter_map(|name| Some(((*name).to_owned(), value_to_json(&doc.model().get(name)?)))).collect();
    json!({
        "path": doc.path,
        "dirty": doc.is_dirty(),
        "can_undo": doc.can_undo(),
        "can_redo": doc.can_redo(),
        "as_text": editor.as_text(),
        "error": doc.error,
        "fields": fields,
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

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    if method == methods::EFFECT_LIST {
        return Ok(effect::open_editors().into_iter().map(|(path, editor)| json!({ "path": path, "dirty": editor.read(cx).doc.is_dirty() })).collect());
    }
    let editor = editor(params, cx)?;
    editor.update(cx, |this, cx| {
        let flag = |key: &str| params.get(key).and_then(Value::as_bool);
        match method {
            methods::EFFECT_STATE => {}
            methods::EFFECT_SET => {
                let name = params.get("field").and_then(Value::as_str).context("field required")?;
                let like = this.doc.model().get(name).with_context(|| format!("unknown field '{name}': one of {}", FIELDS.join(", ")))?;
                let value = value_from_json(params.get("value").context("value required")?, Some(&like))?;
                if let Some(error) = &this.doc.error {
                    bail!("the text of the effect is not valid, fix it first (effect.text): {error}");
                }
                ensure!(this.doc.set(name, &value), "wrong value for {name}: now it is {}", value_to_json(&like));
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
        Ok(state(this))
    })
}
