//! Control API of actors (`actor.*`): the ones of the project, their instances in the level,
//! and the window of an actor, edited as with the mouse and with its undo.

use crate::actor_window::{self, ActorEditor};
use crate::control::Step;
use crate::session::Session;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, Context, Entity};
use oxide_axes::glam::Vec3;
use oxide_protocol::actors::{self, ActorList, ActorTree};
use oxide_protocol::editing::{EntityId, EntityKind};
use oxide_protocol::editor_control::methods;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// The game has to load what an actor is made of.
const DONE_TIMEOUT: Duration = Duration::from_secs(60);

/// A new file has to be found, imported and read by the game.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// `Some` if the method belongs here.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    method.starts_with("actor.").then(|| run(method, params, cx))
}

fn optional<T: DeserializeOwned>(params: &Value, name: &str) -> Result<Option<T>> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone()).map(Some).with_context(|| format!("wrong {name}")),
    }
}

fn required<T: DeserializeOwned>(params: &Value, name: &str) -> Result<T> {
    optional(params, name)?.with_context(|| format!("{name} required"))
}

fn path_of(params: &Value) -> Result<String> {
    let path = required::<String>(params, "path")?.replace('\\', "/");
    ensure!(actors::is_actor_file(&path), "{path} is not an actor (.{})", actors::EXTENSION);
    Ok(path)
}

fn editor(params: &Value, cx: &mut App) -> Result<Entity<ActorEditor>> {
    let path = path_of(params)?;
    if let Some(editor) = actor_window::editor_for(&path) {
        return Ok(editor);
    }
    let workspace = Workspace::try_global(cx).context("no project is open")?;
    workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
    Ok(actor_window::ensure_editor(&path, cx))
}

fn state(editor: &ActorEditor) -> Value {
    json!({
        "path": editor.doc.path,
        "dirty": editor.doc.is_dirty(),
        "can_undo": editor.doc.can_undo(),
        "can_redo": editor.doc.can_redo(),
        "selection": editor.selection,
        "root": editor.tree.root,
        "objects": editor.tree.objects,
        "error": editor.error(),
    })
}

/// Asks something of the window; the answer comes when the game has done it.
fn command(params: &Value, cx: &mut App, ask: impl FnOnce(&mut ActorEditor, &mut Context<ActorEditor>) -> Result<()> + 'static) -> Result<Step> {
    let editor = editor(params, cx)?;
    let (done, answer) = channel();
    editor.update(cx, |editor, cx| editor.ask(ask, done, cx));
    let path = path_of(params)?;
    Ok(Step::Finish {
        work: Box::new(move || {
            answer.recv_timeout(DONE_TIMEOUT).context("the actor did not answer in time")??;
            Ok(Value::Null)
        }),
        finish: Box::new(move |_, cx| {
            let editor = actor_window::editor_for(&path).context("the actor has been closed")?;
            Ok(state(editor.read(cx)))
        }),
    })
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Step> {
    let session = Session::global(cx);
    // The objects a command is about: the selected ones if it does not say.
    let entities: Option<Vec<u64>> = optional(params, "entities")?;
    match method {
        methods::ACTOR_LIST => Ok(Step::Done(serde_json::to_value(&session.read(cx).actors)?)),
        methods::ACTOR_CREATE => {
            let path = path_of(params)?;
            let taken = crate::asset_actions::open(cx)?.join(&path).exists();
            ensure!(!taken, "{path} exists already");
            match (entities, optional::<String>(params, "base")?) {
                (Some(_), Some(_)) => bail!("a variant is made from its base: entities and base do not go together"),
                (Some(entities), None) => {
                    ensure!(!entities.is_empty(), "no entities");
                    session.update(cx, |session, cx| session.create_actor(entities, path.clone(), cx));
                }
                (None, base) => {
                    let text = crate::actors::new_text(crate::actors::label(&path), base.as_deref());
                    crate::actors::write(&path, &text, cx)?;
                    session.update(cx, |session, cx| session.refresh_actors(cx));
                }
            }
            // It can be used as soon as the game has read it.
            let client = session.read(cx).client();
            let work = move || {
                let end = Instant::now() + READ_TIMEOUT;
                while let Some(client) = &client
                    && !client.call_as::<ActorList>(actors::methods::LIST, json!({}))?.actors.iter().any(|entry| entry.actor == path)
                {
                    ensure!(Instant::now() < end, "{path} is written, but the level does not know it yet");
                    std::thread::sleep(Duration::from_millis(100));
                }
                Ok(json!({ "path": path }))
            };
            Ok(Step::Offload { work: Box::new(work), after: None })
        }
        methods::ACTOR_TREE => {
            let request = EntityId { entity: required(params, "entity")? };
            let client = session.read(cx).client().context("the level is not loaded yet")?;
            Ok(Step::Offload { work: Box::new(move || Ok(serde_json::to_value(client.call_as::<ActorTree>(actors::methods::TREE, request)?)?)), after: None })
        }
        methods::ACTOR_RESET => {
            let (entity, component) = (required(params, "entity")?, optional(params, "component")?);
            session.update(cx, |session, cx| session.reset_actor(entity, component, cx));
            Ok(Step::Done(json!({ "entity": entity })))
        }
        methods::ACTOR_APPLY => {
            let entity = required(params, "entity")?;
            session.update(cx, |session, cx| session.apply_actor(entity, cx))?;
            Ok(Step::Done(json!({ "entity": entity })))
        }
        methods::ACTOR_UNPACK => {
            let entity = required(params, "entity")?;
            session.update(cx, |session, cx| session.unpack_actor(entity, cx));
            Ok(Step::Done(json!({ "entity": entity })))
        }
        methods::ACTOR_OPEN => {
            let (path, workspace) = (path_of(params)?, Workspace::try_global(cx).context("no project is open")?);
            workspace.update(cx, |workspace, cx| workspace.open_asset_document(path, cx));
            command(params, cx, |_, _| Ok(()))
        }
        methods::ACTOR_SELECT => {
            let entities = entities.context("entities required")?;
            command(params, cx, move |editor, cx| {
                editor.select(entities, cx);
                Ok(())
            })
        }
        methods::ACTOR_ADD => {
            let (kind, asset): (Option<String>, Option<String>) = (optional(params, "kind")?, optional(params, "asset")?);
            let (parent, position) = (optional(params, "parent")?, optional::<[f32; 3]>(params, "position")?);
            command(params, cx, move |editor, cx| {
                match (kind, asset) {
                    (Some(kind), None) => {
                        let kind = EntityKind::from_key(&kind).with_context(|| format!("unknown kind {kind:?}"))?;
                        editor.add(kind, parent, position, cx);
                    }
                    (None, Some(asset)) => editor.add_asset(asset, parent, position, cx),
                    _ => bail!("kind or asset required"),
                }
                Ok(())
            })
        }
        methods::ACTOR_DUPLICATE | methods::ACTOR_DELETE => {
            let duplicate = method == methods::ACTOR_DUPLICATE;
            command(params, cx, move |editor, cx| {
                if let Some(entities) = entities {
                    editor.select(entities, cx);
                }
                if duplicate { editor.duplicate(cx) } else { editor.delete(cx) }
                Ok(())
            })
        }
        methods::ACTOR_RENAME => {
            let (entity, name) = (required(params, "entity")?, required(params, "name")?);
            command(params, cx, move |editor, cx| {
                editor.rename(entity, name, cx);
                Ok(())
            })
        }
        methods::ACTOR_REPARENT => {
            let (entities, parent) = (entities.context("entities required")?, required(params, "parent")?);
            command(params, cx, move |editor, cx| {
                editor.reparent(entities, parent, cx);
                Ok(())
            })
        }
        methods::ACTOR_MOVE => {
            #[derive(serde::Deserialize)]
            struct Turn {
                axis: [f32; 3],
                degrees: f32,
            }
            let turn = optional::<Turn>(params, "turn")?;
            let change = actor_window::gizmo::Change {
                by: optional::<[f32; 3]>(params, "by")?.map_or(Vec3::ZERO, Vec3::from),
                turn: turn.map(|turn| (Vec3::from(turn.axis), turn.degrees.to_radians())),
                scale: optional::<[f32; 3]>(params, "scale")?.map(Vec3::from),
            };
            command(params, cx, move |editor, cx| {
                if let Some(entities) = entities {
                    editor.select(entities, cx);
                }
                editor.move_objects(change, true, cx);
                Ok(())
            })
        }
        methods::ACTOR_VIEW => {
            let (yaw, pitch, distance, floor) = (optional(params, "yaw")?, optional(params, "pitch")?, optional(params, "distance")?, optional(params, "floor")?);
            let frame: Option<String> = optional(params, "frame")?;
            command(params, cx, move |editor, cx| {
                match frame.as_deref() {
                    None => {}
                    Some("all") => editor.view.show_all(),
                    Some("selected") => editor.frame(cx),
                    Some(other) => bail!("frame is \"all\" or \"selected\", not {other:?}"),
                }
                let view = &mut editor.view;
                (view.yaw, view.pitch) = (yaw.unwrap_or(view.yaw), pitch.unwrap_or(view.pitch));
                view.distance = distance.or(view.distance);
                view.floor = floor.unwrap_or(view.floor);
                view.touch();
                cx.notify();
                Ok(())
            })
        }
        methods::ACTOR_UNDO | methods::ACTOR_REDO | methods::ACTOR_SAVE | methods::ACTOR_REVERT => {
            let run = match method {
                methods::ACTOR_UNDO => ActorEditor::undo,
                methods::ACTOR_REDO => ActorEditor::redo,
                methods::ACTOR_SAVE => ActorEditor::save,
                _ => ActorEditor::revert,
            };
            command(params, cx, move |editor, cx| {
                run(editor, cx);
                Ok(())
            })
        }
        _ => bail!("unknown method {method:?}; see command.list"),
    }
}
