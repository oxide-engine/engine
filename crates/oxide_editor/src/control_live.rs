//! The control API of the Live module (`live.*`, `music.*`, `level.current`):
//! everything goes to the game (`oxide_protocol::live`, `oxide_protocol::stage`). `level.open` is in
//! `control.rs`, because outside Play it opens the level in the editor.
//!
//! `live.graph.*` edits the patch graph of a `.ox` file: the edits go
//! through [`crate::patch_doc`] like those made with the mouse (the text of
//! the file changes only in the spans they touch, the open editor follows,
//! one undo history per file). `live.level_patches` changes the open level
//! with undo, like the Live panel.

use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::live::methods as game;
use oxide_protocol::outputs::methods as outputs;
use oxide_protocol::stage::methods as stage;
use serde_json::{Value, json};

use crate::control::{Step, client};
use crate::session::Session;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let params = params.clone();
    let result = match method {
        methods::LIVE_STATE => forward(game::STATE, None, cx),
        methods::LIVE_ANALYSIS => forward(game::ANALYSIS, None, cx),
        methods::LIVE_CLOCK => forward(game::CLOCK, Some(params), cx),
        methods::LIVE_CLOCK_TAP => forward(game::CLOCK_TAP, None, cx),
        methods::LIVE_LINE_IN => forward(game::LINE_IN, Some(params), cx),
        methods::LIVE_LINE_IN_SET => line_in_set(&params, cx),
        methods::LIVE_CONTROLLERS => forward(game::CONTROLLERS, None, cx),
        methods::LIVE_MIDI_CONNECT => forward(game::MIDI_CONNECT, Some(params), cx),
        methods::LIVE_OSC_LISTEN => (|| {
            params.get("port").and_then(Value::as_u64).filter(|port| *port <= 65535).context("`port`: a UDP port (0 closes it)")?;
            forward(game::OSC_LISTEN, Some(params), cx)
        })(),
        methods::LIVE_LEARN => forward(game::LEARN, Some(params), cx),
        methods::LIVE_MAPPING => (|| {
            params.get("name").and_then(Value::as_str).context("`name`: the control")?;
            forward(game::MAPPING, Some(params), cx)
        })(),
        methods::LIVE_PATCHES => forward(game::PATCHES, None, cx),
        methods::LIVE_PATCH_SET => (|| {
            params.get("patch").and_then(Value::as_str).context("`patch`: the name of the patch")?;
            params.get("enabled").and_then(Value::as_bool).context("`enabled`: true or false")?;
            forward(game::PATCH_SET, Some(params), cx)
        })(),
        methods::LIVE_ENTITY => (|| {
            let entity = match params.get("entity").and_then(Value::as_u64) {
                Some(entity) => entity,
                None => Session::global(cx).read(cx).selected.context("no `entity` given and nothing selected")?,
            };
            forward(game::ENTITY, Some(json!({ "entity": entity })), cx)
        })(),
        methods::LIVE_PATCH_VALUES => (|| {
            params.get("patch").and_then(Value::as_str).context("`patch`: the name of the patch")?;
            forward(game::PATCH_VALUES, Some(params), cx)
        })(),
        methods::LIVE_LEVEL_PATCHES => level_patches(&params, cx),
        methods::LIVE_GRAPH
        | methods::LIVE_GRAPH_ADD
        | methods::LIVE_GRAPH_CONNECT
        | methods::LIVE_GRAPH_DISCONNECT
        | methods::LIVE_GRAPH_SET_VALUE
        | methods::LIVE_GRAPH_MOVE
        | methods::LIVE_GRAPH_REMOVE
        | methods::LIVE_GRAPH_RENAME
        | methods::LIVE_GRAPH_UNDO
        | methods::LIVE_GRAPH_REDO
        | methods::LIVE_GRAPH_VIEW => graph(method, &params, cx).map(Step::Done),
        methods::MUSIC_STATE => forward(game::MUSIC, None, cx),
        methods::MUSIC_PLAY => (|| {
            params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            forward(game::MUSIC_PLAY, Some(params), cx)
        })(),
        methods::MUSIC_CROSSFADE => (|| {
            let path = params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            let seconds = params.get("seconds").and_then(Value::as_f64).unwrap_or(2.0);
            let mut request = json!({ "path": path, "fade": seconds, "looping": true });
            if let Some(bpm) = params.get("bpm") {
                request["bpm"] = bpm.clone();
            }
            forward(game::MUSIC_PLAY, Some(request), cx)
        })(),
        methods::MUSIC_QUEUE => (|| {
            let path = params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            let at = params.get("at").and_then(Value::as_str).unwrap_or("next_bar");
            let mut request = json!({ "path": path, "at": at, "looping": true });
            if let Some(bpm) = params.get("bpm") {
                request["bpm"] = bpm.clone();
            }
            forward(game::MUSIC_PLAY, Some(request), cx)
        })(),
        methods::MUSIC_STOP => forward(game::MUSIC_STOP, Some(params), cx),
        methods::LEVEL_CURRENT => forward(game::LEVEL, None, cx),
        methods::LIVE_STAGE => forward(stage::STATE, None, cx),
        methods::LIVE_DMX => forward(stage::DMX, Some(params), cx),
        methods::LIVE_DMX_CONFIG => (|| {
            if let Some(output) = params.get("output") {
                output.as_str().filter(|o| matches!(*o, "off" | "art_net" | "sacn")).context("`output`: off, art_net or sacn")?;
            }
            forward(stage::DMX_CONFIG, Some(params), cx)
        })(),
        methods::LIVE_DMX_INJECT => (|| {
            params.get("universe").and_then(Value::as_u64).filter(|u| *u >= 1).context("`universe`: from 1")?;
            params.get("values").and_then(Value::as_array).context("`values`: channel values 0..255")?;
            forward(stage::DMX_INJECT, Some(params), cx)
        })(),
        methods::LIVE_PROFILES => forward(stage::PROFILES, None, cx),
        methods::LIVE_LASER_ARM => (|| {
            params.get("armed").and_then(Value::as_bool).context("`armed`: true or false")?;
            forward(stage::LASER_ARM, Some(params), cx)
        })(),
        methods::LIVE_LASER_STOP => forward(stage::LASER_STOP, None, cx),
        methods::LIVE_LASER_FRAME => (|| {
            params.get("laser").and_then(Value::as_str).context("`laser`: the name of the laser")?;
            params.get("points").and_then(Value::as_array).context("`points`: [{x, y, r, g, b}, …]")?;
            forward(stage::LASER_FRAME, Some(params), cx)
        })(),
        methods::LIVE_OUTPUTS => forward(outputs::STATE, None, cx),
        methods::LIVE_OUTPUTS_ADD => forward(outputs::ADD, Some(params), cx),
        methods::LIVE_OUTPUTS_REMOVE => (|| {
            output_param(&params)?;
            forward(outputs::REMOVE, Some(params), cx)
        })(),
        methods::LIVE_OUTPUTS_SET => (|| {
            let output = output_param(&params)?;
            // `changes`, or every other field of the call.
            let changes = match params.get("changes") {
                Some(changes) => changes.clone(),
                None => {
                    let mut fields = params.as_object().cloned().unwrap_or_default();
                    fields.remove("output");
                    Value::Object(fields)
                }
            };
            if !changes.is_object() || changes.as_object().is_some_and(|c| c.is_empty()) {
                bail!("`changes`: the fields to change, e.g. {{\"brightness\": 0.8}}");
            }
            forward(outputs::SET, Some(json!({ "output": output, "changes": changes })), cx)
        })(),
        methods::LIVE_OUTPUTS_OPEN => (|| {
            params.get("open").and_then(Value::as_bool).context("`open`: true or false")?;
            forward(outputs::OPEN, Some(params), cx)
        })(),
        methods::LIVE_OUTPUTS_CALIBRATE => forward(outputs::CALIBRATE, Some(params), cx),
        methods::LIVE_OUTPUTS_WARP => (|| {
            output_param(&params)?;
            forward(outputs::WARP, Some(params), cx)
        })(),
        methods::LIVE_OUTPUTS_UNDO => forward(outputs::UNDO, Some(params), cx),
        methods::LIVE_OUTPUTS_SCREENSHOT => (|| {
            output_param(&params)?;
            params.get("path").and_then(Value::as_str).context("`path`: the PNG to write")?;
            forward(outputs::SCREENSHOT, Some(params), cx)
        })(),
        methods::LIVE_OUTPUTS_RECORD => (|| {
            output_param(&params)?;
            params.get("record").and_then(Value::as_bool).context("`record`: true to start, false to stop")?;
            forward(outputs::RECORD, Some(params), cx)
        })(),
        methods::LIVE_SPOUT_SENDERS => forward(outputs::SPOUT_SENDERS, None, cx),
        methods::SHOW_START => Session::global(cx).update(cx, |session, cx| session.start_show(cx)).map(|()| Step::Done(json!({ "show": true }))),
        methods::SHOW_STOP => {
            Session::global(cx).update(cx, |session, cx| session.stop_show(cx));
            Ok(Step::Done(json!({ "show": false })))
        }
        methods::SHOW_LAUNCH => Session::global(cx).update(cx, |session, cx| session.launch_show(cx)).map(Step::Done),
        methods::SHOW_STATUS => Ok(Step::Done(Session::global(cx).update(cx, |session, _| session.launched_show_status()))),
        methods::SHOW_CLOSE => Session::global(cx).update(cx, |session, _| session.close_launched_show()).map(Step::Done),
        methods::SHOW_BRP => (|| {
            let method = params.get("method").and_then(Value::as_str).context("`method`: a game method, e.g. oxide.live.clock.tap")?.to_owned();
            let call_params = params.get("params").cloned().filter(|p| !p.is_null());
            let client = Session::global(cx).read(cx).launched_show_client().context("no show is running: start one with show.launch")?;
            Ok(Step::Offload { work: Box::new(move || client.call(&method, call_params)), after: None })
        })(),
        _ => return None,
    };
    Some(result)
}

fn forward(method: &'static str, params: Option<Value>, cx: &App) -> Result<Step> {
    let client = client(cx)?;
    let params = params.filter(|p| !p.is_null());
    Ok(Step::Offload { work: Box::new(move || client.call(method, params)), after: None })
}

/// The console variables of the line-in that `live.line_in.set` changes,
/// from its parameters: `(name, value)`.
pub fn line_in_changes(params: &Value) -> Result<Vec<(&'static str, String)>> {
    let mut changes = Vec::new();
    if let Some(enabled) = params.get("enabled") {
        changes.push(("a.line_in.enabled", enabled.as_bool().context("`enabled`: true or false")?.to_string()));
    }
    if let Some(device) = params.get("device") {
        changes.push(("a.line_in.device", device.as_str().context("`device`: a device name, or \"\" for the system default")?.trim().to_owned()));
    }
    if let Some(gain) = params.get("gain_db") {
        let gain = gain.as_f64().filter(|g| (-20.0..=40.0).contains(g)).context("`gain_db`: -20..40")?;
        changes.push(("a.line_in.gain_db", format!("{gain}")));
    }
    if let Some(monitor) = params.get("monitor") {
        changes.push(("a.line_in.monitor", monitor.as_bool().context("`monitor`: true or false")?.to_string()));
    }
    Ok(changes)
}

/// Sets the line-in console variables in the game (saved in the project's
/// `Saved/cvars.toml` with `save`) and answers with the new line-in state.
/// Runs off the UI thread.
pub fn line_in_apply(client: &crate::brp::BrpClient, changes: &[(&'static str, String)], save: bool) -> Result<Value> {
    for (name, value) in changes {
        client
            .call(oxide_protocol::cvar::methods::SET, Some(json!({ "name": name, "value": value, "save": save })))
            .with_context(|| format!("{name} = {value}"))?;
    }
    // The game opens the device on its own thread: wait for it to settle
    // (a second and a half at most) so the answer shows the outcome.
    // A new device or on/off: the old state is still there for a frame and a turn of the thread.
    if changes.iter().any(|(name, _)| matches!(*name, "a.line_in.device" | "a.line_in.enabled")) {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let mut state = client.call(game::LINE_IN, Some(json!({ "refresh": true })))?;
    for _ in 0..10 {
        if line_in_settled(&state, changes) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        state = client.call(game::LINE_IN, None)?;
    }
    Ok(state)
}

/// The answer of `live.line_in` reflects the changes and the device is open, or failed.
fn line_in_settled(state: &Value, changes: &[(&'static str, String)]) -> bool {
    let applied = changes.iter().all(|(name, value)| match *name {
        "a.line_in.enabled" => state["enabled"].as_bool().map(|b| b.to_string()).as_deref() == Some(value.as_str()),
        "a.line_in.device" => state["device"].as_str() == Some(value.as_str()),
        _ => true,
    });
    let status = state["status"].as_str().unwrap_or_default();
    let device = state["device"].as_str().unwrap_or_default().to_lowercase();
    let active = state["active_device"].as_str().unwrap_or_default().to_lowercase();
    let open = match status {
        "opening" => false,
        "running" => device.is_empty() || active.contains(&device),
        _ => true,
    };
    applied && open
}

/// The editor passes session values back to the game at every start: a
/// saved value must not be covered by an older session value.
pub fn line_in_remember(changes: &[(&'static str, String)], save: bool, cx: &mut App) {
    for (name, value) in changes {
        crate::cvars::remember(name, (!save).then(|| value.clone()), cx);
    }
}

fn line_in_set(params: &Value, cx: &App) -> Result<Step> {
    let changes = line_in_changes(params)?;
    let save = params.get("save").and_then(Value::as_bool).unwrap_or(true);
    let client = client(cx)?;
    let remembered = changes.clone();
    Ok(Step::Offload {
        work: Box::new(move || line_in_apply(&client, &changes, save)),
        after: Some(Box::new(move |_: &Value, cx: &mut App| line_in_remember(&remembered, save, cx))),
    })
}

/// Reads (no `patches`) or sets the level's choice of patches.
fn level_patches(params: &Value, cx: &App) -> Result<Step> {
    let client = client(cx)?;
    let Some(list) = params.get("patches") else {
        return Ok(Step::Offload {
            work: Box::new(move || {
                let state: oxide_protocol::live::LiveState = serde_json::from_value(client.call(game::STATE, None)?)?;
                let names: Vec<Value> = state.patches.iter().map(|p| json!({ "patch": p.name, "persistent": p.persistent, "in_level": p.in_level })).collect();
                Ok(json!({ "level_patches": state.level_patches, "patches": names }))
            }),
            after: None,
        });
    };
    let patches: Vec<String> = serde_json::from_value(list.clone()).context("`patches`: a list of patch names (empty: all of them)")?;
    Ok(Step::Offload {
        work: Box::new(move || {
            let (result, group) = crate::session::level_patches_call(&client, patches)?;
            Ok(json!({ "result": result, "group": group }))
        }),
        after: Some(Box::new(|value: &Value, cx: &mut App| {
            let result = serde_json::from_value(value["result"].clone());
            let group = serde_json::from_value(value["group"].clone()).ok().flatten();
            if let Ok(result) = result {
                Session::global(cx).update(cx, |session, cx| session.record_level_patches(result, group, cx));
            }
        })),
    })
}

fn output_param(params: &Value) -> Result<String> {
    params.get("output").and_then(Value::as_str).map(str::to_owned).context("`output`: the name of the output")
}

fn path_param(params: &Value) -> Result<String> {
    let path = params.get("path").and_then(Value::as_str).context("`path`: the Content path of a .ox file")?;
    Ok(path.replace('\\', "/"))
}

fn text_param(params: &Value, key: &str) -> Result<String> {
    match params.get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        Some(Value::Bool(b)) => Ok(b.to_string()),
        _ => bail!("`{key}` required"),
    }
}

fn number_param(params: &Value, key: &str) -> Result<f32> {
    params.get(key).and_then(Value::as_f64).map(|v| v as f32).with_context(|| format!("`{key}`: a number"))
}

/// The graph of the file as JSON, with the live values the editor shows.
fn graph_json(path: &str, patch: Option<&str>, cx: &mut App) -> Result<Value> {
    let text = crate::patch_doc::text(path, cx).with_context(|| format!("cannot read {path}"))?;
    let graphs: Vec<oxide_tarsia::patch_graph::PatchGraph> = oxide_tarsia::patch_graph::PatchGraph::build_all(&text)
        .into_iter()
        .filter(|g| patch.is_none_or(|name| g.patch == name))
        .collect();
    if graphs.is_empty() {
        match patch {
            Some(name) => bail!("{path} has no patch `{name}`"),
            None => bail!("{path} has no patch"),
        }
    }
    let panel = crate::patch_doc::panel_for(path, cx);
    let view = panel.as_ref().map(|panel| panel.read(cx).shows_graph());
    Ok(json!({
        "path": path,
        "dirty": crate::panels::asset_document::is_dirty(path),
        "open": panel.is_some(),
        "view": view.map(|graph| if graph { "graph" } else { "text" }),
        "can_undo": crate::patch_doc::can_undo(path, false),
        "can_redo": crate::patch_doc::can_undo(path, true),
        "patches": graphs,
    }))
}

fn graph(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    use oxide_tarsia::patch_graph::GraphEdit;
    let path = path_param(params)?;
    let patch = params.get("patch").and_then(Value::as_str).map(str::to_owned);
    let node = || text_param(params, "node");
    let edit = match method {
        methods::LIVE_GRAPH => return graph_json(&path, patch.as_deref(), cx),
        methods::LIVE_GRAPH_UNDO | methods::LIVE_GRAPH_REDO => {
            let redo = method == methods::LIVE_GRAPH_REDO;
            let label = crate::patch_doc::undo(&path, redo, cx).map_err(anyhow::Error::msg)?;
            return Ok(json!({ "undone": label, "redo": redo }));
        }
        methods::LIVE_GRAPH_VIEW => {
            let graph = match params.get("view").and_then(Value::as_str).unwrap_or("graph") {
                "graph" => true,
                "text" => false,
                other => bail!("`view`: graph or text, not {other:?}"),
            };
            let workspace = crate::workspace::Workspace::try_global(cx).context("no project is open")?;
            workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
            let panel = crate::patch_doc::panel_for(&path, cx).context("the Tarsia editor opens at the next draw: call again")?;
            panel.update(cx, |panel, cx| panel.set_show_graph(graph, cx));
            return Ok(json!({ "path": path, "view": if graph { "graph" } else { "text" } }));
        }
        methods::LIVE_GRAPH_ADD => {
            let into = match params.get("into") {
                Some(Value::Array(items)) if items.len() == 2 => Some((
                    items[0].as_str().context("`into`: [node, pin]")?.to_owned(),
                    items[1].as_str().context("`into`: [node, pin]")?.to_owned(),
                )),
                Some(Value::Null) | None => None,
                Some(_) => bail!("`into`: [node, pin]"),
            };
            GraphEdit::Add {
                op: text_param(params, "op")?,
                x: params.get("x").and_then(Value::as_f64).unwrap_or(0.) as f32,
                y: params.get("y").and_then(Value::as_f64).unwrap_or(0.) as f32,
                name: params.get("name").and_then(Value::as_str).map(str::to_owned),
                into,
                from: params.get("from").and_then(Value::as_str).map(str::to_owned),
            }
        }
        methods::LIVE_GRAPH_CONNECT => GraphEdit::Connect { from: text_param(params, "from")?, to: text_param(params, "to")?, pin: text_param(params, "pin")? },
        methods::LIVE_GRAPH_DISCONNECT => GraphEdit::Disconnect { node: node()?, pin: text_param(params, "pin")? },
        methods::LIVE_GRAPH_SET_VALUE => GraphEdit::SetValue { node: node()?, pin: text_param(params, "pin")?, value: text_param(params, "value")? },
        methods::LIVE_GRAPH_MOVE => GraphEdit::Move { node: node()?, x: number_param(params, "x")?, y: number_param(params, "y")? },
        methods::LIVE_GRAPH_REMOVE => GraphEdit::Remove { node: node()? },
        methods::LIVE_GRAPH_RENAME => GraphEdit::Rename { node: node()?, name: text_param(params, "name")? },
        other => bail!("unknown method {other}"),
    };
    let before = crate::patch_doc::text(&path, cx).with_context(|| format!("cannot read {path}"))?;
    let outcome = crate::patch_doc::edit(&path, patch.as_deref(), &[edit], cx).map_err(anyhow::Error::msg)?;
    Ok(json!({ "path": path, "changed": outcome.text != before, "node": outcome.node, "dirty": crate::panels::asset_document::is_dirty(&path) }))
}
