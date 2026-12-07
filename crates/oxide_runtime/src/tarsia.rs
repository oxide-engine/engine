//! Integrazione di Tarsia (`.ox`) in `oxide_runtime`: registra `TarsiaPlugin`,
//! carica automaticamente gli script da `Content/` all'avvio ed espone i metodi BRP
//! `oxide.tarsia.reload`, `oxide.tarsia.rewind` e `oxide.tarsia.inspect`.

use std::collections::HashSet;
use std::sync::Arc;

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_remote::{OxideRemotePlugin, internal_error};
use oxide_tarsia::bevy_runtime::{
    TarsiaFieldOverride, TarsiaNativeHooks, TarsiaPlugin, TarsiaRegistry, TarsiaRuntime,
    TarsiaSchedule, TarsiaScript, parse_override_value,
};
use serde_json::{Value, json};

use crate::assets::ProjectAssets;

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method("oxide.tarsia.reload", reload_method)
        .with_method("oxide.tarsia.rewind", rewind_method)
        .with_method("oxide.tarsia.inspect", inspect_method)
        .with_method("oxide.tarsia.set_field", set_field_method)
}

pub(crate) struct TarsiaGluePlugin;

impl Plugin for TarsiaGluePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(TarsiaPlugin)
            .add_systems(Startup, autoload_scripts)
            .add_systems(
                FixedUpdate,
                prepare_runtime_hooks
                    .after(TarsiaSchedule::PrepareCvars)
                    .before(TarsiaSchedule::StepScripts),
            )
            .add_systems(
                FixedUpdate,
                apply_nav_intents
                    .after(TarsiaSchedule::StepScripts)
                    .before(TarsiaSchedule::SyncColumns),
            );
    }
}

fn prepare_runtime_hooks(
    mut hooks: ResMut<TarsiaNativeHooks>,
    #[cfg(feature = "gameplay")] nav_entities: Query<(Entity, Option<&oxide_gameplay::nav::NavPath>), With<oxide_gameplay::nav::NavAgent>>,
    #[cfg(feature = "physics")] colliders: Query<(Entity, &GlobalTransform, &oxide_physics::components::Collider)>,
) {
    let mut ext_nav = HashSet::new();
    let mut ext_status = std::collections::HashMap::new();
    #[cfg(feature = "gameplay")]
    for (e, path) in &nav_entities {
        ext_nav.insert(e);
        if let Some(p) = path {
            let done = matches!(
                p.status,
                oxide_gameplay::nav::NavPathStatus::Arrived
                    | oxide_gameplay::nav::NavPathStatus::Unreachable
            );
            ext_status.insert(e, (done, p.goal.to_array()));
        }
    }
    hooks.external_nav_entities = ext_nav;
    hooks.external_nav_status = ext_status;

    #[cfg(feature = "physics")]
    {
        let boxes: Vec<(u64, [f32; 3], [f32; 3])> = colliders
            .iter()
            .filter_map(|(e, gt, col)| {
                let (scale, _, translation) = gt.to_scale_rotation_translation();
                let half = match *col {
                    oxide_physics::components::Collider::Cuboid { size } => size * 0.5 * scale.abs(),
                    oxide_physics::components::Collider::Sphere { radius } => Vec3::splat(radius) * scale.abs(),
                    oxide_physics::components::Collider::Capsule { radius, height }
                    | oxide_physics::components::Collider::Cylinder { radius, height } => {
                        Vec3::new(radius, height * 0.5, radius) * scale.abs()
                    }
                    oxide_physics::components::Collider::ConvexFromMesh
                    | oxide_physics::components::Collider::TrimeshFromMesh => return None,
                };
                Some((e.to_bits(), translation.to_array(), half.to_array()))
            })
            .collect();
        let boxes = Arc::new(boxes);
        hooks.raycast_any = Some(Arc::new(move |from, to, ignore| {
            boxes
                .iter()
                .filter(|(eid, _, _)| !ignore.contains(eid))
                .any(|(_, c, h)| segment_hits_aabb(from, to, *c, *h))
        }));
    }
}

fn apply_nav_intents(
    mut hooks: ResMut<TarsiaNativeHooks>,
    #[cfg(feature = "gameplay")] mut agents: Query<&mut oxide_gameplay::nav::NavAgent>,
) {
    #[cfg(feature = "gameplay")]
    for intent in hooks.pending_nav.drain(..) {
        if let Ok(mut agent) = agents.get_mut(intent.entity) {
            agent.speed = intent.speed;
            agent.destination = if intent.arrived {
                None
            } else {
                Some(intent.destination)
            };
        }
    }
    #[cfg(not(feature = "gameplay"))]
    hooks.pending_nav.clear();
}

#[cfg(feature = "physics")]
fn segment_hits_aabb(from: [f32; 3], to: [f32; 3], center: [f32; 3], half: [f32; 3]) -> bool {
    let mut tmin = 0.0f32;
    let mut tmax = 1.0f32;
    for i in 0..3 {
        let d = to[i] - from[i];
        let mn = center[i] - half[i];
        let mx = center[i] + half[i];
        if d.abs() < 1e-6 {
            if from[i] < mn || from[i] > mx {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (mn - from[i]) * inv;
            let mut t2 = (mx - from[i]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}

fn autoload_scripts(
    assets: Option<Res<ProjectAssets>>,
    mut runtime: ResMut<TarsiaRuntime>,
) {
    let Some(assets) = assets else { return };
    if let Some(content_dir) = assets.content_dir() {
        match runtime.load_content_dir(content_dir) {
            Ok(n) if n > 0 => info!("Tarsia: caricati {n} componenti/sistemi da {}", content_dir.display()),
            Ok(_) => {}
            Err(errs) => warn!("Tarsia: errori caricamento iniziale: {}", errs.join("; ")),
        }
    } else if assets.contains("tarsia.oxbc") {
        match assets.read("tarsia.oxbc") {
            Ok(bytes) => match runtime.load_oxbc_bytes(&bytes) {
                Ok(n) if n > 0 => info!("Tarsia: caricati {n} componenti/sistemi da tarsia.oxbc"),
                Ok(_) => {}
                Err(err) => warn!("Tarsia: errore caricamento tarsia.oxbc: {err}"),
            },
            Err(err) => warn!("Tarsia: lettura tarsia.oxbc fallita: {err}"),
        }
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
        "dynamic_components": runtime.dynamic_components.keys().cloned().collect::<Vec<_>>(),
        "history_ticks": runtime.history.len(),
        "instances": instances,
        "errors": errors,
        "registry": registry,
    }))
}

fn set_field_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params = params.ok_or_else(|| internal_error("Mancano i parametri {entity, field, value}"))?;
    let entity_bits = params
        .get("entity")
        .and_then(Value::as_u64)
        .ok_or_else(|| internal_error("Campo `entity` mancante"))?;
    let field_name = params
        .get("field")
        .and_then(Value::as_str)
        .ok_or_else(|| internal_error("Campo `field` mancante"))?
        .to_string();
    let value_str = params
        .get("value")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| params.get("value").map(|v| v.to_string()))
        .ok_or_else(|| internal_error("Campo `value` mancante"))?;

    let entity = Entity::try_from_bits(entity_bits)
        .filter(|e| world.get_entity(*e).is_ok())
        .ok_or_else(|| internal_error(format!("Entità {entity_bits} inesistente")))?;

    if let Some(mut script) = world.get_mut::<TarsiaScript>(entity) {
        if let Some(ov) = script.overrides.iter_mut().find(|o| o.name == field_name) {
            ov.value = value_str.clone();
        } else {
            script.overrides.push(TarsiaFieldOverride {
                name: field_name.clone(),
                value: value_str.clone(),
            });
        }
    }

    let mut applied_runtime = false;
    let mut rt = world.resource_mut::<TarsiaRuntime>();
    if let Some(inst) = rt.instances.get_mut(&entity) {
        if let Some(cur) = inst.fields.get_mut(&field_name) {
            if let Some(parsed) = parse_override_value(&value_str, cur) {
                *cur = parsed;
                applied_runtime = true;
            }
        }
    }

    Ok(json!({
        "ok": true,
        "entity": entity_bits,
        "field": field_name,
        "value": value_str,
        "applied_runtime": applied_runtime,
    }))
}
