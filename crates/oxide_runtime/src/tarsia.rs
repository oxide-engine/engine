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
        .with_method(oxide_protocol::editing::methods::TARSIA_FIELDS, fields_method)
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
                apply_changed_overrides.before(TarsiaSchedule::StepScripts),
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

/// Overrides edited after the instance started (Details, undo, a drag in
/// progress) reach the running script: changed ones are parsed into the
/// field, removed ones put the script's default back.
fn apply_changed_overrides(
    scripts: Query<(Entity, Ref<TarsiaScript>)>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut applied: Local<std::collections::HashMap<Entity, Vec<TarsiaFieldOverride>>>,
) {
    for (entity, script) in &scripts {
        let previous = applied.get(&entity);
        if !script.is_changed() && previous.is_some() {
            continue;
        }
        let previous = previous.cloned().unwrap_or_default();
        if previous == script.overrides {
            applied.insert(entity, script.overrides.clone());
            continue;
        }
        let defaults = runtime
            .resolve_unit(&script.script, &script.component)
            .map(|unit| unit.fields.iter().map(|field| (field.name.clone(), field.default.clone())).collect::<Vec<_>>())
            .unwrap_or_default();
        if let Some(instance) = runtime.instances.get_mut(&entity) {
            for old in previous.iter().filter(|old| !script.overrides.iter().any(|new| new.name == old.name)) {
                if let (Some(current), Some((_, default))) = (instance.fields.get_mut(&old.name), defaults.iter().find(|(name, _)| *name == old.name)) {
                    *current = default.clone();
                }
            }
            for new in script.overrides.iter().filter(|new| !previous.contains(new)) {
                if let Some(current) = instance.fields.get_mut(&new.name)
                    && let Some(parsed) = parse_override_value(&new.value, current)
                {
                    *current = parsed;
                }
            }
        }
        applied.insert(entity, script.overrides.clone());
    }
    let alive: std::collections::HashSet<Entity> = scripts.iter().map(|(entity, _)| entity).collect();
    applied.retain(|entity, _| alive.contains(entity));
}

/// The editable fields of an entity's script, for the Details panel: public
/// fields in declaration order, with type, doc comment, `@unit`, `@range`,
/// the script's default and the value now.
fn fields_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let entity_bits = params
        .as_ref()
        .and_then(|params| params.get("entity"))
        .and_then(Value::as_u64)
        .ok_or_else(|| internal_error("missing `entity`"))?;
    let entity = Entity::try_from_bits(entity_bits)
        .filter(|entity| world.get_entity(*entity).is_ok())
        .ok_or_else(|| internal_error(format!("no entity {entity_bits}")))?;
    let script = world.get::<TarsiaScript>(entity).cloned().ok_or_else(|| internal_error("the entity has no TarsiaScript"))?;
    let runtime = world.resource::<TarsiaRuntime>();
    let Some(unit) = runtime.resolve_unit(&script.script, &script.component) else {
        return Ok(json!({ "script": script.script, "component": Value::Null, "fields": [] }));
    };
    let current = runtime.instances.get(&entity);
    let fields: Vec<Value> = unit
        .fields
        .iter()
        .filter(|field| !field.is_private)
        .map(|field| {
            let value = current.and_then(|instance| instance.fields.get(&field.name)).unwrap_or(&field.default);
            json!({
                "name": field.name,
                "kind": value_kind(&field.default),
                "doc": field.doc,
                "unit": field.unit,
                "range": field.range.map(|(min, max)| [min, max]),
                "default": value_text(&field.default),
                "value": value_text(value),
                "overridden": script.overrides.iter().any(|over| over.name == field.name),
            })
        })
        .collect();
    Ok(json!({ "script": script.script, "component": unit.name, "fields": fields }))
}

/// The kind of a field for the editor: the controls it gets.
fn value_kind(value: &oxide_tarsia::vm::Value) -> &'static str {
    use oxide_tarsia::vm::Value as V;
    match value {
        V::Bool(_) => "bool",
        V::Int(_) => "int",
        V::Float(_) => "float",
        V::Duration(_) => "duration",
        V::Angle(_) => "angle",
        V::String(_) => "string",
        V::Vec3(_) => "vec3",
        _ => "other",
    }
}

/// A value as the text an override holds (`parse_override_value` reads it back).
fn value_text(value: &oxide_tarsia::vm::Value) -> String {
    use oxide_tarsia::vm::Value as V;
    let number = |value: f32| {
        let text = format!("{value:.4}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        if text.is_empty() || text == "-" { "0".to_owned() } else { text.to_owned() }
    };
    match value {
        V::Bool(on) => on.to_string(),
        V::Int(value) => value.to_string(),
        V::Float(value) | V::Duration(value) | V::Angle(value) => number(*value),
        V::String(text) => text.clone(),
        V::Vec3([x, y, z]) => format!("{}, {}, {}", number(*x), number(*y), number(*z)),
        V::None | V::Void => "none".to_owned(),
        V::List(items) => format!("[{} items]", items.len()),
        other => format!("{other:?}"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_tarsia::vm::Value as V;

    #[test]
    fn override_sync_has_valid_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(apply_changed_overrides);
        system.initialize(&mut world);
    }

    #[test]
    fn values_read_back_as_overrides() {
        assert_eq!(value_text(&V::Float(3.3)), "3.3");
        assert_eq!(value_text(&V::Float(7.0)), "7");
        assert_eq!(value_text(&V::Int(-2)), "-2");
        assert_eq!(value_text(&V::Vec3([1.0, 0.5, -2.0])), "1, 0.5, -2");
        for value in [V::Float(3.3), V::Bool(true), V::Int(4), V::Vec3([1.0, 2.0, 3.0]), V::String("a b".into())] {
            assert_eq!(parse_override_value(&value_text(&value), &value), Some(value.clone()), "{value:?}");
        }
        assert_eq!(value_kind(&V::Duration(1.0)), "duration");
        assert_eq!(value_kind(&V::List(Vec::new())), "other");
    }
}
