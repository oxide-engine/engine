//! La control API del UI Editor (`ui.*`): gli stessi comandi dei pannelli,
//! per la CLI e gli agenti.

use anyhow::{Context as _, Result, anyhow, bail};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use oxide_protocol::ui::{Widget, WidgetKind, parse_widget_path};
use serde_json::{Value, json};

use crate::control::Step;
use crate::project::ProjectState;
use crate::ui_editor::UiEditorState;
use crate::workspace::Workspace;

/// `Some` se il metodo è di questo modulo.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::UI_OPEN => open(params, cx),
        methods::UI_NEW => new(params, cx),
        methods::UI_TREE => state(params, cx).map(|state| tree(&state, cx)),
        methods::UI_SELECT => (|| {
            let state = state(params, cx)?;
            let path = widget(params, &state, cx)?;
            state.update(cx, |state, cx| state.select(path, cx));
            Ok(tree(&state, cx))
        })(),
        methods::UI_ADD => (|| {
            let state = state(params, cx)?;
            let kind_name = params.get("kind").and_then(Value::as_str).context("`kind` (button, text, panel...)")?;
            let kind = WidgetKind::from_class(kind_name).ok_or_else(|| anyhow!("unknown widget type {kind_name:?}"))?;
            let id = params.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            match params.get("parent").and_then(Value::as_str) {
                Some(parent) => {
                    let parent = parse_widget_path(parent).context("`parent`: a widget path like \"0/1\"")?;
                    let index = params.get("index").and_then(Value::as_u64).map(|i| i as usize);
                    let widget = Widget::new(kind).with_id(id);
                    edit(&state, cx, move |doc| doc.insert(&parent, index, widget).map(Some))?;
                }
                None => {
                    state.update(cx, |state, cx| state.add_widget(kind, cx)).map_err(|err| anyhow!(err))?;
                    // Il widget nuovo è quello selezionato.
                    if !id.is_empty() {
                        let selected = state.read(cx).selected.clone();
                        edit(&state, cx, move |doc| doc.set_field(&selected, "id", json!(id)).map(|_| None))?;
                    }
                }
            }
            Ok(tree(&state, cx))
        })(),
        methods::UI_REMOVE => (|| {
            let state = state(params, cx)?;
            let path = widget(params, &state, cx)?;
            edit(&state, cx, move |doc| {
                doc.remove(&path)?;
                Ok(Some(path[..path.len().saturating_sub(1)].to_vec()))
            })?;
            Ok(tree(&state, cx))
        })(),
        methods::UI_MOVE => (|| {
            let state = state(params, cx)?;
            let path = widget(params, &state, cx)?;
            if let Some(delta) = params.get("delta").and_then(Value::as_i64) {
                edit(&state, cx, move |doc| doc.move_by(&path, delta as isize).map(Some))?;
            } else {
                let parent = params.get("parent").and_then(Value::as_str).and_then(parse_widget_path).context("`delta` or `parent`")?;
                let index = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                edit(&state, cx, move |doc| doc.move_to(&path, &parent, index).map(Some))?;
            }
            Ok(tree(&state, cx))
        })(),
        methods::UI_SET => (|| {
            let state = state(params, cx)?;
            let field = params.get("field").and_then(Value::as_str).context("`field`")?.to_owned();
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            if params.get("widget").is_none() && params.get("id").is_none() {
                edit(&state, cx, move |doc| set_document_field(doc, &field, value).map(|_| None))?;
            } else {
                let path = widget(params, &state, cx)?;
                edit(&state, cx, move |doc| doc.set_field(&path, &field, value).map(|_| None))?;
            }
            Ok(tree(&state, cx))
        })(),
        methods::UI_GET => (|| {
            let state = state(params, cx)?;
            let field = params.get("field").and_then(Value::as_str).context("`field`")?;
            let doc = &state.read(cx).document;
            if params.get("widget").is_none() && params.get("id").is_none() {
                return Ok(serde_json::to_value(doc)?.get(field).cloned().unwrap_or(Value::Null));
            }
            let path = widget(params, &state, cx)?;
            state.read(cx).document.get_field(&path, field).map_err(|err| anyhow!(err))
        })(),
        methods::UI_UNDO => (|| {
            let state = state(params, cx)?;
            state.update(cx, |state, cx| state.undo(cx)).map_err(|err| anyhow!(err))?;
            Ok(tree(&state, cx))
        })(),
        methods::UI_REDO => (|| {
            let state = state(params, cx)?;
            state.update(cx, |state, cx| state.redo(cx)).map_err(|err| anyhow!(err))?;
            Ok(tree(&state, cx))
        })(),
        methods::UI_SAVE => (|| {
            let state = state(params, cx)?;
            state.update(cx, |state, cx| state.save(cx)).map_err(|err| anyhow!(err))?;
            Ok(tree(&state, cx))
        })(),
        methods::UI_REVERT => (|| {
            let state = state(params, cx)?;
            state.update(cx, |state, cx| state.revert(cx)).map_err(|err| anyhow!(err))?;
            Ok(tree(&state, cx))
        })(),
        methods::UI_PREVIEW => (|| {
            let state = state(params, cx)?;
            if let Some(language) = params.get("language") {
                let language = language.as_str().map(str::to_owned);
                state.update(cx, |state, cx| state.set_language(language, cx));
            }
            if let Some(resolution) = params.get("resolution") {
                let resolution = serde_json::from_value::<Option<[u32; 2]>>(resolution.clone()).context("`resolution`: [w, h] or null")?;
                state.update(cx, |state, cx| state.set_resolution(resolution, cx));
            }
            if let Some(on) = params.get("select_mode").and_then(Value::as_bool) {
                state.update(cx, |state, cx| state.set_select_mode(on, cx));
            }
            Ok(tree(&state, cx))
        })(),
        _ => return None,
    };
    Some(result.map(Step::Done))
}

fn path_param(params: &Value) -> Result<String> {
    let path = params.get("path").and_then(Value::as_str).context("`path`: the .oxui in the Content")?;
    if !path.ends_with(".oxui") {
        bail!("{path} is not a UI document (.oxui)");
    }
    Ok(path.replace('\\', "/"))
}

fn open(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path_param(params)?;
    let workspace = Workspace::try_global(cx).context("no project is open")?;
    workspace
        .update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx))
        .with_context(|| format!("{path} is not in the Content (if it is new, wait for the import)"))?;
    let state = UiEditorState::open(&path, cx);
    Ok(tree(&state, cx))
}

fn new(params: &Value, cx: &mut App) -> Result<Value> {
    let path = path_param(params)?;
    let file = ProjectState::global(cx)
        .read(cx)
        .current
        .as_ref()
        .map(|open| open.content_dir().join(&path))
        .context("no project is open")?;
    if file.exists() {
        bail!("{} already exists", file.display());
    }
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = crate::ui_editor::new_document().to_ron();
    text.push('\n');
    std::fs::write(&file, text)?;
    Ok(json!({ "created": file, "path": path, "next": "ui.open once the import has seen it (about a second)" }))
}

/// Lo stato del documento: aperto se serve (deve essere nel Content).
fn state(params: &Value, cx: &mut App) -> Result<Entity<UiEditorState>> {
    let path = path_param(params)?;
    if let Some(state) = UiEditorState::get(&path, cx) {
        return Ok(state);
    }
    open(params, cx)?;
    UiEditorState::get(&path, cx).context("the UI Editor did not open")
}

/// Il widget indicato da `widget` (indirizzo) o `id`.
fn widget(params: &Value, state: &Entity<UiEditorState>, cx: &App) -> Result<Vec<usize>> {
    let doc = &state.read(cx).document;
    if let Some(id) = params.get("id").and_then(Value::as_str) {
        return doc.find(id).with_context(|| format!("no widget with id {id:?}"));
    }
    let path = params.get("widget").and_then(Value::as_str).context("`widget` (\"0/1\") or `id`")?;
    let path = parse_widget_path(path).context("`widget`: a path like \"0/1\" (\"\" is the root)")?;
    doc.widget(&path).context("no widget at that path")?;
    Ok(path)
}

fn edit(
    state: &Entity<UiEditorState>,
    cx: &mut App,
    change: impl FnOnce(&mut oxide_protocol::ui::UiDocument) -> Result<Option<Vec<usize>>, String>,
) -> Result<()> {
    state.update(cx, |state, cx| state.edit(change, cx)).map_err(|err| anyhow!(err))
}

fn set_document_field(doc: &mut oxide_protocol::ui::UiDocument, field: &str, value: Value) -> Result<(), String> {
    let mut json = serde_json::to_value(&*doc).map_err(|err| err.to_string())?;
    let object = json.as_object_mut().ok_or("document")?;
    if !["theme", "styles", "on_open", "on_back"].contains(&field) {
        return Err(format!("document field {field:?}: theme, styles, on_open or on_back"));
    }
    if value.is_null() {
        object.remove(field);
    } else {
        object.insert(field.to_owned(), value);
    }
    *doc = serde_json::from_value(json).map_err(|err| format!("{field}: {err}"))?;
    Ok(())
}

fn tree(state: &Entity<UiEditorState>, cx: &App) -> Value {
    state.read(cx).tree_json()
}
