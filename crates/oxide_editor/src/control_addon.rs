//! `addon.*`, `task.*` and the commands of the add-ons in the control API.

use crate::addons::{self, Health, Spot, window};
use crate::control::Step;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use serde_json::{Map, Value, json};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::Duration;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::COMMAND_RUN => return run(params, cx),
        methods::ADDON_LIST => Ok(Step::Done(list(cx))),
        methods::ADDON_OPEN => open(params, cx),
        methods::ADDON_ENABLE => id(params, cx).and_then(|id| {
            let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            store(cx)?.set_enabled(&id, enabled)?;
            addons::refresh(cx);
            one(&id, cx)
        }),
        methods::ADDON_RESTART => id(params, cx).and_then(|id| {
            addons::restart(&id, cx);
            one(&id, cx)
        }),
        methods::ADDON_STOP => id(params, cx).and_then(|id| {
            addons::halt(&id, cx);
            one(&id, cx)
        }),
        methods::ADDON_LOG => id(params, cx).map(|id| {
            let count = params.get("count").and_then(Value::as_u64).unwrap_or(100) as usize;
            let lines: Vec<String> = addons::global(cx).read(cx).log(&id).cloned().collect();
            Step::Done(json!(lines[lines.len().saturating_sub(count)..]))
        }),
        methods::ADDON_SETTINGS => settings(params, cx),
        methods::ADDON_VIEW => view(params, cx),
        methods::ADDON_EVENT => event(params, cx),
        methods::ADDON_DOWNLOADS => downloads(params, cx),
        methods::TASK_LIST => Ok(Step::Done(json!(addons::global(cx).read(cx).tasks().collect::<Vec<_>>()))),
        methods::TASK_WAIT => wait(params, cx),
        methods::TASK_CANCEL => task(params).and_then(|task| {
            addons::cancel_task(task, cx)?;
            Ok(Step::Done(json!({ "task": task })))
        }),
        _ => return None,
    };
    Some(result)
}

fn id(params: &Value, cx: &App) -> Result<String> {
    let given = params.get("addon").and_then(Value::as_str).context("missing string parameter \"addon\"")?;
    let hub = addons::global(cx).read(cx);
    if hub.addon(given).is_some() {
        return Ok(given.to_owned());
    }
    // The last part is enough, if it is of one alone.
    let mut found = hub.list().iter().filter(|addon| addon.id.rsplit('.').next() == Some(given));
    match (found.next(), found.next()) {
        (Some(addon), None) => Ok(addon.id.clone()),
        _ => bail!("the add-on {given:?} is not installed; see addon.list"),
    }
}

fn store(cx: &App) -> Result<oxide_addon_host::Store> {
    addons::global(cx).read(cx).store().cloned().context("no folder for the add-ons")
}

fn task(params: &Value) -> Result<u64> {
    params.get("task").and_then(Value::as_u64).context("missing integer parameter \"task\"")
}

fn health(health: Health) -> (&'static str, Option<String>) {
    match health {
        Health::Missing => ("missing", None),
        Health::Off => ("off", None),
        Health::Broken(error) => ("broken", Some(error)),
        Health::Idle => ("idle", None),
        Health::Starting => ("starting", None),
        Health::Running => ("running", None),
        Health::NotAnswering => ("not_answering", None),
        Health::Stopped(last) => ("stopped", Some(last)),
        Health::Halted => ("halted", None),
    }
}

fn describe(addon: &oxide_addon_host::Addon, cx: &App) -> Value {
    let hub = addons::global(cx).read(cx);
    let (state, problem) = health(hub.health(&addon.id));
    let manifest = addon.manifest.as_ref().ok();
    json!({
        "addon": addon.id,
        "name": addon.name(),
        "version": manifest.map(|manifest| &manifest.version),
        "update": hub.update_of(&addon.id),
        "folder": addon.folder,
        "linked": addon.is_linked(),
        "state": state,
        "problem": problem,
        "pid": hub.pid(&addon.id),
        "panels": manifest.map(|manifest| manifest.panels.iter().map(|panel| format!("{}/{}", addon.id, panel.id)).collect::<Vec<_>>()),
        "commands": manifest.map(|manifest| manifest.commands.iter().map(|command| format!("{}.{}", addon.id, command.id)).collect::<Vec<_>>()),
        "documents": manifest.map(|manifest| manifest.assets.iter().map(|asset| format!("{}.oxdoc", asset.id)).collect::<Vec<_>>()),
    })
}

fn list(cx: &App) -> Value {
    addons::global(cx).read(cx).list().iter().map(|addon| describe(addon, cx)).collect()
}

fn one(id: &str, cx: &App) -> Result<Step> {
    let addon = addons::global(cx).read(cx).addon(id).context("it is gone")?;
    Ok(Step::Done(describe(addon, cx)))
}

fn open(params: &Value, cx: &mut App) -> Result<Step> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    if let Some(file) = text("file") {
        window::free_to_ask(cx)?;
        window::ask_install(window::Origin::File(file.into()), cx);
        return Ok(Step::Done(json!("the user is asked")));
    }
    if let Some(address) = text("address") {
        window::free_to_ask(cx)?;
        window::ask_install(window::Origin::Address(address), cx);
        return Ok(Step::Done(json!("the user is asked")));
    }
    let addon = if params.get("addon").is_some() { Some(id(params, cx)?) } else { None };
    window::open(addon, cx);
    Ok(Step::Done(json!("open")))
}

fn settings(params: &Value, cx: &mut App) -> Result<Step> {
    let id = id(params, cx)?;
    if let Some(setting) = params.get("setting").and_then(Value::as_str) {
        let value = params.get("value").context("`value` is missing: null goes back to the default")?;
        store(cx)?.set_setting(&id, setting, (!value.is_null()).then(|| value.clone()))?;
        addons::refresh(cx);
    }
    let addon = addons::global(cx).read(cx).addon(&id).context("it is gone")?;
    let manifest = addon.manifest.as_ref().map_err(|error| anyhow!("{error}"))?;
    Ok(Step::Done(json!({ "values": addon.settings(), "settings": manifest.settings })))
}

fn spot(params: &Value, cx: &App) -> Result<Spot> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(Spot { addon: id(params, cx)?, panel: text("panel").context("missing string parameter \"panel\"")?, document: text("document") })
}

fn view(params: &Value, cx: &App) -> Result<Step> {
    let hub = addons::global(cx).read(cx);
    if params.get("panel").is_none() {
        let id = id(params, cx)?;
        let open: Vec<Value> = hub.views_of(&id).map(|spot| json!({ "panel": spot.panel, "document": spot.document })).collect();
        return Ok(Step::Done(json!(open)));
    }
    let spot = spot(params, cx)?;
    let view = hub.view(&spot).with_context(|| {
        let open: Vec<String> = hub.views_of(&spot.addon).map(|spot| format!("{}{}", spot.panel, spot.document.as_ref().map(|document| format!(" of {document}")).unwrap_or_default())).collect();
        format!("the panel is not open; open now: {}", if open.is_empty() { "none (see panel.show)".to_owned() } else { open.join(", ") })
    })?;
    Ok(Step::Done(view.to_value()))
}

fn event(params: &Value, cx: &mut App) -> Result<Step> {
    let spot = spot(params, cx)?;
    let element = params.get("element").and_then(Value::as_str).context("missing string parameter \"element\"")?.to_owned();
    let view = addons::global(cx).read(cx).view(&spot).context("the panel is not open: see addon.view")?;
    let target = view.find(&element).with_context(|| format!("the panel has no element \"{element}\""))?;
    let event = params.get("event").and_then(Value::as_str).unwrap_or("click").to_owned();
    if let oxide_protocol::addon::Element::Button(button) = target
        && !button.disabled.is_empty()
    {
        bail!("the button cannot be used: {}", button.disabled);
    }
    let done = params.get("done").and_then(Value::as_bool).unwrap_or(true);
    addons::event(&spot, &element, &event, params.get("value").cloned().unwrap_or_default(), done, cx);
    Ok(Step::Done(json!("told")))
}

fn downloads(params: &Value, cx: &mut App) -> Result<Step> {
    let id = id(params, cx)?;
    if let Some(download) = params.get("download").and_then(Value::as_str) {
        match params.get("action").and_then(Value::as_str) {
            Some("pause") => addons::pause_download(&id, download, cx),
            Some("start") => {
                let addon = addons::global(cx).read(cx).addon(&id).context("it is gone")?;
                let manifest = addon.manifest.as_ref().map_err(|error| anyhow!("{error}"))?;
                let def = manifest.downloads.iter().find(|def| def.id == download).with_context(|| format!("no download \"{download}\""))?;
                if addon.licenses_to_accept(def)?.is_empty() {
                    addons::start_download(&id, download, cx)?;
                } else {
                    window::need_download(&id, download, cx)?;
                    return Ok(Step::Done(json!("the user is asked to accept the licences")));
                }
            }
            Some(other) => bail!("unknown action {other:?}: start or pause"),
            None => {}
        }
    }
    Ok(Step::Done(json!(addons::global(cx).read(cx).downloads(&id))))
}

/// The command of an add-on; `None`: one of the editor.
fn run(params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let command = params.get("command").and_then(Value::as_str)?.to_owned();
    crate::actions::find(&command)?.addon()?;
    Some((|| {
        let mut args = match params.get("args") {
            Some(Value::Object(args)) => args.clone(),
            Some(_) => bail!("`args` must be an object"),
            None => Map::new(),
        };
        // From the command line they are easier next to the command.
        for (name, value) in params.as_object().into_iter().flatten() {
            if !["command", "args", "wait"].contains(&name.as_str()) {
                args.insert(name.clone(), value.clone());
            }
        }
        let wait = params.get("wait").and_then(Value::as_bool).unwrap_or(false);
        let (sender, answer) = sync_channel(1);
        let task = addons::run_command(&command, args, Some(sender), cx)?;
        // An answer that comes at once is given also without `wait`.
        let patience = Duration::from_secs(if wait { 24 * 60 * 60 } else { 1 });
        Ok(Step::Offload {
            work: Box::new(move || match answer.recv_timeout(patience) {
                Ok(result) => result.map_err(anyhow::Error::msg),
                Err(RecvTimeoutError::Timeout) => Ok(json!({ "task": task })),
                Err(RecvTimeoutError::Disconnected) => bail!("the editor is closing"),
            }),
            after: None,
        })
    })())
}

fn wait(params: &Value, cx: &mut App) -> Result<Step> {
    let task = task(params)?;
    let patience = Duration::from_secs_f64(params.get("timeout").and_then(Value::as_f64).unwrap_or(600.).clamp(0., 86_400.));
    let (sender, answer) = sync_channel(1);
    addons::global(cx).update(cx, |hub, _| hub.wait_for(task, sender))?;
    Ok(Step::Offload {
        work: Box::new(move || match answer.recv_timeout(patience) {
            Ok(result) => result.map_err(anyhow::Error::msg),
            Err(RecvTimeoutError::Timeout) => bail!("the task {task} is not over yet"),
            Err(RecvTimeoutError::Disconnected) => bail!("the editor is closing"),
        }),
        after: None,
    })
}
