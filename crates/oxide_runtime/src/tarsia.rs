//! Integrazione di Tarsia (`.ox`) in `oxide_runtime`: registra `TarsiaPlugin`
//! e i metodi BRP `oxide.tarsia.reload` / `oxide.tarsia.rewind`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_remote::{OxideRemotePlugin, internal_error};
use oxide_tarsia::bevy_runtime::{TarsiaPlugin, TarsiaRuntime};
use serde_json::{Value, json};

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method("oxide.tarsia.reload", reload_method)
        .with_method("oxide.tarsia.rewind", rewind_method)
}

pub(crate) struct TarsiaGluePlugin;

impl Plugin for TarsiaGluePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(TarsiaPlugin);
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
