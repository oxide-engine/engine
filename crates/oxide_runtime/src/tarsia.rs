//! Integrazione di Tarsia (`.ox`) in `oxide_runtime`: registra `TarsiaPlugin`,
//! carica automaticamente gli script da `Content/` all'avvio ed espone i metodi BRP
//! `oxide.tarsia.reload`, `oxide.tarsia.rewind` e `oxide.tarsia.inspect`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_remote::{OxideRemotePlugin, internal_error};
use oxide_tarsia::bevy_runtime::{TarsiaPlugin, TarsiaRegistry, TarsiaRuntime};
use serde_json::{Value, json};

use crate::assets::ProjectAssets;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method("oxide.tarsia.reload", reload_method)
        .with_method("oxide.tarsia.rewind", rewind_method)
        .with_method("oxide.tarsia.inspect", inspect_method)
}

pub(crate) struct TarsiaGluePlugin;

impl Plugin for TarsiaGluePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(TarsiaPlugin)
            .add_systems(Startup, autoload_scripts);
    }
}

fn autoload_scripts(
    assets: Option<Res<ProjectAssets>>,
    mut runtime: ResMut<TarsiaRuntime>,
) {
    let Some(assets) = assets else { return };
    let Some(content_dir) = assets.content_dir() else { return };
    match runtime.load_content_dir(content_dir) {
        Ok(n) if n > 0 => info!("Tarsia: caricati {n} componenti/sistemi da {}", content_dir.display()),
        Ok(_) => {}
        Err(errs) => warn!("Tarsia: errori caricamento iniziale: {}", errs.join("; ")),
    }
}

fn reload_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params = params.ok_or_else(|| internal_error("Mancano i parametri {script, source}"))?;
    let script = params
        .get("script")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("Campo `script` mancante"))?
        .to_string();
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("Campo `source` mancante"))?
        .to_string();

    let mut runtime = world.resource_mut::<TarsiaRuntime>();
    match runtime.reload_source(&script, &source) {
        Ok(units) => Ok(json!({ "ok": true, "units": units, "script": script })),
        Err(errors) => Err(internal_error(format!(
            "Errore di compilazione Tarsia in {script}: {}",
            errors.join("; ")
        ))),
    }
}

fn rewind_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let ticks = params
        .as_ref()
        .and_then(|p| p.get("ticks"))
        .and_then(Value::as_u64)
        .unwrap_or(1) as usize;
    let mut runtime = world.resource_mut::<TarsiaRuntime>();
    let ok = runtime.rewind(ticks);
    Ok(json!({ "ok": ok, "ticks": ticks }))
}

fn inspect_method(_: In<Option<Value>>, world: &mut World) -> BrpResult {
    let runtime = world.resource::<TarsiaRuntime>();
    let registry = world.resource::<TarsiaRegistry>();

    let instances: Vec<Value> = runtime
        .instances
        .iter()
        .map(|(entity, inst)| {
            json!({
                "entity": entity.to_bits(),
                "state_id": inst.state_id,
                "pc": inst.pc,
                "wait_remaining": inst.wait_remaining,
                "waiting_forever": inst.waiting_forever,
                "fields": inst.fields,
            })
        })
        .collect();

    let errors: Vec<Value> = runtime
        .last_errors
        .iter()
        .map(|(e, msg)| json!({ "entity": e.to_bits(), "error": msg }))
        .collect();

    Ok(json!({
        "units": runtime.units.keys().cloned().collect::<Vec<_>>(),
        "history_ticks": runtime.history.len(),
        "instances": instances,
        "errors": errors,
        "registry": registry,
    }))
}
