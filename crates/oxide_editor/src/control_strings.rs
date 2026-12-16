//! Control API of the string tables (`strings.*`): an agent reads and changes the
//! texts of a `.oxloc` folder as the user would in the table,
//! with undo, missing and unused keys, and the translators' sheet.

use crate::strings::editor::{Cell, Filter, StringsEditor};
use crate::strings::{self, references::Place};
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    method.starts_with("strings.").then(|| run(method, params, cx))
}

fn editor(params: &Value, cx: &mut App) -> Result<Entity<StringsEditor>> {
    let path = params.get("path").and_then(Value::as_str).context("path required")?.replace('\\', "/");
    if let Some(editor) = strings::editor_for(&path) {
        return Ok(editor);
    }
    ensure!(strings::is_table(&path), "{path} is not a string table (.oxloc)");
    let workspace = Workspace::try_global(cx).context("no project is open")?;
    workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
    // The panel creates the editor on the first draw: here it is needed right away.
    strings::ensure_editor(&path, cx).map_err(|error| anyhow::anyhow!(error))
}

fn text(params: &Value, key: &str) -> Result<String> {
    Ok(params.get(key).and_then(Value::as_str).with_context(|| format!("{key} required"))?.to_owned())
}

fn cell_json(cell: &Cell) -> Value {
    match cell {
        Cell::Own(text) => json!({ "text": text, "state": "own" }),
        Cell::Inherited(text) => json!({ "text": text, "state": "standard" }),
        Cell::Missing(shown) => json!({ "text": Value::Null, "state": "missing", "shown": shown }),
    }
}

fn state(editor: &StringsEditor) -> Value {
    let doc = &editor.doc;
    let languages = doc.languages();
    let rows = editor.rows();
    let missing = rows.iter().filter(|row| row.missing()).count();
    let unused = rows.iter().filter(|row| row.unused).count();
    let visible: Vec<Value> = editor
        .visible(rows.clone())
        .iter()
        .map(|row| {
            let cells: serde_json::Map<String, Value> = languages.iter().cloned().zip(row.cells.iter().map(cell_json)).collect();
            let used = editor.refs.as_ref().map(|refs| refs.of(&row.key).len());
            json!({ "key": row.key, "own": row.own, "unused": row.unused, "missing": row.missing(), "references": used, "texts": cells })
        })
        .collect();
    json!({
        "folder": doc.folder,
        "languages": languages.iter().map(|code| json!({ "code": code, "name": doc.table(code).map(|table| table.name.clone()), "file": doc.file_of(code) })).collect::<Vec<_>>(),
        "dirty": doc.is_dirty(),
        "can_undo": doc.can_undo(),
        "can_redo": doc.can_redo(),
        "renames": doc.renames().iter().map(|(old, new)| json!([old, new])).collect::<Vec<_>>(),
        "references_ready": editor.refs.is_some() && !editor.scanning,
        "filter": editor.filter.key(),
        "search": editor.search,
        "selected": editor.selected,
        "counts": { "keys": rows.len(), "missing": missing, "unused": unused, "shown": visible.len() },
        "rows": visible,
        "message": editor.message,
    })
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    if method == methods::STRINGS_LIST {
        return Ok(strings::open_editors()
            .into_iter()
            .map(|(folder, editor)| json!({ "folder": folder, "dirty": editor.read(cx).doc.is_dirty() }))
            .collect());
    }
    let editor = editor(params, cx)?;
    editor.update(cx, |this, cx| {
        match method {
            methods::STRINGS_STATE => {}
            methods::STRINGS_VIEW => {
                if let Some(filter) = params.get("filter").and_then(Value::as_str) {
                    this.filter = Filter::from_key(filter).with_context(|| format!("unknown filter '{filter}': all, missing or unused"))?;
                }
                if let Some(search) = params.get("search").and_then(Value::as_str) {
                    this.search = search.to_owned();
                }
                if let Some(select) = params.get("select") {
                    this.selected = select.as_str().map(str::to_owned);
                    if let Some(key) = this.selected.clone() {
                        this.reveal(&key);
                    }
                }
            }
            methods::STRINGS_SET => {
                let key = text(params, "key")?;
                let language = text(params, "language")?;
                let value = match params.get("text") {
                    Some(Value::String(text)) => Some(text.clone()),
                    Some(Value::Null) | None => None,
                    Some(other) => bail!("text must be a string or null, not {other}"),
                };
                ensure!(this.apply(|doc| doc.set(&key, &language, value), cx), "{}", this.message.clone().unwrap_or_default());
            }
            methods::STRINGS_ADD_KEY => {
                let key = text(params, "key")?;
                let first = params.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
                ensure!(this.apply(|doc| doc.add_key(&key, &first), cx), "{}", this.message.clone().unwrap_or_default());
                this.selected = Some(key);
            }
            methods::STRINGS_RENAME => {
                let key = text(params, "key")?;
                let to = text(params, "to")?;
                ensure!(this.apply(|doc| doc.rename(&key, &to), cx), "{}", this.message.clone().unwrap_or_default());
                this.selected = Some(to);
            }
            methods::STRINGS_REMOVE => {
                if params.get("unused").and_then(Value::as_bool) == Some(true) {
                    ensure!(this.remove_unused(cx) > 0, "there are no unused keys");
                } else {
                    let keys: Vec<String> = params
                        .get("keys")
                        .and_then(Value::as_array)
                        .context("keys required (or unused: true)")?
                        .iter()
                        .filter_map(|key| key.as_str().map(str::to_owned))
                        .collect();
                    ensure!(this.apply(|doc| doc.remove(&keys), cx), "{}", this.message.clone().unwrap_or_default());
                }
            }
            methods::STRINGS_ADD_LANGUAGE => {
                let code = text(params, "code")?;
                let name = params.get("name").and_then(Value::as_str).map_or_else(|| crate::strings::editor::language_name(&code), str::to_owned);
                ensure!(this.apply(|doc| doc.add_language(&code, &name), cx), "{}", this.message.clone().unwrap_or_default());
            }
            methods::STRINGS_REFERENCES => {
                let key = text(params, "key")?;
                let refs = this.refs.clone().context("the references are still being read, retry in a moment")?;
                let game = refs.game.clone();
                let list: Vec<Value> = refs
                    .of(&key)
                    .into_iter()
                    .map(|reference| {
                        let (kind, path) = match &reference.place {
                            Place::Content(path) => ("content", path.clone()),
                            Place::Code(path) => ("code", path.display().to_string()),
                        };
                        json!({ "kind": kind, "path": path, "line": reference.line, "label": reference.label(game.as_deref()) })
                    })
                    .collect();
                return Ok(json!({ "key": key, "used": refs.is_used(&key), "references": list }));
            }
            methods::STRINGS_EXPORT => {
                let file = text(params, "file")?;
                let count = this.export_to(std::path::Path::new(&file)).map_err(|error| anyhow::anyhow!(error))?;
                return Ok(json!({ "file": file, "keys": count }));
            }
            methods::STRINGS_IMPORT => {
                let file = text(params, "file")?;
                let count = this.import_from(std::path::Path::new(&file), cx).map_err(|error| anyhow::anyhow!(error))?;
                let mut state = state(this);
                state["imported"] = json!(count);
                return Ok(state);
            }
            methods::STRINGS_UNDO => ensure!(this.undo(cx), "nothing to undo"),
            methods::STRINGS_REDO => ensure!(this.redo(cx), "nothing to redo"),
            methods::STRINGS_SAVE => ensure!(this.save(cx), "{}", this.message.clone().unwrap_or_else(|| "cannot save".into())),
            methods::STRINGS_REVERT => this.revert(cx),
            _ => bail!("unknown method '{method}'"),
        }
        cx.notify();
        Ok(state(this))
    })
}
