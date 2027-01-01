//! External control server: the CLI (`oxide editor …`) and the AI agents
//! drive the editor from here. The contract is in
//! [`oxide_protocol::editor_control`].
//!
//! A thread accepts the HTTP requests. Every request passes to the UI thread as a
//! [`Job`]: there the state of the editor is read or changed. Slow work
//! (BRP calls to the game, captures) returns to the server thread as
//! [`Step::Offload`], so the interface never blocks; any
//! follow-up ([`After`]) then returns to the UI thread to update the state.

use crate::brp::BrpClient;
use crate::log::{Level, LogEntry, Source};
use crate::panels::{PanelBounds, PanelKind, Panels};
use crate::session::Session;
use crate::undo::Edit;
use crate::win32;
use crate::workspace::{self, OutputDrawer, Workspace};
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::{App, Bounds, Pixels, WindowId, point, px};
use oxide_protocol::editor_control::{CONTROL_VERSION, Discovery, ENV_CONTROL_PORT, discovery_path, methods};
use oxide_protocol::editing::{ChangeMesh, EntityKind, ViewMode};
use oxide_protocol::{GizmoMode, PROTOCOL_VERSION, animation, audio};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::time::Duration;

/// Follow-up on the UI thread after a successful background job.
pub(crate) type After = Box<dyn FnOnce(&Value, &mut App) + Send>;

/// The last part of [`Step::Finish`], on the UI thread.
pub(crate) type Finish = Box<dyn FnOnce(Value, &mut App) -> Result<Value> + Send>;

/// `edit.undo` and `edit.redo`: the answer comes when the step is over, so that it tells how the
/// history is now and another step can follow at once.
fn history_step(undo: bool, cx: &mut App) -> Step {
    let session = Session::global(cx);
    let step = session.update(cx, |session, cx| session.step_history(undo, cx));
    let label = step.as_ref().map(|(label, _)| label.clone());
    Step::Finish {
        work: Box::new(move || {
            if let Some((label, outcome)) = step {
                match outcome.recv_timeout(Duration::from_secs(30)) {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => bail!("{label}: {error}"),
                    Err(_) => bail!("{label}: the game did not answer"),
                }
            }
            Ok(Value::Null)
        }),
        finish: Box::new(move |_, cx| {
            let history = &session.read(cx).undo;
            Ok(json!({ "done": label, "can_undo": history.can_undo(), "can_redo": history.can_redo() }))
        }),
    }
}

pub(crate) enum Step {
    Done(Value),
    Offload {
        work: Box<dyn FnOnce() -> Result<Value> + Send>,
        after: Option<After>,
    },
    /// Background work whose result the UI thread turns into the answer.
    Finish {
        work: Box<dyn FnOnce() -> Result<Value> + Send>,
        finish: Finish,
    },
}

enum Job {
    Request {
        method: String,
        params: Value,
        reply: SyncSender<Result<Step>>,
    },
    After {
        after: After,
        value: Value,
        done: SyncSender<()>,
    },
    Finish {
        finish: Finish,
        value: Value,
        reply: SyncSender<Result<Value>>,
    },
}

/// How long a request waits for the UI thread to take it on.
const UI_TIMEOUT: Duration = Duration::from_secs(15);
/// How often the UI thread looks for requests.
const POLL: Duration = Duration::from_millis(10);

pub fn start(cx: &mut App) {
    let port = std::env::var(ENV_CONTROL_PORT).ok().and_then(|value| value.parse().ok()).unwrap_or(0);
    let server = match tiny_http::Server::http(("127.0.0.1", port)) {
        Ok(server) => server,
        Err(err) => {
            log_editor(Level::Error, format!("Editor control server failed to start: {err}"), cx);
            return;
        }
    };
    let port = server.server_addr().to_ip().map(|addr| addr.port()).unwrap_or(port);
    if let Err(err) = write_discovery(port) {
        log_editor(Level::Warn, format!("Cannot write the editor control discovery file: {err:#}"), cx);
    }
    log_editor(Level::Info, format!("Editor control listening on 127.0.0.1:{port}"), cx);

    let (jobs, receiver) = mpsc::channel::<Job>();
    let spawned = std::thread::Builder::new()
        .name("oxide-editor-control".into())
        .spawn(move || serve(server, jobs));
    if let Err(err) = spawned {
        log_editor(Level::Error, format!("Editor control thread failed: {err}"), cx);
        return;
    }
    pump(receiver, cx);
}

fn write_discovery(port: u16) -> Result<()> {
    let path = discovery_path().context("LOCALAPPDATA is not set")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let discovery = Discovery {
        pid: std::process::id(),
        port,
        control_version: CONTROL_VERSION,
    };
    std::fs::write(&path, serde_json::to_vec_pretty(&discovery)?)?;
    Ok(())
}

fn log_editor(level: Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

/// On the UI thread: runs the incoming jobs.
fn pump(receiver: Receiver<Job>, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(POLL).await;
            loop {
                let job = match receiver.try_recv() {
                    Ok(job) => job,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                };
                cx.update(|cx| match job {
                    Job::Request { method, params, reply } => {
                        let _ = reply.send(dispatch(&method, params, cx));
                    }
                    Job::After { after, value, done } => {
                        after(&value, cx);
                        let _ = done.send(());
                    }
                    Job::Finish { finish, value, reply } => {
                        let _ = reply.send(finish(value, cx));
                    }
                });
            }
        }
    })
    .detach();
}

// ---- Server thread -------------------------------------------------------

fn serve(server: tiny_http::Server, jobs: Sender<Job>) {
    for mut request in server.incoming_requests() {
        let mut body = String::new();
        if let Err(err) = request.as_reader().read_to_string(&mut body) {
            respond(request, rpc_error(Value::Null, -32700, &err.to_string()));
            continue;
        }
        // Input for the game lasts as long as it is played, and a command of an add-on as
        // long as it works: in the meantime a picture can be taken, or the game stopped.
        if takes_long(&body) {
            let jobs = jobs.clone();
            std::thread::spawn(move || respond(request, handle_body(&body, &jobs)));
        } else {
            respond(request, handle_body(&body, &jobs));
        }
    }
}

fn respond(request: tiny_http::Request, response: Value) {
    let header = tiny_http::Header::from_bytes("Content-Type", "application/json").expect("valid header");
    let _ = request.respond(tiny_http::Response::from_string(response.to_string()).with_header(header));
}

fn takes_long(body: &str) -> bool {
    let Ok(request) = serde_json::from_str::<Value>(body) else { return false };
    let method = request.get("method").and_then(Value::as_str).unwrap_or_default();
    [methods::PLAY_KEY, methods::PLAY_MOUSE, methods::PLAY_TEXT, methods::PLAY_GAMEPAD, methods::PLAY_SEQUENCE, methods::COMMAND_RUN, methods::TASK_WAIT].contains(&method)
}

fn handle_body(body: &str, jobs: &Sender<Job>) -> Value {
    let request: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(err) => return rpc_error(Value::Null, -32700, &format!("invalid JSON: {err}")),
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return rpc_error(id, -32600, "missing method");
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    match run(method, params, jobs) {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(err) => rpc_error(id, -32000, &format!("{err:#}")),
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn run(method: &str, params: Value, jobs: &Sender<Job>) -> Result<Value> {
    let (reply, answer) = mpsc::sync_channel(1);
    jobs.send(Job::Request {
        method: method.to_owned(),
        params,
        reply,
    })
    .map_err(|_| anyhow!("the editor is shutting down"))?;
    let step = answer.recv_timeout(UI_TIMEOUT).map_err(|_| anyhow!("the editor did not answer in time"))??;
    match step {
        Step::Done(value) => Ok(value),
        Step::Offload { work, after } => {
            let value = work()?;
            if let Some(after) = after {
                let (done, finished) = mpsc::sync_channel(1);
                jobs.send(Job::After {
                    after,
                    value: value.clone(),
                    done,
                })
                .map_err(|_| anyhow!("the editor is shutting down"))?;
                let _ = finished.recv_timeout(UI_TIMEOUT);
            }
            Ok(value)
        }
        Step::Finish { work, finish } => {
            let value = work()?;
            let (reply, answer) = mpsc::sync_channel(1);
            jobs.send(Job::Finish { finish, value, reply }).map_err(|_| anyhow!("the editor is shutting down"))?;
            answer.recv_timeout(UI_TIMEOUT).map_err(|_| anyhow!("the editor did not answer in time"))?
        }
    }
}

// ---- Thread UI -------------------------------------------------------------

pub(crate) fn dispatch(method: &str, params: Value, cx: &mut App) -> Result<Step> {
    // State, captures, exit, projects and Content Browser: also without the
    // editor windows (Project Browser open).
    if let Some(result) = crate::toasts::control(method, &params, cx) {
        return result.map(Step::Done);
    }
    // The add-ons, their commands and the work they do.
    if let Some(step) = crate::control_addon::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(result) = crate::updates::control(method, cx) {
        return result.map(Step::Done);
    }
    if let Some(step) = crate::control_assets::dispatch(method, &params, cx) {
        return step;
    }
    // The Blender add-on: also from the Project Browser.
    if let Some(result) = crate::control_collision::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    if let Some(step) = crate::control_blender::dispatch(method, &params, cx) {
        return step;
    }
    // The analysis of the music tracks (files of the Content).
    if let Some(step) = crate::control_track::dispatch(method, &params, cx) {
        return step;
    }
    // The waveform editor: edits, measures and export of a clip.
    if let Some(result) = crate::control_wave::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    // Actors: those of the project, their instances and their windows.
    if let Some(step) = crate::control_actor::dispatch(method, &params, cx) {
        return step;
    }
    // Particle effects: the modules of the open document.
    if let Some(result) = crate::control_effect::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    // String tables: the texts of a `.oxloc` folder.
    if let Some(result) = crate::control_strings::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    // Graph materials: the open graph is read and edited from here.
    if let Some(result) = crate::control_material::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    if let Some(step) = crate::control_ui::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(step) = crate::control_paint::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(step) = crate::control_terrain::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(step) = crate::control_profiler::dispatch(method, &params, cx) {
        return step;
    }
    // Live module: analysis, clock, controllers, patches, music.
    if let Some(step) = crate::control_live::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(step) = crate::git::control::dispatch(method, &params, cx) {
        return step;
    }
    // The AI: queries, and what the agents know.
    if let Some(step) = crate::control_ai::dispatch(method, &params, cx) {
        return step;
    }
    // Procedural graphs: their nodes, their files, what the level made of them.
    if let Some(step) = crate::control_procedural::dispatch(method, &params, cx) {
        return step;
    }
    // The weather: the level's Sky, gameplay's weather, presets and the preview.
    if let Some(step) = crate::control_weather::dispatch(method, &params, cx) {
        return step;
    }
    if let Some(result) = crate::control_references::dispatch(method, &params, cx) {
        return result.map(Step::Done);
    }
    // The Editor Preferences: also from the Project Browser.
    if let Some(result) = crate::preferences::control(method, &params, cx) {
        return result.map(Step::Done);
    }
    if let Some(result) = crate::project_settings::control(method, &params, cx) {
        return result.map(Step::Done);
    }
    if let Some(result) = crate::changelog::control(method, &params, cx) {
        return result.map(Step::Done);
    }
    // The Help commands (About, updates, shortcuts) need no project: the
    // Project Browser shows them too.
    if method == methods::COMMAND_RUN
        && Workspace::try_global(cx).is_none()
        && let Some(id) = params.get("command").and_then(Value::as_str).filter(|id| id.starts_with("help."))
    {
        if !crate::actions::run(id, cx) {
            bail!("unknown command {id:?}; see command.list");
        }
        return Ok(Step::Done(json!({ "ran": id })));
    }
    let session = Session::global(cx);
    let workspace = Workspace::try_global(cx)
        .context("no project is open (the Project Browser is showing): use project.open or project.new")?;
    let done = |value: Value| Ok(Step::Done(value));
    match method {
        methods::WINDOWS => done(windows_json(cx)),
        methods::MOUSE => crate::control_input::mouse(&params, cx),
        methods::KEY => crate::control_input::key(&params, cx),

        methods::PANEL_SHOW => {
            let panel = panel_param(&params, "panel")?;
            workspace.update(cx, |workspace, cx| workspace.show_panel_now(panel, cx));
            done(windows_json(cx))
        }
        methods::PANEL_FLOAT => {
            let panel = panel_param(&params, "panel")?;
            // A panel outside the dock (in the drawer, or closed) is detached
            // by opening a new window.
            let Some(source) = workspace.read(cx).locate(panel, cx) else {
                OutputDrawer::global(cx).update(cx, |drawer, cx| drawer.set_open(false, cx));
                Workspace::float_panel(&workspace, panel, cx);
                return done(windows_json(cx));
            };
            let screen = match (params.get("x").and_then(Value::as_i64), params.get("y").and_then(Value::as_i64)) {
                (Some(x), Some(y)) => (x as i32, y as i32),
                _ => {
                    let main = workspace.read(cx).main_entry().map(|entry| entry.hwnd).unwrap_or(source.hwnd);
                    let (x, y) = win32::client_origin(main).unwrap_or((100, 100));
                    (x + 160, y + 160)
                }
            };
            Workspace::tear_off(&workspace, panel, source.id, screen, cx);
            done(windows_json(cx))
        }
        methods::PANEL_DOCK => {
            let panel = panel_param(&params, "panel")?;
            let source = workspace
                .read(cx)
                .locate(panel, cx)
                .with_context(|| format!("panel {} is not open", panel.name()))?;
            let next_to = match params.get("next_to") {
                Some(Value::String(_)) => Some(panel_param(&params, "next_to")?),
                _ => None,
            };
            let target = match (params.get("window"), next_to) {
                (Some(window), _) => window_id(window, cx)?,
                (None, Some(other)) => PanelBounds::of(cx, other)
                    .map(|(window, _)| window)
                    .with_context(|| format!("panel {} is not visible", other.name()))?,
                (None, None) => workspace.read(cx).main_entry().map(|entry| entry.id).context("no main window")?,
            };
            if target == source.id {
                bail!("the panel is already in that window: move it within a window by dragging its tab");
            }
            let zone = params.get("zone").and_then(Value::as_str).unwrap_or("center");
            let over = match next_to {
                Some(other) => {
                    let (window, bounds) = PanelBounds::of(cx, other).with_context(|| format!("panel {} is not visible", other.name()))?;
                    if window != target {
                        bail!("panel {} is not in the target window", other.name());
                    }
                    Some((other, bounds, zone_point(bounds, zone)?))
                }
                None => None,
            };
            workspace.update(cx, |workspace, cx| workspace.dock_into(panel, source.id, target, over, cx));
            done(windows_json(cx))
        }
        methods::WINDOW_DROP => {
            let source = match params.get("window").context("missing \"window\"")? {
                // The name of a panel indicates the window that contains it.
                Value::String(name) if name != "main" => {
                    let panel = parse_panel(name)?;
                    workspace.read(cx).locate(panel, cx).with_context(|| format!("panel {name} is not open"))?.id
                }
                window => window_id(window, cx)?,
            };
            if workspace.read(cx).entry(source).is_none_or(|entry| entry.main) {
                bail!("only a floating window can be dropped onto another window");
            }
            let screen = match (params.get("x").and_then(Value::as_i64), params.get("y").and_then(Value::as_i64)) {
                (Some(x), Some(y)) => (x as i32, y as i32),
                _ => {
                    let main = workspace.read(cx).main_entry().map(|entry| entry.hwnd).context("no main window")?;
                    let (x, y, width, height) = win32::client_rect(main).context("main window not found")?;
                    (x + width / 2, y + height / 2)
                }
            };
            let target = workspace
                .read(cx)
                .target_at(source, screen, cx)
                .context("there is no other editor window at that point")?;
            workspace.update(cx, |workspace, cx| workspace.drop_window(source, target, cx));
            done(windows_json(cx))
        }
        methods::DRAWER_OUTPUT_LOG_DOCK => {
            OutputDrawer::dock_in_layout(cx);
            done(drawer_json(cx))
        }
        methods::PANEL_CLOSE => {
            let panel = panel_param(&params, "panel")?;
            workspace.update(cx, |workspace, cx| workspace.close_panel(panel, cx));
            done(windows_json(cx))
        }
        methods::DRAWER_OUTPUT_LOG_TOGGLE => {
            OutputDrawer::toggle(cx);
            done(drawer_json(cx))
        }
        methods::DRAWER_OUTPUT_LOG_SET_HEIGHT => {
            let fraction = params.get("fraction").and_then(Value::as_f64).context("missing \"fraction\"")?;
            OutputDrawer::set_fraction(fraction as f32, cx);
            done(drawer_json(cx))
        }
        methods::LAYOUT_RESET => {
            workspace.update(cx, |workspace, cx| workspace.reset_layout(cx));
            done(windows_json(cx))
        }
        methods::WINDOW_FULLSCREEN => {
            let now = crate::actions::is_fullscreen(cx);
            let wanted = params.get("on").and_then(Value::as_bool).unwrap_or(!now);
            let fullscreen = if wanted != now { crate::actions::toggle_fullscreen(cx) } else { now };
            done(json!({ "fullscreen": fullscreen }))
        }

        methods::ENTITIES => {
            let s = session.read(cx);
            done(Value::Array(
                s.entities
                    .iter()
                    .map(|row| json!({ "id": row.id, "name": row.name, "parent": row.parent, "folder": row.folder }))
                    .collect(),
            ))
        }
        methods::FOLDER_LIST => {
            let s = session.read(cx);
            let entities: Vec<Value> = s.entities.iter().filter(|row| row.folder.is_some()).map(|row| json!({ "id": row.id, "folder": row.folder })).collect();
            done(json!({ "folders": s.all_folders(), "entities": entities }))
        }
        methods::FOLDER_CREATE => {
            let parent = params.get("parent").and_then(Value::as_str).map(str::to_owned);
            let entities = ids_param(&params, "entities");
            let path = session.update(cx, |session, cx| session.new_folder(parent, entities, cx));
            done(json!({ "path": path }))
        }
        methods::FOLDER_MOVE_ENTITIES => {
            let entities = ids_param(&params, "entities");
            if entities.is_empty() {
                bail!("`entities` must list at least one entity id");
            }
            let folder = params.get("folder").and_then(Value::as_str).map(str::to_owned);
            session.update(cx, |session, cx| session.move_to_folder(entities, folder, cx));
            done(json!("queued"))
        }
        methods::FOLDER_RENAME => {
            let (path, name) = (str_param(&params, "path")?.to_owned(), str_param(&params, "name")?.to_owned());
            let to = session.update(cx, |session, cx| session.rename_folder(&path, &name, cx))?;
            done(json!({ "path": to }))
        }
        methods::FOLDER_REPARENT => {
            let path = str_param(&params, "path")?.to_owned();
            let into = params.get("into").and_then(Value::as_str).map(str::to_owned);
            let to = session.update(cx, |session, cx| session.reparent_folder(&path, into.as_deref(), cx))?;
            done(json!({ "path": to }))
        }
        methods::FOLDER_DELETE => {
            let path = str_param(&params, "path")?.to_owned();
            session.update(cx, |session, cx| session.delete_folder(&path, cx))?;
            done(json!("deleted"))
        }
        methods::SELECT => {
            let entity = match (params.get("entity"), params.get("name").and_then(Value::as_str)) {
                (_, Some(name)) => Some(
                    session
                        .read(cx)
                        .entities
                        .iter()
                        .find(|row| row.name.as_deref() == Some(name))
                        .map(|row| row.id)
                        .with_context(|| format!("no entity named {name:?}"))?,
                ),
                (Some(Value::Null), None) | (None, None) => None,
                (Some(value), None) => Some(value.as_u64().context("entity must be an id")?),
            };
            session.update(cx, |session, cx| session.select(entity, cx));
            done(json!({ "selected": entity }))
        }
        methods::COMPONENTS => {
            let entity = u64_param(&params, "entity")?;
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    let components = client.entity_components(entity)?;
                    Ok(json!({
                        "entity": entity,
                        "defaults": components.defaults.into_iter().collect::<serde_json::Map<_, _>>(),
                        "components": components.values.into_iter().collect::<serde_json::Map<_, _>>(),
                        "unreadable": components.unreadable.into_iter().map(|(k, v)| (k, Value::String(v))).collect::<serde_json::Map<_, _>>(),
                    }))
                }),
                after: None,
            })
        }
        methods::SET_FIELD => {
            let entity = u64_param(&params, "entity")?;
            let component = str_param(&params, "component")?.to_owned();
            let path = params.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
            let value = params.get("value").cloned().context("missing value")?;
            let client = client(cx)?;
            let schema = session.read(cx).schema.clone();
            let (component_after, component_undo) = (component.clone(), component.clone());
            Ok(Step::Offload {
                work: Box::new(move || {
                    // Undo works on the whole component: before and after are
                    // read from the game, so it holds for any path.
                    let before = read_component(&client, entity, &component)?;
                    // A curve can be written by name or as in CSS.
                    let value = if value.is_string() {
                        crate::reflect::curve_from_text(&crate::reflect::build_field(&schema, Some(&component), "", "", &before), &path, value).map_err(anyhow::Error::msg)?
                    } else {
                        value
                    };
                    client.write_field(entity, &component, &path, value)?;
                    let after = read_component(&client, entity, &component_after)?;
                    Ok(json!({ "entity": entity, "component": component_after, "before": before, "after": after }))
                }),
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    let edit = Edit {
                        label: format!("Set {}", short_type(&component_undo)),
                        entity,
                        component: component_undo,
                        path: String::new(),
                        before: value["before"].clone(),
                        after: value["after"].clone(),
                    };
                    Session::global(cx).update(cx, |session, cx| {
                        session.undo.record(crate::undo::Command::Write(edit));
                        session.refresh_details(cx);
                        cx.notify();
                    });
                })),
            })
        }
        methods::RESET_FIELD => {
            let entity = u64_param(&params, "entity")?;
            let component = str_param(&params, "component")?.to_owned();
            let path = params.get("path").and_then(Value::as_str).unwrap_or("").to_owned();
            let client = client(cx)?;
            let schema = session.read(cx).schema.clone();
            let (component_after, component_undo) = (component.clone(), component.clone());
            Ok(Step::Offload {
                work: Box::new(move || {
                    let default = client
                        .component_defaults(std::slice::from_ref(&component))
                        .remove(&component)
                        .with_context(|| format!("{component} has no default value"))?;
                    let mut by_path = std::collections::HashMap::new();
                    crate::reflect::values_by_path(&crate::reflect::build_field(&schema, Some(&component), "", "", &default), &mut by_path);
                    let value = by_path.remove(&path).with_context(|| format!("{component} has no field {path:?}"))?;
                    let before = read_component(&client, entity, &component)?;
                    client.write_field(entity, &component, &path, value.clone())?;
                    let after = read_component(&client, entity, &component_after)?;
                    Ok(json!({ "entity": entity, "component": component_after, "value": value, "before": before, "after": after }))
                }),
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    let edit = Edit {
                        label: format!("Reset {}", short_type(&component_undo)),
                        entity,
                        component: component_undo,
                        path: String::new(),
                        before: value["before"].clone(),
                        after: value["after"].clone(),
                    };
                    Session::global(cx).update(cx, |session, cx| {
                        session.undo.record(crate::undo::Command::Write(edit));
                        session.refresh_details(cx);
                        cx.notify();
                    });
                })),
            })
        }

        methods::UNDO => Ok(history_step(true, cx)),
        methods::REDO => Ok(history_step(false, cx)),
        methods::SIMULATION => {
            let paused = params.get("paused").and_then(Value::as_bool).context("missing paused")?;
            session.update(cx, |session, cx| session.set_paused(paused, cx));
            done(json!({ "paused": paused }))
        }
        methods::GIZMO => {
            let mode = match str_param(&params, "mode")? {
                "translate" => GizmoMode::Translate,
                "rotate" => GizmoMode::Rotate,
                "scale" => GizmoMode::Scale,
                other => bail!("unknown gizmo mode {other:?}"),
            };
            session.update(cx, |session, cx| session.set_gizmo_mode(mode, cx));
            done(json!({ "gizmo_mode": gizmo_name(mode) }))
        }
        methods::GIZMO_SPACE => {
            let space: oxide_protocol::GizmoSpace = serde_json::from_value(json!(str_param(&params, "space")?)).context("`space`: \"world\" or \"local\"")?;
            session.update(cx, |session, cx| session.set_gizmo_space(space, cx));
            done(json!({ "gizmo_space": space }))
        }
        methods::VIEWPORT_MENU => {
            let at: [f32; 2] = match params.get("viewport") {
                Some(at) => serde_json::from_value(at.clone()).context("`viewport`: [x, y] from 0 to 1")?,
                None => [0.5, 0.5],
            };
            let entity = params.get("entity").and_then(Value::as_u64);
            session.update(cx, |session, cx| {
                session.menu_asked = Some((entity, at));
                cx.notify();
            });
            done(json!("opening"))
        }
        methods::RESTART_GAME => {
            session.update(cx, |session, cx| session.compile(cx));
            done(json!("restarting"))
        }
        methods::BRP => {
            let method = str_param(&params, "method")?.to_owned();
            let brp_params = params.get("params").cloned();
            let client = client_of(&params, cx)?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(&method, brp_params)),
                after: None,
            })
        }

        methods::SCENE_SAVE => {
            let (root, content) = project_folders(cx)?;
            let path = level_to_save(&root, &content, &str_param(&params, "path")?)?;
            let client = client(cx)?;
            let text = path.to_string_lossy().into_owned();
            Ok(Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(client.save_scene(&text)?)?)),
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    Session::global(cx).update(cx, |session, cx| {
                        session.log.editor(Level::Info, format!("Scene saved to {} ({} entities)", path.display(), value["entities"]));
                        session.first_level_starts_the_game(&path, cx);
                        session.scene_is_file(path, cx);
                        session.mark_saved();
                        session.forget_saved_copy(cx);
                        cx.notify();
                    });
                })),
            })
        }
        methods::LEVEL_OPEN => {
            let level = str_param(&params, "path")?.replace('\\', "/");
            anyhow::ensure!(level.ends_with(".scn.ron"), "`path`: a level of the Content (`.scn.ron`)");
            let client = client(cx)?;
            if session.read(cx).playing {
                // The game changes level by itself; the editor's level comes back at Stop.
                let request = json!({ "path": level, "at": params.get("at").cloned().unwrap_or(json!("now")) });
                return Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::live::methods::LEVEL_OPEN, Some(request))), after: None });
            }
            let content = crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).context("no project is open")?;
            let path = content.join(&level);
            anyhow::ensure!(path.is_file(), "no level {level} in the project");
            let text = path.to_string_lossy().into_owned();
            Ok(Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(client.load_scene(&text)?)?)),
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    Session::global(cx).update(cx, |session, cx| {
                        session.log.editor(Level::Info, format!("Level {level} opened ({} entities)", value["entities"]));
                        session.scene_is_file(path, cx);
                        session.undo.clear();
                        session.mark_saved();
                        session.scene_touched();
                        session.selected = None;
                        session.details = None;
                        session.refresh_entities(cx);
                        cx.notify();
                    });
                })),
            })
        }
        methods::SCENE_LOAD => {
            let mut path = PathBuf::from(str_param(&params, "path")?);
            if path.is_relative() {
                path = project_folders(cx)?.1.join(path);
            }
            let client = client(cx)?;
            let text = path.to_string_lossy().into_owned();
            Ok(Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(client.load_scene(&text)?)?)),
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    Session::global(cx).update(cx, |session, cx| {
                        session.log.editor(Level::Info, format!("Scene loaded from {} ({} entities)", path.display(), value["entities"]));
                        session.scene_is_file(path, cx);
                        session.undo.clear();
                        session.mark_saved();
                        session.scene_touched();
                        session.selected = None;
                        session.details = None;
                        session.refresh_entities(cx);
                        cx.notify();
                    });
                })),
            })
        }

        methods::LOG => {
            let since = params.get("since").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
            let min_level = match params.get("min_level").and_then(Value::as_str) {
                Some(name) => parse_level(name)?,
                None => Level::Trace,
            };
            let packaging = crate::packaging::Packaging::global(cx);
            let log = match params.get("log").and_then(Value::as_str) {
                Some("package") => &packaging.read(cx).log,
                _ => &session.read(cx).log,
            };
            let total = log.len();
            let lines: Vec<Value> = (since.min(total)..total)
                .filter_map(|index| log.get(index).map(|entry| (index, entry)))
                .filter(|(_, entry)| entry.level >= min_level)
                .take(limit)
                .map(|(index, entry)| log_json(index, entry))
                .collect();
            done(json!({ "next": total, "lines": lines }))
        }
        methods::LOG_FILES => done(crate::log_files::to_json(cx)),
        methods::LOG_CLEAR => {
            session.update(cx, |session, cx| session.clear_log(cx));
            done(json!("cleared"))
        }
        methods::PLAY_START => {
            let players = number_of_players(&params)?;
            let at: Option<[f32; 2]> = params.get("at").filter(|point| !point.is_null()).map(|point| serde_json::from_value(point.clone()).context("at: [x, y] in metres")).transpose()?;
            session.update(cx, |session, cx| {
                if let Some(players) = players {
                    session.set_play_players(players, cx);
                }
                match at {
                    Some(at) => session.play_from(at, cx),
                    None => session.play(cx),
                }
            });
            done(json!("starting"))
        }
        methods::PLAY_PLAYERS => {
            let players = number_of_players(&params)?;
            let network = params.get("network").map(network_param).transpose()?;
            session.update(cx, |session, cx| {
                if let Some(players) = players {
                    session.set_play_players(players, cx);
                }
                if let Some(network) = network {
                    session.set_play_network(network, cx);
                }
            });
            let session = session.read(cx);
            done(json!({ "players": session.play_players(), "network": session.play_network(), "running": session.other_players() }))
        }
        methods::NET_STATUS => {
            let client = client_of(&params, cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::net::methods::NET_STATUS, None)), after: None })
        }
        methods::PLAY_SIMULATE => {
            session.update(cx, |session, cx| session.simulate(cx));
            done(json!("starting"))
        }
        methods::PLAY_STOP => {
            session.update(cx, |session, cx| session.stop(cx));
            done(json!("stopping"))
        }
        methods::PLAY_EJECT | methods::PLAY_POSSESS => {
            let view = oxide_protocol::editing::PlayView { ejected: Some(method == methods::PLAY_EJECT), mouse_released: (method == methods::PLAY_POSSESS).then_some(false) };
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || Ok(serde_json::to_value(client.play_view(view)?)?)), after: None })
        }
        methods::PLAY_KEY | methods::PLAY_MOUSE | methods::PLAY_TEXT | methods::PLAY_GAMEPAD | methods::PLAY_SEQUENCE | methods::PLAY_RELEASE => {
            let input = play_input(method, &params)?;
            let client = client_of(&params, cx)?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    let mut state = client.play_input(&input)?;
                    while !state.done {
                        std::thread::sleep(Duration::from_millis(30));
                        state = client.play_input_state(state.id)?;
                    }
                    if let Some(why) = state.interrupted {
                        bail!("the input stopped before its end: {why}");
                    }
                    Ok(json!({ "held": state.held }))
                }),
                after: None,
            })
        }
        methods::ENTITY_CREATE => {
            let kind = EntityKind::from_key(str_param(&params, "kind")?)
                .with_context(|| format!("unknown kind; one of {:?}", EntityKind::ALL.map(EntityKind::key)))?;
            let parent = params.get("parent").and_then(Value::as_u64);
            let viewport = params.get("viewport").filter(|point| !point.is_null()).map(|point| serde_json::from_value(point.clone()).context("viewport: [x, y] from 0 to 1")).transpose()?;
            let ground = params.get("ground").filter(|point| !point.is_null()).map(|point| serde_json::from_value(point.clone()).context("ground: [x, y] in metres")).transpose()?;
            let place = viewport.map(crate::session::Spot::Viewport).or(ground.map(crate::session::Spot::Ground));
            session.update(cx, |session, cx| session.create_entity(kind, parent, place, cx));
            done(json!("creating"))
        }
        methods::ENTITY_DUPLICATE | methods::ENTITY_DELETE | methods::ENTITY_COPY => {
            let entities = entities_param(&params, cx)?;
            session.update(cx, |session, cx| match method {
                methods::ENTITY_DUPLICATE => session.duplicate(entities, cx),
                methods::ENTITY_DELETE => session.delete(entities, cx),
                _ => session.copy(entities, cx),
            });
            done(json!("queued"))
        }
        methods::ENTITY_PASTE => {
            if session.read(cx).clipboard.is_none() {
                bail!("nothing copied: use entity.copy first");
            }
            session.update(cx, |session, cx| session.paste(cx));
            done(json!("pasting"))
        }
        methods::ENTITY_RENAME => {
            let entity = u64_param(&params, "entity")?;
            let name = str_param(&params, "name")?.to_owned();
            session.update(cx, |session, cx| session.rename(entity, name, cx));
            done(json!("renaming"))
        }
        methods::ENTITY_REPARENT => {
            let entities = entities_param(&params, cx)?;
            let parent = params.get("parent").and_then(Value::as_u64);
            session.update(cx, |session, cx| session.reparent(entities, parent, cx));
            done(json!("reparenting"))
        }
        methods::ENTITY_CHANGE_MESH => {
            let request = ChangeMesh { entities: entities_param(&params, cx)?, to: crate::change_mesh::target(params.get("to"))? };
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(client.change_mesh(&request)?)?)),
                after: Some(Box::new(|value: &Value, cx: &mut App| {
                    if let Ok(changed) = serde_json::from_value(value.clone()) {
                        Session::global(cx).update(cx, |session, cx| session.mesh_changed(changed, cx));
                    }
                })),
            })
        }
        methods::SELECT_MANY => {
            let entities = entities_param(&params, cx)?;
            session.update(cx, |session, cx| session.set_selection(entities.clone(), cx));
            done(json!({ "selection": entities }))
        }
        methods::COMPONENT_ADD | methods::COMPONENT_REMOVE => {
            let entity = match params.get("entity").and_then(Value::as_u64) {
                Some(entity) => entity,
                None => session.read(cx).selected.context("no entity given and nothing selected")?,
            };
            let component = str_param(&params, "component")?.to_owned();
            session.update(cx, |session, cx| {
                if method == methods::COMPONENT_ADD {
                    session.add_component(entity, component, cx)
                } else {
                    session.remove_component(entity, component, cx)
                }
            });
            done(json!("queued"))
        }
        methods::COMPONENT_TYPES => {
            let filter = params.get("filter").and_then(Value::as_str).unwrap_or("").to_lowercase();
            let types: Vec<String> = session
                .read(cx)
                .schema
                .addable_components()
                .into_iter()
                .filter(|path| path.to_lowercase().contains(&filter))
                .collect();
            done(json!(types))
        }
        methods::DETAILS_ADD_COMPONENT => {
            let open = params.get("open").and_then(Value::as_bool).unwrap_or(true);
            let search = params.get("search").and_then(Value::as_str).unwrap_or("").to_owned();
            crate::panels::DetailsPanel::set_add_popup(open.then(|| search.clone()), cx);
            done(json!({ "open": open, "search": search }))
        }
        methods::DETAILS_SEARCH => {
            let text = params.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            crate::panels::DetailsPanel::set_search(text.clone(), cx);
            done(json!({ "search": text }))
        }
        methods::DETAILS_SCALE_LOCK => {
            if let Some(locked) = params.get("locked").and_then(Value::as_bool) {
                crate::settings::update(cx, |settings| settings.scale_locked = locked);
            }
            done(json!({ "locked": crate::settings::Settings::global(cx).scale_locked }))
        }
        methods::DETAILS_COLOR_PICKER => {
            let at = point(px(params.get("x").and_then(Value::as_f64).unwrap_or(420.) as f32), px(params.get("y").and_then(Value::as_f64).unwrap_or(160.) as f32));
            let target = if params.get("close").and_then(Value::as_bool) == Some(true) {
                None
            } else {
                Some((u64_param(&params, "entity")?, str_param(&params, "component")?.to_owned(), str_param(&params, "path")?.to_owned()))
            };
            let eyedropper = params.get("eyedropper").and_then(Value::as_bool).unwrap_or(false);
            done(crate::panels::DetailsPanel::control_picker(target, at, eyedropper, cx)?)
        }
        methods::DETAILS_CURVE_EDITOR => {
            let at = point(px(params.get("x").and_then(Value::as_f64).unwrap_or(420.) as f32), px(params.get("y").and_then(Value::as_f64).unwrap_or(160.) as f32));
            let target = if params.get("close").and_then(Value::as_bool) == Some(true) {
                None
            } else {
                Some((u64_param(&params, "entity")?, str_param(&params, "component")?.to_owned(), str_param(&params, "path")?.to_owned()))
            };
            done(crate::panels::DetailsPanel::control_curve(target, at, cx)?)
        }
        methods::CURVE_PRESETS => {
            let presets: Vec<Value> = oxide_curve::PRESETS.iter().map(|preset| json!({ "name": preset.name, "css": preset.ease.css(), "value": crate::reflect::ease_value(&preset.ease) })).collect();
            done(json!({ "presets": presets }))
        }
        methods::DETAILS_OPEN_ASSET => {
            let assets = crate::asset_actions::assets_of_selected(cx);
            let listed: Vec<Value> = {
                let state = crate::project::ProjectState::global(cx).read(cx);
                let project = state.current.as_ref().context("no project open")?;
                assets
                    .iter()
                    .map(|path| json!({ "path": path, "kind": project.record(path).map(|record| crate::project::kind_label(record.kind)) }))
                    .collect()
            };
            let wanted = match (params.get("path").and_then(Value::as_str), params.get("index").and_then(Value::as_u64)) {
                (Some(path), _) => Some(
                    assets
                        .iter()
                        .find(|asset| asset.as_str() == path)
                        .with_context(|| format!("the selected entity shows no asset {path:?} in Details (asset.open opens any asset)"))?
                        .clone(),
                ),
                (None, Some(index)) => Some(
                    assets.get(index as usize).with_context(|| format!("Details shows {} assets for the selection", assets.len()))?.clone(),
                ),
                (None, None) => None,
            };
            if let Some(path) = &wanted {
                open_asset_or_scene(path, &params, cx)?;
            }
            done(json!({ "assets": listed, "opened": wanted }))
        }
        methods::COLOR_RECENT => {
            if params.get("clear").and_then(Value::as_bool) == Some(true) {
                crate::settings::update(cx, |settings| settings.recent_colors.clear());
            }
            done(json!({ "colors": crate::settings::Settings::global(cx).recent_colors }))
        }
        methods::COLOR_SAMPLE => {
            let (x, y) = match (params.get("x").and_then(Value::as_i64), params.get("y").and_then(Value::as_i64)) {
                (Some(x), Some(y)) => (x as i32, y as i32),
                _ => win32::cursor_position().context("the mouse position is not available")?,
            };
            let rgb = win32::screen_pixel(x, y).context("that point is not on the screen")?;
            done(json!({ "x": x, "y": y, "rgb": rgb, "hex": format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]) }))
        }
        methods::OUTLINER_FILTER => {
            let text = params.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            crate::panels::OutlinerPanel::set_filter(text.clone(), cx);
            done(json!({ "filter": text }))
        }
        methods::VIEWPORT_SNAP => {
            let mut snap = session.read(cx).snap;
            let value = |key: &str| params.get(key).map(|value| value.as_f64().map(|v| v as f32));
            if let Some(translate) = value("translate") {
                snap.translate = translate;
            }
            if let Some(rotate) = value("rotate") {
                snap.rotate = rotate;
            }
            if let Some(scale) = value("scale") {
                snap.scale = scale;
            }
            session.update(cx, |session, cx| session.set_snap(snap, cx));
            done(serde_json::to_value(snap)?)
        }
        methods::VIEWPORT_VIEW_MODE => {
            let Some(name) = params.get("mode").and_then(Value::as_str) else {
                let mode = session.read(cx).view_mode;
                return done(json!({ "mode": mode.name() }));
            };
            let Some(mode) = ViewMode::from_name(name) else {
                bail!("unknown view mode {name:?}: use lit, unlit, wireframe or an id from viewport.view_modes");
            };
            if let ViewMode::Visualize(id) = mode
                && !session.read(cx).view_modes.iter().any(|info| info.id == id)
            {
                bail!("the game cannot draw {name:?}; see viewport.view_modes");
            }
            session.update(cx, |session, cx| session.set_view_mode(mode, cx));
            done(json!({ "mode": mode.name() }))
        }
        methods::VIEWPORT_VIEW_MODES => done(serde_json::to_value(&session.read(cx).view_modes)?),
        methods::VIEWPORT_SHADER_COMPLEXITY => {
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::visualization::methods::SHADER_COMPLEXITY, Some(params))),
                after: None,
            })
        }
        methods::PROJECT_PACKAGE => {
            use crate::packaging::{Configuration, Packaging, default_request};
            let mut request = default_request(cx).context("no project is open")?;
            if let Some(path) = params.get("path").and_then(Value::as_str) {
                request.out_dir = path.into();
            }
            if let Some(name) = params.get("configuration").and_then(Value::as_str) {
                request.configuration =
                    Configuration::ALL.into_iter().find(|item| item.key() == name).context("`configuration`: shipping or development")?;
            }
            if let Some(zip) = params.get("zip") {
                request.zip = zip.as_bool().context("`zip` must be true or false")?;
            }
            let packaging = Packaging::global(cx);
            packaging.update(cx, |packaging, cx| packaging.start(request, cx))?;
            done(packaging.read(cx).to_json())
        }
        methods::PROJECT_PACKAGE_CANCEL => {
            let packaging = crate::packaging::Packaging::global(cx);
            let canceled = packaging.update(cx, |packaging, cx| packaging.cancel(cx));
            done(json!({ "canceled": canceled }))
        }
        methods::PROJECT_PACKAGE_STATUS => {
            let packaging = crate::packaging::Packaging::global(cx);
            done(packaging.read(cx).to_json())
        }
        methods::VIEWPORT_CAMERA_SPEED => {
            if let Some(speed) = params.get("speed") {
                let speed = speed.as_f64().context("`speed` must be a number (meters per second)")?;
                session.update(cx, |session, cx| session.set_camera_speed(speed as f32, cx));
            }
            done(json!({ "speed": session.read(cx).camera_speed }))
        }
        methods::VIEWPORT_QUALITY => {
            let mut quality = serde_json::to_value(crate::settings::Settings::global(cx).view_quality)?;
            let fields = params.as_object().filter(|fields| !fields.is_empty());
            if let (Some(fields), Some(current)) = (fields, quality.as_object_mut()) {
                for (key, value) in fields {
                    *current.get_mut(key).with_context(|| format!("unknown setting `{key}`"))? = value.clone();
                }
                let mut wanted: oxide_protocol::editing::ViewQuality = serde_json::from_value(quality.clone())?;
                if fields.contains_key("anti_aliasing") && !fields.contains_key("resolution") {
                    wanted = wanted.with_anti_aliasing(wanted.anti_aliasing);
                }
                if wanted != wanted.sanitized() {
                    bail!("`resolution`: 0 (what the antialiasing wants), 50, 75 or 100");
                }
                quality = serde_json::to_value(wanted)?;
                session.update(cx, |session, cx| session.set_view_quality(wanted, cx));
            }
            done(quality)
        }
        methods::VIEWPORT_LOOK_THROUGH => {
            if params.get("off").and_then(Value::as_bool) == Some(true) || params.get("entity").is_some() || params.get("name").is_some() {
                client(cx)?;
                if session.read(cx).playing {
                    bail!("during Play the view belongs to the game: use `camera.view`");
                }
                let camera = if params.get("off").and_then(Value::as_bool) == Some(true) { None } else { Some(entity_param(&params, &session, cx)?) };
                session.update(cx, |session, cx| session.set_look_through(camera, cx));
            }
            done(json!({ "entity": session.read(cx).look_through }))
        }
        methods::VIEWPORT_SHOW => {
            for item in crate::session::ShowItem::ALL {
                if let Some(value) = params.get(item.key()) {
                    let visible = value.as_bool().with_context(|| format!("`{}` must be true or false", item.key()))?;
                    client(cx)?;
                    session.update(cx, |session, cx| session.set_show(item, visible, cx));
                }
            }
            let state = session.read(cx);
            done(Value::Object(crate::session::ShowItem::ALL.into_iter().map(|item| (item.key().to_owned(), json!(state.shows(item)))).collect()))
        }
        methods::VIEWPORT_SELECTION_STYLE => {
            let mut style = crate::settings::Settings::global(cx).selection_style;
            if let Some(color) = params.get("color") {
                let text = color.as_str().context("`color` must be a string like \"#ff8f1f\"")?;
                style.color = parse_hex_color(text).with_context(|| format!("`color`: \"#rrggbb\", not `{text}`"))?;
            }
            if let Some(width) = params.get("width") {
                let width = width.as_f64().filter(|width| width.is_finite()).context("`width` must be a number of pixels")? as f32;
                if !(oxide_protocol::editing::SelectionStyle::MIN_WIDTH..=oxide_protocol::editing::SelectionStyle::MAX_WIDTH).contains(&width) {
                    bail!("`width`: 1 to 5 pixels");
                }
                style.width = width;
            }
            if let Some(hover) = params.get("hover") {
                style.hover = hover.as_bool().context("`hover` must be true or false")?;
            }
            crate::preferences::set_selection_style(style, cx);
            let style = crate::settings::Settings::global(cx).selection_style;
            let [r, g, b] = style.color.map(|channel| (channel * 255.0).round() as u8);
            done(json!({ "color": format!("#{r:02x}{g:02x}{b:02x}"), "width": style.width, "hover": style.hover }))
        }
        methods::VIEWPORT_LIGHT => done(crate::panels::light_controls::control(&params, cx)?),
        methods::VIEWPORT_STATS => {
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || Ok(serde_json::to_value(client.stats()?)?)),
                after: None,
            })
        }
        methods::RENDER_STATE | methods::LIGHTS_LIST => {
            let client = client(cx)?;
            let lights_only = method == methods::LIGHTS_LIST;
            Ok(Step::Offload {
                work: Box::new(move || {
                    let state = client.call(oxide_protocol::render::methods::STATE, None)?;
                    Ok(if lights_only { state.get("lights").cloned().unwrap_or(Value::Array(Vec::new())) } else { state })
                }),
                after: None,
            })
        }
        methods::CVAR_LIST | methods::CVAR_GET => {
            let client = client(cx)?;
            let brp = if method == methods::CVAR_LIST { oxide_protocol::cvar::methods::LIST } else { oxide_protocol::cvar::methods::GET };
            Ok(Step::Offload { work: Box::new(move || client.call(brp, Some(params))), after: None })
        }
        methods::CONSOLE_RUN => {
            let client = client(cx)?;
            if params.get("line").and_then(Value::as_str).is_none_or(|line| line.trim().is_empty()) {
                anyhow::bail!("`line`: the console line to run, for example \"stat fps\"");
            }
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::cvar::methods::RUN, Some(params))),
                // A command may have changed some variables.
                after: Some(Box::new(|_: &Value, cx: &mut App| {
                    crate::cvars::CvarState::global(cx).update(cx, |state, cx| state.refresh(true, cx));
                })),
            })
        }
        methods::CVAR_SET | methods::CVAR_RESET => {
            let client = client(cx)?;
            let setting = method == methods::CVAR_SET;
            let save = params.get("save").and_then(Value::as_bool).unwrap_or(false);
            let brp = if setting { oxide_protocol::cvar::methods::SET } else { oxide_protocol::cvar::methods::RESET };
            Ok(Step::Offload {
                work: Box::new(move || client.call(brp, Some(params))),
                // The runtime value restarts with the game as `--set`; a saved
                // one is already in `Saved/cvars.toml`, a reset removes it.
                after: Some(Box::new(move |value: &Value, cx: &mut App| {
                    let Some(name) = value.get("name").and_then(Value::as_str) else { return };
                    let stored = value.get("value").and_then(Value::as_str).map(str::to_owned).filter(|_| setting && !save);
                    crate::cvars::remember(name, stored, cx);
                    // The Console Variables panel rereads right away.
                    let state = crate::cvars::CvarState::global(cx);
                    state.update(cx, |state, cx| state.refresh(true, cx));
                })),
            })
        }
        methods::RENDER_ENSURE_SETTINGS => {
            let client = client(cx)?;
            let camera = params.get("camera").and_then(Value::as_u64);
            Ok(Step::Offload {
                work: Box::new(move || {
                    let state: oxide_protocol::render::RenderState =
                        serde_json::from_value(client.call(oxide_protocol::render::methods::STATE, None)?)?;
                    let entity = match camera {
                        Some(camera) => {
                            let row = state.cameras.iter().find(|c| c.entity == camera).context("not a game 3D camera")?;
                            if !row.own_settings {
                                client.add_default_component(camera, oxide_protocol::render::RENDER_SETTINGS)?;
                            }
                            camera
                        }
                        None => match state.global_settings {
                            Some(entity) => entity,
                            None => client.create_entity(oxide_protocol::editing::EntityKind::RenderSettings, None)?,
                        },
                    };
                    Ok(serde_json::json!({ "entity": entity }))
                }),
                after: None,
            })
        }
        methods::VFX_LIST => {
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::vfx::methods::STATE, None)), after: None })
        }
        methods::VFX_RESTART => {
            let client = client(cx)?;
            let entity = params.get("entity").and_then(Value::as_u64).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    client.call(oxide_protocol::vfx::methods::RESTART, Some(serde_json::json!({ "entity": entity })))
                }),
                after: None,
            })
        }
        methods::VFX_SAVE => {
            let client = client(cx)?;
            let entity = params.get("entity").and_then(Value::as_u64).context("entity required")?;
            let path = params.get("path").and_then(Value::as_str).map(str::to_owned);
            Ok(Step::Offload {
                work: Box::new(move || {
                    let request = serde_json::to_value(oxide_protocol::vfx::SaveEffect { entity, path })?;
                    client.call(oxide_protocol::vfx::methods::SAVE, Some(request))
                }),
                after: None,
            })
        }
        methods::SPLAT_LIST => {
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::splat::methods::STATE, None)), after: None })
        }
        methods::CAMERA_RAIL_STATE => {
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::gameplay::methods::CAMERA_RAIL_STATE, None)), after: None })
        }
        methods::CAMERA_RAIL_PLAY | methods::CAMERA_RAIL_PAUSE | methods::CAMERA_RAIL_STOP | methods::CAMERA_RAIL_SEEK => {
            use oxide_protocol::gameplay::{CameraRailAction, CameraRailParams};
            let action = match method {
                methods::CAMERA_RAIL_PLAY => CameraRailAction::Play,
                methods::CAMERA_RAIL_PAUSE => CameraRailAction::Pause,
                methods::CAMERA_RAIL_STOP => CameraRailAction::Stop,
                _ => CameraRailAction::Seek,
            };
            let seconds = params.get("seconds").and_then(Value::as_f64).map(|seconds| seconds as f32);
            if action == CameraRailAction::Seek && seconds.is_none() {
                bail!("missing number `seconds`");
            }
            let request = CameraRailParams { action, entity: params.get("entity").and_then(Value::as_u64), name: params.get("name").and_then(Value::as_str).map(str::to_owned), seconds };
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::gameplay::methods::CAMERA_RAIL_CONTROL, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::CAMERA_VIEW => {
            let client = client(cx)?;
            if !session.read(cx).playing {
                bail!("the view changes during Play (`play.start`); in the editor use `viewport.look_through`");
            }
            let request: oxide_protocol::gameplay::CameraViewParams = serde_json::from_value(params.clone()).context("`camera`: <id>, `name`: string, `seconds`: number, `curve`: string")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::gameplay::methods::CAMERA_VIEW, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::ZONE_STATE => {
            let client = client(cx)?;
            let request: oxide_protocol::zones::StateParams = serde_json::from_value(params.clone()).context("position must be [x, y, z]")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::zones::methods::STATE, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::WORLD_STATE => {
            let client = client(cx)?;
            let request = json!({ "cells": params.get("cells").and_then(Value::as_bool).unwrap_or(false) });
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::mosaic::methods::STATE, Some(request))), after: None })
        }
        methods::WORLD_SET => {
            client(cx)?;
            let on = params.get("on").and_then(Value::as_bool).context("`on` must be true or false")?;
            if on { crate::panels::large_world::turn_on(cx) } else { crate::panels::large_world::turn_off(cx) }
            done(json!({ "on": on }))
        }
        methods::WORLD_WHY => {
            let entity = entity_param(&params, &Session::global(cx), cx)?;
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::mosaic::methods::WHY, Some(json!({ "entity": entity })))), after: None })
        }
        methods::WORLD_LOAD => {
            let client = client(cx)?;
            let request: oxide_protocol::editing::EntityList = serde_json::from_value(params.clone()).context("`entities` must be a list of ids")?;
            Ok(Step::Offload { work: Box::new(move || client.call(oxide_protocol::mosaic::methods::BRING, Some(serde_json::to_value(request)?))), after: None })
        }
        methods::WORLD_GO | methods::WORLD_GROUND | methods::WORLD_KEEP => {
            use oxide_protocol::mosaic::{GoTo, KeepLoaded, methods as mosaic};
            let client = client(cx)?;
            let at = point_param(&params)?;
            let keep = params.get("on").and_then(Value::as_bool).unwrap_or(true);
            let (called, request) = match method {
                methods::WORLD_GO => (mosaic::GO, serde_json::to_value(GoTo { at })?),
                methods::WORLD_GROUND => (mosaic::GROUND, serde_json::to_value(GoTo { at })?),
                _ => (mosaic::KEEP, serde_json::to_value(KeepLoaded { at, keep })?),
            };
            Ok(Step::Offload { work: Box::new(move || client.call(called, Some(request))), after: None })
        }
        methods::WORLD_SELECT => {
            client(cx)?;
            crate::panels::large_world::select_inside(point_param(&params)?, cx);
            done(json!("selecting"))
        }
        methods::WORLD_MAP => {
            let panel = cx.global::<crate::panels::Panels>().large_world.clone();
            let zoom = params.get("zoom").map(|zoom| zoom.as_f64().filter(|zoom| *zoom > 0.0).context("`zoom` must be a number above 0")).transpose()?;
            let shown = panel.update(cx, |panel, cx| {
                match params.get("show").and_then(Value::as_str) {
                    None => {}
                    Some("whole") => panel.show_whole(cx),
                    Some("camera") => panel.show_camera(cx),
                    Some(other) => anyhow::bail!("`show` is \"whole\" or \"camera\", not {other:?}"),
                }
                if let Some(zoom) = zoom {
                    panel.zoom(zoom as f32, None, cx);
                }
                if let Some(on) = params.get("player_starts").and_then(Value::as_bool) {
                    crate::settings::update(cx, |settings| settings.map_player_starts = on);
                    cx.notify();
                }
                anyhow::Ok(panel.shown(cx))
            })?;
            done(shown)
        }
        methods::ZONE_ADD_OVERRIDE | methods::ZONE_REMOVE_OVERRIDE => {
            let client = client(cx)?;
            let mut request: oxide_protocol::zones::OverrideParams = serde_json::from_value(params.clone()).context("entity and field required")?;
            request.remove = method == methods::ZONE_REMOVE_OVERRIDE;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::zones::methods::OVERRIDE, Some(serde_json::to_value(request)?))),
                // The game made the change: the history remembers it.
                after: Some(Box::new(|value, cx| {
                    if let Ok(result) = serde_json::from_value::<oxide_protocol::zones::OverrideResult>(value.clone())
                        && let Some(edit) = result.edit
                    {
                        Session::global(cx).update(cx, |session, cx| {
                            session.record_component_edit(edit);
                            session.refresh_details(cx);
                            cx.notify();
                        });
                    }
                })),
            })
        }
        methods::WATER_QUERY => {
            let client = client(cx)?;
            let request: oxide_protocol::water::QueryParams = serde_json::from_value(params.clone()).context("position must be [x, y, z]")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::water::methods::QUERY, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::WATER_BODIES | methods::WATER_COST => {
            let client = client(cx)?;
            let method = if method == methods::WATER_BODIES { oxide_protocol::water::methods::BODIES } else { oxide_protocol::water::methods::COST };
            Ok(Step::Offload { work: Box::new(move || client.call(method, None)), after: None })
        }
        methods::FLOW_SIMULATE => {
            let client = client(cx)?;
            let request: oxide_protocol::water::SimulateParams = serde_json::from_value(params.clone()).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::water::methods::SIMULATE, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::FLOW_BAKE => {
            let client = client(cx)?;
            let request: oxide_protocol::water::BakeParams = serde_json::from_value(params.clone()).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::water::methods::BAKE, Some(serde_json::to_value(request)?))),
                // The game made the change: the history remembers it.
                after: Some(Box::new(|value, cx| {
                    if let Ok(result) = serde_json::from_value::<oxide_protocol::water::BakeResult>(value.clone())
                        && let Some(edit) = result.edit
                    {
                        Session::global(cx).update(cx, |session, cx| {
                            session.record_component_edit(edit);
                            session.refresh_details(cx);
                            cx.notify();
                        });
                    }
                })),
            })
        }
        methods::FLOW_SET_MODE => {
            let client = client(cx)?;
            let request: oxide_protocol::water::SetModeParams = serde_json::from_value(params.clone()).context("entity and mode (Baked, BakedLocal, Live) required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::water::methods::SET_MODE, Some(serde_json::to_value(request)?))),
                after: Some(Box::new(|value, cx| {
                    if let Ok(result) = serde_json::from_value::<oxide_protocol::water::ModeResult>(value.clone())
                        && let Some(edit) = result.edit
                    {
                        Session::global(cx).update(cx, |session, cx| {
                            session.record_component_edit(edit);
                            session.refresh_details(cx);
                            cx.notify();
                        });
                    }
                })),
            })
        }
        methods::FLOW_PROPOSE_DOMAIN => {
            let client = client(cx)?;
            let request: oxide_protocol::water::ProposeDomainParams = serde_json::from_value(params.clone()).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::water::methods::PROPOSE_DOMAIN, Some(serde_json::to_value(request)?))),
                after: Some(Box::new(|_, cx| {
                    Session::global(cx).update(cx, |session, cx| {
                        session.refresh_details(cx);
                        cx.notify();
                    });
                })),
            })
        }
        methods::SPLINE_GET => {
            let client = client(cx)?;
            let request: oxide_protocol::spline::SplineParams = serde_json::from_value(params.clone()).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::spline::methods::GET, Some(serde_json::to_value(request)?))),
                after: None,
            })
        }
        methods::SPLINE_EDIT => {
            let client = client(cx)?;
            let request: oxide_protocol::spline::EditParams =
                serde_json::from_value(params.clone()).context("entity and change (set_point, insert_point, remove_point, set_closed, select_point) required")?;
            Ok(Step::Offload {
                work: Box::new(move || client.call(oxide_protocol::spline::methods::EDIT, Some(serde_json::to_value(request)?))),
                // The game made the change: the history remembers it.
                after: Some(Box::new(|value, cx| {
                    if let Ok(result) = serde_json::from_value::<oxide_protocol::spline::EditResult>(value.clone())
                        && let Some(edit) = result.edit
                    {
                        Session::global(cx).update(cx, |session, cx| {
                            session.record_component_edit(edit);
                            session.refresh_details(cx);
                            cx.notify();
                        });
                    }
                })),
            })
        }
        methods::RENDER_BAKE_PROBE => {
            let client = client(cx)?;
            let entity = params.get("entity").and_then(Value::as_u64).context("entity required")?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    let request = serde_json::to_value(oxide_protocol::render::BakeProbe { entity })?;
                    client.call(oxide_protocol::render::methods::BAKE_PROBE, Some(request))
                }),
                after: None,
            })
        }
        methods::AUDIO_STATE
        | methods::AUDIO_SET_BUS
        | methods::AUDIO_ADD_BUS
        | methods::AUDIO_REMOVE_BUS
        | methods::AUDIO_SET_EFFECTS
        | methods::AUDIO_SAVE_MIXER
        | methods::AUDIO_EMITTER
        | methods::AUDIO_PLAY => {
            let client = client(cx)?;
            let game_method = match method {
                methods::AUDIO_STATE => audio::methods::STATE,
                methods::AUDIO_SET_BUS => audio::methods::SET_BUS,
                methods::AUDIO_ADD_BUS => audio::methods::ADD_BUS,
                methods::AUDIO_REMOVE_BUS => audio::methods::REMOVE_BUS,
                methods::AUDIO_SET_EFFECTS => audio::methods::SET_EFFECTS,
                methods::AUDIO_SAVE_MIXER => audio::methods::SAVE_MIXER,
                methods::AUDIO_EMITTER => audio::methods::EMITTER,
                _ => audio::methods::PLAY,
            };
            let params = (!params.is_null()).then_some(params);
            Ok(Step::Offload { work: Box::new(move || client.call(game_method, params)), after: None })
        }
        methods::ANIMATION_LIST | methods::ANIMATION_INSPECT | methods::ANIMATION_SET_PARAM | methods::ANIMATION_GRAPH | methods::ANIMATION_SAVE => {
            let client = client(cx)?;
            let game_method = match method {
                methods::ANIMATION_LIST => animation::methods::LIST,
                methods::ANIMATION_INSPECT => animation::methods::INSPECT,
                methods::ANIMATION_SET_PARAM => animation::methods::SET_PARAM,
                methods::ANIMATION_GRAPH => animation::methods::GRAPH,
                _ => animation::methods::SAVE_GRAPH,
            };
            let params = (!params.is_null()).then_some(params);
            Ok(Step::Offload { work: Box::new(move || client.call(game_method, params)), after: None })
        }
        methods::ANIMATION_OPEN => {
            let path = params.get("path").and_then(Value::as_str).context("path required")?.to_owned();
            open_asset_or_scene(&path, &params, cx)?;
            if path.to_ascii_lowercase().ends_with(".oxanim") {
                return done(crate::control_animation::show(&path, &params, cx)?);
            }
            done(documents_json(cx))
        }
        methods::ANIMATION_EDIT => crate::control_animation::edit(params, cx),
        methods::ANIMATION_PREVIEW => {
            let client = client(cx)?;
            let has_params = params.as_object().is_some_and(|o| !o.is_empty());
            let pace = crate::panels::anim_document::preview_pace(cx);
            Ok(Step::Offload {
                work: Box::new(move || {
                    if has_params {
                        client.call(animation::methods::PREVIEW_SET, Some(params))?;
                        // The game applies the command on the next frame.
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    let mut state = client.call(animation::methods::PREVIEW_FRAME, None)?;
                    if let Some(pace) = pace {
                        state["pace"] = json!({ "images_per_second": pace.images_per_second, "age_ms": pace.age_ms, "worst_gap_ms": pace.worst_gap_ms });
                    }
                    Ok(state)
                }),
                after: None,
            })
        }
        methods::AUDIO_STOP => {
            crate::audio_preview::stop();
            match client(cx) {
                Ok(client) => Ok(Step::Offload { work: Box::new(move || client.call(audio::methods::STOP_PREVIEWS, None)), after: None }),
                Err(_) => done(serde_json::json!({ "stopped": 0 })),
            }
        }
        methods::ASSET_OPEN => {
            if let Some(close) = params.get("close").and_then(Value::as_str) {
                let id = workspace.read(cx).documents().iter().find(|doc| doc.key() == close).map(|doc| doc.id);
                if let Some(id) = id {
                    workspace.update(cx, |workspace, cx| workspace.close_document(id, cx));
                }
            } else {
                let path = params.get("path").and_then(Value::as_str).context("path required")?.to_owned();
                open_asset_or_scene(&path, &params, cx)?;
            }
            done(documents_json(cx))
        }
        methods::DOCUMENT_LIST => done(documents_json(cx)),
        methods::GAME_BUILD_CONFIG => {
            if let Some(key) = params.get("config").and_then(Value::as_str) {
                let config = oxide_project::BuildConfiguration::parse(key)
                    .with_context(|| format!("unknown configuration {key:?}: debug, development or release"))?;
                if crate::settings::Settings::global(cx).game_build != config {
                    crate::settings::update(cx, |settings| settings.game_build = config);
                    if Session::wanted_build_config(cx).1 == "preferences" {
                        Session::global(cx).update(cx, |session, cx| session.compile(cx));
                    }
                }
            }
            let (wanted, source) = Session::wanted_build_config(cx);
            let built = Session::global(cx).read(cx).build_config.map(|config| config.key());
            done(json!({ "config": wanted.key(), "source": source, "running": built }))
        }
        methods::DOCUMENT_OPEN => {
            if let Some(path) = params.get("path").and_then(Value::as_str) {
                open_asset_or_scene(path, &params, cx)?;
            } else {
                let panel = panel_param(&params, "panel")?;
                workspace
                    .update(cx, |workspace, cx| workspace.open_tool_document(panel, cx))
                    .context("the viewport stays in the scene document")?;
            }
            done(documents_json(cx))
        }
        methods::DOCUMENT_MOVE => {
            let id = document_param(&params, cx)?.context("the scene tab stays first")?;
            let before = params.get("before").and_then(Value::as_u64).filter(|before| *before != 0);
            workspace.update(cx, |workspace, cx| workspace.move_document(id, before, cx));
            done(documents_json(cx))
        }
        methods::DOCUMENT_CLOSE | methods::DOCUMENT_FOCUS | methods::DOCUMENT_DETACH | methods::DOCUMENT_ATTACH => {
            let id = document_param(&params, cx)?;
            match (method, id) {
                (methods::DOCUMENT_FOCUS, id) => workspace.update(cx, |workspace, cx| workspace.focus_document(id, cx)),
                (_, None) => bail!("the scene document cannot be closed, detached or attached"),
                (methods::DOCUMENT_CLOSE, Some(id)) => {
                    // Without windows to ask from: with changes, save or discard is needed.
                    if workspace.read(cx).document_dirty(id) {
                        let key = workspace.read(cx).document(id).map(|doc| doc.key()).unwrap_or_default();
                        if params.get("save").and_then(Value::as_bool) == Some(true) {
                            crate::panels::asset_document::save_draft(&key, cx)?;
                        } else if params.get("discard").and_then(Value::as_bool) != Some(true) {
                            bail!("the document has unsaved changes: pass save=true or discard=true");
                        }
                    }
                    workspace.update(cx, |workspace, cx| workspace.close_document(id, cx))
                }
                (methods::DOCUMENT_DETACH, Some(id)) => workspace::Workspace::detach_document(&workspace, id, None, cx),
                (_, Some(id)) => workspace.update(cx, |workspace, cx| workspace.attach_document(id, cx)),
            }
            done(documents_json(cx))
        }
        methods::AUDIO_PREVIEW => {
            if params.get("stop").and_then(Value::as_bool) == Some(true) {
                crate::audio_preview::stop();
            } else {
                let path = params.get("path").and_then(Value::as_str).context("path required")?.to_owned();
                let state = crate::project::ProjectState::global(cx);
                let state = state.read(cx);
                let open = state.current.as_ref().context("no project open")?;
                if !open.db.assets.values().any(|record| record.path == path && record.kind == oxide_project::AssetKind::Audio) {
                    bail!("{path:?} is not a sound of the project");
                }
                crate::audio_preview::play(&path, open.content_dir().join(&path));
            }
            // The Content Browser shows ■ on the sound that is playing.
            let browser = cx.global::<crate::panels::Panels>().content_browser.clone();
            browser.update(cx, |_, cx| cx.notify());
            // The preview thread answers in a few milliseconds.
            Ok(Step::Offload {
                work: Box::new(|| {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let now = crate::audio_preview::now_playing();
                    Ok(serde_json::json!({
                        "playing": now.as_ref().map(|n| n.path.clone()),
                        "duration": now.and_then(|n| n.duration).map(|d| d.as_secs_f32()),
                        "error": crate::audio_preview::last_error(),
                    }))
                }),
                after: None,
            })
        }
        methods::COMMANDS => done(Value::Array(
            crate::actions::all()
                .map(|command| {
                    json!({
                        "command": command.id,
                        "label": command.label,
                        "category": command.category,
                        "keystroke": crate::actions::keystroke_for(command, cx),
                        "args": crate::addons::command_args(command.id, cx),
                    })
                })
                .collect(),
        )),
        methods::COMMAND_RUN => {
            let id = str_param(&params, "command")?;
            if !crate::actions::run(id, cx) {
                bail!("unknown command {id:?}; see command.list");
            }
            done(json!({ "ran": id }))
        }
        methods::COMMAND_PALETTE => {
            let open = params.get("open").and_then(Value::as_bool).unwrap_or(!workspace::CommandPaletteState::is_open(cx));
            if open != workspace::CommandPaletteState::is_open(cx) {
                workspace::CommandPaletteState::toggle(cx);
            }
            done(json!({ "open": open }))
        }
        methods::KEYBINDING_SET => {
            let id = str_param(&params, "command")?.to_owned();
            if crate::actions::find(&id).is_none() {
                bail!("unknown command {id:?}; see command.list");
            }
            let keystroke = params.get("keystroke").and_then(Value::as_str).map(str::to_lowercase);
            if let Some(key) = &keystroke
                && !key.is_empty()
                && !crate::actions::is_valid_keystroke(key)
            {
                bail!("invalid keystroke {key:?}: use the GPUI syntax, e.g. ctrl-shift-d");
            }
            crate::settings::update(cx, |settings| match &keystroke {
                Some(key) => {
                    settings.keybindings.insert(id.clone(), key.clone());
                }
                None => {
                    settings.keybindings.remove(&id);
                }
            });
            let command = crate::actions::find(&id).expect("checked above");
            done(json!({ "command": id, "keystroke": crate::actions::keystroke_for(command, cx) }))
        }
        other => bail!("unknown method {other:?}; see editor.help"),
    }
}

/// The part of `editor.status` about game, scene and windows.
pub(crate) fn short_status(cx: &App) -> Value {
    let session = Session::global(cx);
    let s = session.read(cx);
    json!({
        "control_version": CONTROL_VERSION,
        "protocol_version": PROTOCOL_VERSION,
        "game": {
            "state": s.state.label().to_string(),
            "connected": s.state.is_connected(),
            "building": s.is_building(),
            // The level is on screen (shaders compiled, scene restored).
            "level_ready": s.level_shown(),
            // Why the last build failed, and whether what runs is older than the code.
            "build_error": s.build_error(),
            "outdated": s.game_outdated(),
            "brp_port": s.brp_port(),
        },
        "paused": s.paused,
        "playing": s.playing,
        "ejected": s.ejected,
        "simulating": s.simulating,
        "gizmo_mode": gizmo_name(s.gizmo_mode),
        "gizmo_space": s.gizmo_space,
        "scene_path": s.scene_path,
        "selected": s.selected,
        "selection": s.selection,
        "entities": s.entities.len(),
        "can_undo": s.undo.can_undo(),
        "can_redo": s.undo.can_redo(),
        "unsaved_changes": s.has_unsaved_changes(),
        "log_lines": s.log.len(),
        "windows": Workspace::try_global(cx).map_or(0, |workspace| workspace.read(cx).windows().len()),
    })
}

/// The game of the `player` in the parameters; without one, the viewport's.
fn client_of(params: &Value, cx: &App) -> Result<Arc<BrpClient>> {
    match params.get("player").filter(|player| !player.is_null()) {
        None => client(cx),
        Some(player) => {
            let number = player.as_u64().context("`player` must be a number")? as u32;
            if number <= 1 {
                return client(cx);
            }
            Session::global(cx).read(cx).client_of(number).with_context(|| format!("there is no player {number}: play.start with `players`"))
        }
    }
}

/// `x` and `y`: a point of the level.
fn point_param(params: &Value) -> Result<[f32; 2]> {
    let axis = |name: &str| params.get(name).and_then(Value::as_f64).map(|value| value as f32).with_context(|| format!("`{name}` must be a number of metres"));
    Ok([axis("x")?, axis("y")?])
}

fn number_of_players(params: &Value) -> Result<Option<u32>> {
    use crate::session::players::MOST_PLAYERS;
    let Some(players) = params.get("players").filter(|players| !players.is_null()) else { return Ok(None) };
    let players = players.as_u64().filter(|players| (1..=MOST_PLAYERS as u64).contains(players)).with_context(|| format!("`players` must be from 1 to {MOST_PLAYERS}"))?;
    Ok(Some(players as u32))
}

fn network_param(value: &Value) -> Result<oxide_protocol::net::NetSlow> {
    use crate::session::players::NETWORKS;
    match value.as_str() {
        Some(name) => NETWORKS
            .iter()
            .find(|kind| kind.id == name)
            .map(|kind| kind.slow)
            .with_context(|| format!("unknown network \"{name}\"; one of {:?}", NETWORKS.iter().map(|kind| kind.id).collect::<Vec<_>>())),
        None => serde_json::from_value(value.clone()).context("`network`: a name or { \"delay_ms\", \"jitter_ms\", \"lost_percent\" }"),
    }
}

pub(crate) fn client(cx: &App) -> Result<Arc<BrpClient>> {
    let session = Session::global(cx);
    let session = session.read(cx);
    if !session.state.is_connected() {
        bail!("the game is not connected ({})", session.state.label());
    }
    session.client().context("the game is not running")
}

pub(crate) fn read_component(client: &BrpClient, entity: u64, component: &str) -> Result<Value> {
    let result = client.call(
        "world.get_components",
        Some(json!({ "entity": entity, "components": [component], "strict": true })),
    )?;
    // With `strict: true` the BRP directly returns the component
    // → value map; with `strict: false` it wraps it in `components`.
    result
        .get(component)
        .or_else(|| result.get("components").and_then(|components| components.get(component)))
        .cloned()
        .with_context(|| format!("entity {entity} has no readable {component}"))
}

fn drawer_json(cx: &App) -> Value {
    let drawer = OutputDrawer::global(cx);
    let workspace = Workspace::global(cx);
    json!({
        "open": drawer.read(cx).is_open(),
        "height_fraction": crate::settings::Settings::global(cx).output_drawer_height,
        "docked": workspace.read(cx).locate(PanelKind::OutputLog, cx).is_some(),
    })
}

fn windows_json(cx: &App) -> Value {
    let workspace = Workspace::global(cx);
    let workspace = workspace.read(cx);
    Value::Array(
        workspace
            .windows()
            .iter()
            .map(|entry| {
                let panels: Vec<&str> = workspace::area_panels(entry.area.read(cx))
                    .into_iter()
                    .filter_map(|id| Panels::kind_of(id, cx))
                    .map(PanelKind::name)
                    .collect();
                json!({
                    "id": entry.id.as_u64(),
                    "main": entry.main,
                    "hwnd": entry.hwnd,
                    "maximized": entry.maximized,
                    "bounds": entry.bounds.map(bounds_json),
                    "client_rect": win32::client_rect(entry.hwnd).map(|(x, y, w, h)| json!([x, y, w, h])),
                    "panels": panels,
                })
            })
            .collect(),
    )
}

fn bounds_json(bounds: Bounds<Pixels>) -> Value {
    json!({
        "x": f32::from(bounds.origin.x),
        "y": f32::from(bounds.origin.y),
        "width": f32::from(bounds.size.width),
        "height": f32::from(bounds.size.height),
    })
}

/// Drop point for a zone of the panel `bounds` (window coordinates).
fn zone_point(bounds: Bounds<Pixels>, zone: &str) -> Result<gpui::Point<Pixels>> {
    let (fx, fy) = match zone {
        "center" => (0.5, 0.5),
        "left" => (0.05, 0.5),
        "right" => (0.95, 0.5),
        "top" => (0.5, 0.05),
        "bottom" => (0.5, 0.95),
        other => bail!("unknown zone {other:?}"),
    };
    Ok(point(
        bounds.origin.x + px(f32::from(bounds.size.width) * fx),
        bounds.origin.y + px(f32::from(bounds.size.height) * fy),
    ))
}

/// `"main"`, the id of a window or the name of a panel (its window).
/// What the `play.*` input methods send to the game.
fn play_input(method: &str, params: &Value) -> Result<oxide_protocol::editing::PlayInput> {
    use oxide_protocol::editing::PlayInput;
    if method == methods::PLAY_RELEASE {
        return Ok(PlayInput { steps: Vec::new(), release: true });
    }
    if method == methods::PLAY_SEQUENCE {
        return Ok(PlayInput { release: false, ..serde_json::from_value(json!({ "steps": params.get("steps") }))? });
    }
    let mut step = params.as_object().cloned().unwrap_or_default();
    // Whose game it is for: see `client_of`.
    step.remove("player");
    let what = method.trim_start_matches("play.");
    // A text that looks like a number or a word of JSON is still a text.
    if method == methods::PLAY_TEXT
        && let Some(text) = step.get_mut("text")
        && !text.is_string()
    {
        *text = Value::String(text.to_string());
    }
    if method == methods::PLAY_KEY
        && let Some(key) = step.get_mut("key")
        && key.is_number()
    {
        *key = Value::String(key.to_string());
    }
    step.insert("do".into(), what.into());
    Ok(PlayInput { steps: vec![serde_json::from_value(Value::Object(step))?], release: false })
}

pub(crate) fn target_hwnd(window: Option<&Value>, cx: &App) -> Result<isize> {
    let workspace = Workspace::global(cx);
    let workspace = workspace.read(cx);
    match window {
        None => workspace.main_entry().map(|entry| entry.hwnd).context("no main window"),
        Some(Value::String(name)) if name != "main" => {
            let panel = parse_panel(name)?;
            workspace
                .locate(panel, cx)
                .map(|entry| entry.hwnd)
                .with_context(|| format!("panel {name} is not open"))
        }
        Some(value) => {
            let id = window_id(value, cx)?;
            workspace.entry(id).map(|entry| entry.hwnd).context("no such window")
        }
    }
}

fn window_id(value: &Value, cx: &App) -> Result<WindowId> {
    let workspace = Workspace::global(cx);
    let workspace = workspace.read(cx);
    match value {
        Value::String(name) if name == "main" => workspace.main_entry().map(|entry| entry.id).context("no main window"),
        Value::Number(number) => {
            let id = WindowId::from(number.as_u64().context("window id must be a positive integer")?);
            workspace.entry(id).map(|entry| entry.id).context("no such window")
        }
        _ => bail!("window must be \"main\" or a window id from editor.windows"),
    }
}

fn parse_panel(name: &str) -> Result<PanelKind> {
    let normalized = name.trim().to_lowercase().replace([' ', '-'], "_");
    PanelKind::all()
        .find(|kind| kind.name() == normalized || kind.name().trim_start_matches("oxide.") == normalized)
        .with_context(|| {
            format!("unknown panel {name:?}: viewport, outliner, details, output_log, content_browser, import_settings, render_settings, lights, audio_mixer, particles, profiler, animation, landscape, console_variables, reference_viewer, live, outputs, find_in_project, track_timeline, level_settings, water, vertex_paint, players, ai_debugger, large_world")
        })
}

/// The documents: the scene (id 0) and the open ones, in the order of the bar.
fn documents_json(cx: &App) -> Value {
    let workspace = workspace::Workspace::global(cx);
    let workspace = workspace.read(cx);
    let active = workspace.active_document();
    let mut out = vec![json!({ "id": 0, "kind": "scene", "title": "Scene", "window": "main", "active": active.is_none() })];
    for doc in workspace.documents() {
        let (kind, extra) = match &doc.kind {
            workspace::documents::DocumentKind::Asset(path, asset) => {
                ("asset", json!({ "path": path, "asset_kind": crate::project::kind_key(*asset) }))
            }
            workspace::documents::DocumentKind::Tool(panel) => ("tool", json!({ "panel": panel.name() })),
        };
        let mut row = json!({
            "id": doc.id,
            "kind": kind,
            "title": doc.title().to_string(),
            "window": if doc.window.is_some() { "detached" } else { "main" },
            "active": active == Some(doc.id) || doc.window.is_some(),
        });
        if let (Value::Object(row), Value::Object(extra)) = (&mut row, extra) {
            row.extend(extra);
        }
        out.push(row);
    }
    Value::Array(out)
}

/// `id` (0 = scene), or `path` of an asset or `panel` of a tool.
fn document_param(params: &Value, cx: &App) -> Result<Option<workspace::documents::DocumentId>> {
    let workspace = workspace::Workspace::global(cx);
    let workspace = workspace.read(cx);
    if let Some(id) = params.get("id").and_then(Value::as_u64) {
        if id == 0 {
            return Ok(None);
        }
        return workspace.document(id).map(|doc| Some(doc.id)).with_context(|| format!("no document {id}; see document.list"));
    }
    let key = params
        .get("path")
        .or_else(|| params.get("panel"))
        .and_then(Value::as_str)
        .context("pass id, path or panel")?;
    if key == "scene" {
        return Ok(None);
    }
    let panel = parse_panel(key).ok().map(|panel| panel.name().to_owned());
    workspace
        .documents()
        .iter()
        .find(|doc| doc.key() == key || Some(doc.key()) == panel)
        .map(|doc| Some(doc.id))
        .with_context(|| format!("no open document {key:?}; see document.list"))
}

/// Opens an asset like a double click in the Content Browser: a scene in the
/// level (with unsaved changes `force` is needed), the rest in a document.
fn open_asset_or_scene(path: &str, params: &Value, cx: &mut App) -> Result<()> {
    let kind = {
        let state = crate::project::ProjectState::global(cx).read(cx);
        let open = state.current.as_ref().context("no project open")?;
        open.record(path).with_context(|| format!("no asset {path:?} in Content"))?.kind
    };
    let workspace = workspace::Workspace::global(cx);
    if kind == oxide_project::AssetKind::Scene {
        // Without windows to ask from: with unsaved changes force is needed.
        let session = Session::global(cx);
        let force = params.get("force").and_then(Value::as_bool) == Some(true);
        if session.read(cx).has_unsaved_changes() && !force {
            bail!("the current scene has unsaved changes: save it or pass force=true");
        }
        let file = crate::project::ProjectState::global(cx).read(cx).current.as_ref().context("no project open")?.content_dir().join(path);
        session.update(cx, |session, cx| session.load_scene(file, cx));
        workspace.update(cx, |workspace, cx| workspace.focus_document(None, cx));
    } else {
        workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.to_owned(), cx)).context("cannot open the document")?;
    }
    Ok(())
}

fn panel_param(params: &Value, key: &str) -> Result<PanelKind> {
    parse_panel(str_param(params, key)?)
}

/// A list of ids (`[1, 2]`); empty if missing.
fn ids_param(params: &Value, key: &str) -> Vec<u64> {
    params.get(key).and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_u64).collect()).unwrap_or_default()
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params.get(key).and_then(Value::as_str).with_context(|| format!("missing string parameter {key:?}"))
}

/// `entities` from the parameters, or the selection if missing.
fn entities_param(params: &Value, cx: &App) -> Result<Vec<u64>> {
    match params.get("entities") {
        Some(Value::Array(items)) => items.iter().map(|item| item.as_u64().context("entities must be ids")).collect(),
        Some(_) => bail!("entities must be an array of ids"),
        None => {
            let selection = Session::global(cx).read(cx).selection.clone();
            if selection.is_empty() {
                bail!("no entities given and nothing selected");
            }
            Ok(selection)
        }
    }
}

/// An entity given by `entity` or by its `name` in the level.
fn entity_param(params: &Value, session: &gpui::Entity<Session>, cx: &App) -> Result<u64> {
    let Some(name) = params.get("name").and_then(Value::as_str) else { return u64_param(params, "entity") };
    let found = session.read(cx).entities.iter().find(|row| row.name.as_deref() == Some(name)).map(|row| row.id);
    found.with_context(|| format!("no entity named {name:?} in the level"))
}

fn u64_param(params: &Value, key: &str) -> Result<u64> {
    params.get(key).and_then(Value::as_u64).with_context(|| format!("missing integer parameter {key:?}"))
}

fn gizmo_name(mode: GizmoMode) -> &'static str {
    match mode {
        GizmoMode::Translate => "translate",
        GizmoMode::Rotate => "rotate",
        GizmoMode::Scale => "scale",
    }
}

fn parse_level(name: &str) -> Result<Level> {
    Ok(match name {
        "trace" => Level::Trace,
        "debug" => Level::Debug,
        "info" => Level::Info,
        "warn" => Level::Warn,
        "error" => Level::Error,
        other => bail!("unknown level {other:?}"),
    })
}

fn log_json(index: usize, entry: &LogEntry) -> Value {
    json!({
        "index": index,
        "level": format!("{:?}", entry.level).to_lowercase(),
        "source": match entry.source { Source::Game => "game", Source::Editor => "editor", Source::Divider => "divider" },
        "time": entry.time,
        "text": entry.text,
    })
}

fn short_type(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

pub(crate) fn default_screenshot_path() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("oxide-editor-{stamp}.png"))
}

/// `#rrggbb` (or `rrggbb`) as sRGB channels from 0 to 1.
pub(crate) fn parse_hex_color(text: &str) -> Option<[f32; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok().map(|value| value as f32 / 255.0);
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// The folder of the open project and its `Content`.
fn project_folders(cx: &App) -> anyhow::Result<(PathBuf, PathBuf)> {
    let open = crate::project::ProjectState::global(cx).read(cx).current.as_ref().context("no project is open")?;
    Ok((open.project.root.clone(), open.content_dir()))
}

/// Where `scene.save` writes: `path` starts from `Content`, as in `level.open`; an
/// absolute one must be inside the project. Without this a relative path would
/// end up in the working folder of the game, which can be the installed engine.
fn level_to_save(root: &std::path::Path, content: &std::path::Path, path: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(path.ends_with(".scn.ron"), "`path`: a level (`.scn.ron`), from the Content folder");
    let asked = content.join(path.replace('\\', "/"));
    let mut clean = PathBuf::new();
    for part in asked.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            part => clean.push(part),
        }
    }
    // Windows does not tell upper from lower case in a path.
    let same = |a: std::path::Component, b: std::path::Component| {
        a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
    };
    for folder in [content, root] {
        let length = folder.components().count();
        if clean.components().count() > length && folder.components().zip(clean.components()).all(|(a, b)| same(a, b)) {
            return Ok(folder.join(clean.components().skip(length).collect::<PathBuf>()));
        }
    }
    anyhow::bail!("{path} is outside the project: a level is saved in {}", content.display())
}

#[cfg(test)]
mod save_tests {
    use std::path::{Path, PathBuf};

    fn save(path: &str) -> Result<PathBuf, String> {
        super::level_to_save(Path::new("C:/Games/Dungeon"), Path::new("C:/Games/Dungeon/Content"), path).map_err(|e| e.to_string())
    }

    #[test]
    fn a_relative_path_starts_from_the_content() {
        assert_eq!(save("levels/cave.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Content/levels/cave.scn.ron")));
        assert_eq!(save("levels\\cave.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Content/levels/cave.scn.ron")));
        assert_eq!(save("./levels/../cave.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Content/cave.scn.ron")));
    }

    #[test]
    fn an_absolute_path_inside_the_project_is_kept() {
        assert_eq!(save("C:/Games/Dungeon/Content/cave.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Content/cave.scn.ron")));
        assert_eq!(save("c:\\games\\dungeon\\content\\cave.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Content/cave.scn.ron")));
        assert_eq!(save("C:/Games/Dungeon/Saved/copy.scn.ron"), Ok(PathBuf::from("C:/Games/Dungeon/Saved/copy.scn.ron")));
    }

    #[test]
    fn a_path_outside_the_project_is_refused() {
        for path in ["C:/OxideEngine/cave.scn.ron", "../../cave.scn.ron", "C:/Games/Dungeon 2/Content/cave.scn.ron", "D:/cave.scn.ron"] {
            let error = save(path).unwrap_err();
            assert!(error.contains("outside the project"), "{path}: {error}");
        }
        assert!(save("levels/cave.txt").is_err());
    }
}

#[cfg(test)]
mod color_tests {
    #[test]
    fn hex_colors() {
        assert_eq!(super::parse_hex_color("#ff0080"), Some([1.0, 0.0, 128.0 / 255.0]));
        assert_eq!(super::parse_hex_color("00ff00"), Some([0.0, 1.0, 0.0]));
        assert_eq!(super::parse_hex_color("#fff"), None);
        assert_eq!(super::parse_hex_color("#gg0000"), None);
    }
}
