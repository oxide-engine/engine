//! Scripts in a match. They run on the server, which has the whole world: who writes them
//! writes nothing about the network.
//!
//! - The fields that other scripts may read (those without `private`) reach every machine.
//! - What a script asks of the camera, of the controls and of the music (`camera.view`,
//!   `controls.player`, `music.play`) happens on every machine: a scene that begins, begins
//!   for everybody.
//! - In a saved world a script goes on from the very instruction it was at, in the middle of a
//!   wait too. If its code has changed since, it keeps its fields and starts its first state.

use bevy::prelude::*;
use oxide_net::online::SessionEnded;
use oxide_net::online::replicon::{postcard, postcard_utils};
use oxide_net::online::replicon::prelude::*;
use oxide_net::{ObjectId, Role, ShareAppExt, has_authority};
use oxide_tarsia::bevy_runtime::{TarsiaNativeHooks, TarsiaRuntime, TarsiaSchedule, TarsiaScript};
use oxide_tarsia::bytecode::CompiledUnit;
use oxide_tarsia::vm::{TaskInstance, Value};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::tarsia::ToldCalls;

/// The fields of a script, as the others are told of them.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct ScriptFields {
    component: String,
    /// `Vec<(String, Value)>`; an entity in it is its [`ObjectId`].
    values: Vec<u8>,
}

/// Where a script is, for a saved world.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct SavedScript {
    component: String,
    /// Of its code: other instructions cannot go on from there.
    code: u64,
    /// The `TaskInstance` as JSON; an entity in it is its [`ObjectId`].
    state: String,
}

/// The same of the scripts that are not on any object (`system`).
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct SavedSystems {
    systems: Vec<SavedScript>,
}

/// The scripts are being written down, not read.
#[derive(Resource)]
struct Writing;

/// A function that a script called on the server, for every machine.
#[derive(Message, Serialize, Deserialize, Clone, Debug)]
struct Called {
    function: String,
    args: Vec<Value>,
}

pub(super) fn plugin(app: &mut App) {
    app.share::<TarsiaScript>()
        .share_too::<ScriptFields>()
        .register_type::<SavedScript>()
        .register_type::<SavedSystems>()
        .init_resource::<SavedSystems>()
        .add_observer(read_back)
        .add_server_message::<Called>(Channel::Ordered)
        .configure_sets(FixedUpdate, TarsiaSchedule::StepScripts.run_if(has_authority))
        .add_observer(start_again)
        .add_systems(FixedUpdate, tell_fields.after(TarsiaSchedule::SyncColumns).run_if(in_state(ServerState::Running)))
        .add_systems(
            FixedUpdate,
            follow_fields.after(TarsiaSchedule::StepScripts).before(TarsiaSchedule::SyncColumns).run_if(super::is_client),
        )
        .add_systems(PostUpdate, tell_calls.before(ServerSystems::Send))
        .add_systems(PreUpdate, call.after(ClientSystems::Receive).run_if(super::is_client));
}

/// Changes the entities inside a value: into the ids of the objects, and back.
fn entities(value: Value, change: &impl Fn(u64) -> Option<u64>) -> Value {
    match value {
        Value::Entity(entity) => change(entity).map_or(Value::None, Value::Entity),
        Value::List(items) => Value::List(items.into_iter().map(|item| entities(item, change)).collect()),
        Value::Map(items) => Value::Map(items.into_iter().map(|(key, item)| (key, entities(item, change))).collect()),
        Value::Cycle { items, count } => Value::Cycle { items: items.into_iter().map(|item| entities(item, change)).collect(), count },
        value => value,
    }
}

fn id_of(ids: &Query<&ObjectId>, entity: u64) -> Option<u64> {
    Some(ids.get(Entity::try_from_bits(entity)?).ok()?.0)
}

fn tell_fields(
    runtime: Res<TarsiaRuntime>,
    ids: Query<&ObjectId>,
    mut scripts: Query<(Entity, Option<&mut ScriptFields>), With<TarsiaScript>>,
    mut commands: Commands,
) {
    for (entity, told) in &mut scripts {
        let Some((component, fields)) = runtime.public_fields(entity) else { continue };
        if fields.is_empty() {
            continue;
        }
        let values: Vec<(&str, Value)> =
            fields.into_iter().map(|(name, value)| (name, entities(value.clone(), &|entity| id_of(&ids, entity)))).collect();
        let mut fields = ScriptFields { component: component.to_owned(), values: Vec::new() };
        if postcard_utils::to_extend_mut(&values, &mut fields.values).is_err() {
            continue;
        }
        match told {
            Some(mut told) => {
                told.set_if_neq(fields);
            }
            None => {
                commands.entity(entity).try_insert(fields);
            }
        }
    }
}

fn follow_fields(
    mut runtime: ResMut<TarsiaRuntime>,
    told: Query<(Entity, Ref<ScriptFields>)>,
    ids: Query<(Entity, &ObjectId)>,
    all: Query<()>,
    mut waiting: Local<bool>,
    mut generation: Local<u64>,
) {
    let again = std::mem::take(&mut *waiting) || *generation != runtime.generation;
    *generation = runtime.generation;
    if !again && !told.iter().any(|(_, fields)| fields.is_changed()) {
        return;
    }
    let objects: HashMap<u64, Entity> = ids.iter().map(|(entity, id)| (id.0, entity)).collect();
    let missing = std::cell::Cell::new(false);
    for (entity, fields) in &told {
        if !again && !fields.is_changed() {
            continue;
        }
        let Ok(values) = postcard::from_bytes::<Vec<(String, Value)>>(&fields.values) else { continue };
        // An object that has not arrived yet: none for now, and looked for again.
        let here = |id: u64| {
            let entity = objects.get(&id).map(|entity| entity.to_bits());
            missing.set(missing.get() || entity.is_none());
            entity
        };
        let values: Vec<(String, Value)> = values.into_iter().map(|(name, value)| (name, entities(value, &here))).collect();
        runtime.follow_fields(entity, &fields.component, values);
    }
    *waiting = missing.get();
    runtime.instances.retain(|entity, _| all.contains(*entity));
    runtime.instance_units.retain(|entity, _| all.contains(*entity));
}

fn tell_calls(calls: Res<ToldCalls>, role: Res<Role>, ids: Query<&ObjectId>, mut messages: MessageWriter<ToClients<Called>>) {
    let calls = calls.take();
    if !role.is_serving() {
        return;
    }
    for (function, args) in calls {
        let args = args.into_iter().map(|value| entities(value, &|entity| id_of(&ids, entity))).collect();
        messages.write(ToClients { targets: SendTargets::CLIENTS_ONLY, message: Called { function, args } });
    }
}

fn call(mut calls: MessageReader<Called>, hooks: Res<TarsiaNativeHooks>, ids: Query<(Entity, &ObjectId)>) {
    for Called { function, args } in calls.read() {
        let here = |id: u64| ids.iter().find(|(_, object)| object.0 == id).map(|(entity, _)| entity.to_bits());
        let args: Vec<Value> = args.iter().map(|value| entities(value.clone(), &here)).collect();
        if let Some(hook) = function.split_once('.').and_then(|(namespace, _)| hooks.natives.get(namespace)) {
            hook(function, &args);
        }
    }
}

/// Who leaves a match goes on alone, with scripts that have never run here.
fn start_again(ended: On<SessionEnded>, mut runtime: ResMut<TarsiaRuntime>) {
    if ended.role == Role::Client {
        runtime.restart();
    }
}

// ---- in a saved world

fn code_of(unit: &CompiledUnit) -> u64 {
    // What `CompiledUnit::same_code` compares.
    let code = serde_json::to_string(&(&unit.code, &unit.constants, &unit.strings, &unit.states, &unit.branch_pcs, unit.reg_count)).unwrap_or_default();
    ObjectId::placed(&code, 0).0
}

/// Changes the entities in a value written as JSON (`{"Entity": 12}`).
fn entities_in(value: &mut serde_json::Value, change: &impl Fn(u64) -> Option<u64>) {
    if let serde_json::Value::Object(fields) = value
        && fields.len() == 1
        && let Some(entity) = fields.get("Entity").and_then(serde_json::Value::as_u64)
    {
        *value = change(entity).map_or_else(|| serde_json::json!("None"), |entity| serde_json::json!({ "Entity": entity }));
        return;
    }
    match value {
        serde_json::Value::Object(fields) => fields.values_mut().for_each(|value| entities_in(value, change)),
        serde_json::Value::Array(items) => items.iter_mut().for_each(|value| entities_in(value, change)),
        _ => {}
    }
}

fn written(unit: &CompiledUnit, instance: &TaskInstance, change: &impl Fn(u64) -> Option<u64>) -> Option<SavedScript> {
    let mut state = serde_json::to_value(instance).ok()?;
    entities_in(&mut state, change);
    Some(SavedScript { component: unit.name.clone(), code: code_of(unit), state: state.to_string() })
}

fn read(unit: &CompiledUnit, saved: &SavedScript, change: &impl Fn(u64) -> Option<u64>) -> Option<TaskInstance> {
    let mut state: serde_json::Value = serde_json::from_str(&saved.state).ok()?;
    entities_in(&mut state, change);
    let mut instance: TaskInstance = serde_json::from_value(state).ok()?;
    if code_of(unit) != saved.code {
        let fresh = TaskInstance::from_unit(unit);
        instance = TaskInstance { fields: instance.fields, ..fresh };
    }
    // A field that is new since then, and one that is gone.
    instance.fields.retain(|name, _| unit.fields.iter().any(|field| field.name == *name));
    for field in &unit.fields {
        instance.fields.entry(field.name.clone()).or_insert_with(|| field.default.clone());
    }
    Some(instance)
}

/// Every script writes where it is, before a save. `only`: those of these entities, which
/// are about to go away.
pub(crate) fn write_down(world: &mut World, only: Option<&[Entity]>) {
    let Some(runtime) = world.get_resource::<TarsiaRuntime>() else { return };
    let id = |entity: u64| Some(crate::mosaic::names::id_of(world, Entity::try_from_bits(entity)?)?.0);
    let now = |entity: Entity, instance: &TaskInstance| {
        let unit = runtime.instance_units.get(&entity).and_then(|name| runtime.units.get(name))?;
        Some((entity, written(unit, instance, &id)?))
    };
    let scripts: Vec<(Entity, SavedScript)> = match only {
        Some(entities) => entities.iter().filter_map(|entity| now(*entity, runtime.instances.get(entity)?)).collect(),
        None => runtime.instances.iter().filter_map(|(entity, instance)| now(*entity, instance)).collect(),
    };
    if only.is_some() {
        put_down(world, scripts);
        return;
    }
    let mut systems: Vec<SavedScript> = runtime
        .system_instances
        .iter()
        .filter_map(|(name, instance)| written(runtime.units.get(name)?, instance, &id))
        .collect();
    systems.sort_by(|a, b| a.component.cmp(&b.component));
    put_down(world, scripts);
    world.resource_mut::<SavedSystems>().set_if_neq(SavedSystems { systems });
}

fn put_down(world: &mut World, scripts: Vec<(Entity, SavedScript)>) {
    if scripts.is_empty() {
        return;
    }
    world.insert_resource(Writing);
    for (entity, saved) in scripts {
        let Ok(mut entity) = world.get_entity_mut(entity) else { continue };
        if entity.get::<SavedScript>() != Some(&saved) {
            entity.insert(saved);
        }
    }
    world.remove_resource::<Writing>();
}

/// A saved world gave this back to its script.
fn read_back(given: On<Insert<SavedScript>>, writing: Option<Res<Writing>>, mut commands: Commands) {
    if writing.is_some() {
        return;
    }
    let entity = given.entity;
    commands.queue(move |world: &mut World| {
        let Some(saved) = world.get::<SavedScript>(entity).cloned() else { return };
        let Some(runtime) = world.get_resource::<TarsiaRuntime>() else { return };
        let Some(unit) = runtime.units.get(&saved.component) else {
            warn!("save: there is no script {} any more", saved.component);
            return;
        };
        let Some(instance) = read(unit, &saved, &|id| with_id(world, id)) else { return };
        let mut runtime = world.resource_mut::<TarsiaRuntime>();
        runtime.instances.insert(entity, instance);
        runtime.instance_units.insert(entity, saved.component);
    });
}

fn with_id(world: &World, id: u64) -> Option<u64> {
    crate::mosaic::names::with_id(world, ObjectId(id)).map(Entity::to_bits)
}

pub(super) fn read_systems(world: &mut World) {
    let Some(runtime) = world.get_resource::<TarsiaRuntime>() else { return };
    let read = |saved: &SavedScript| {
        let unit = runtime.units.get(&saved.component).filter(|unit| unit.is_system)?;
        Some((saved.component.clone(), read(unit, saved, &|id| with_id(world, id))?))
    };
    let instances: Vec<(String, TaskInstance)> = world.resource::<SavedSystems>().systems.iter().filter_map(read).collect();
    world.resource_mut::<TarsiaRuntime>().system_instances.extend(instances);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(tell_fields).initialize(&mut World::new());
        IntoSystem::into_system(follow_fields).initialize(&mut World::new());
        IntoSystem::into_system(tell_calls).initialize(&mut World::new());
        IntoSystem::into_system(call).initialize(&mut World::new());
    }
}
