//! BRP methods of the Live module (`oxide.live.*`), names and parameters in
//! `oxide_protocol::live`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_audio::{AudioAnalysis, MusicClock, MusicPlayer};
use oxide_protocol::live::{
    ControllerState, EntityBindings, EntityQuery, LearnRequest, LevelPatchesResult, LevelPatchesSet, LevelPatchesState, LevelState, LiveState, MappingEdit,
    MidiConnect, OscListen, PatchSet, PatchValues, PatchValuesQuery, methods,
};
use oxide_remote::{CurrentLevel, OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

use crate::LiveSettings;
use crate::clock_out::{ClockOut, midi_output_names};
use crate::controllers::{Controllers, Inbox, InputPorts, Source, midi_port_names};
use crate::patches::{LevelPatches, LivePatches, level_scope};

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    crate::outputs::brp::register_methods(crate::stage::brp::register_methods(plugin))
        .with_method(methods::STATE, state)
        .with_method(methods::CONTROLLERS, controllers)
        .with_method(methods::MIDI_CONNECT, midi_connect)
        .with_method(methods::OSC_LISTEN, osc_listen)
        .with_method(methods::LEARN, learn)
        .with_method(methods::MAPPING, mapping)
        .with_method(methods::PATCHES, patches)
        .with_method(methods::PATCH_SET, patch_set)
        .with_method(methods::ENTITY, entity)
        .with_method(methods::LEVEL_PATCHES, level_patches)
        .with_method(methods::PATCH_VALUES, patch_values)
}

fn to_json<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

/// Level state as the game knows it (pending changes are in `oxide.level.current`).
fn level_state(world: &World) -> LevelState {
    let level = world.get_resource::<CurrentLevel>().cloned().unwrap_or_default();
    LevelState { path: level.path, generation: level.generation, pending: None }
}

/// The controllers with the MIDI clock in and out.
fn controller_state(world: &World) -> ControllerState {
    let Some(controllers) = world.get_resource::<Controllers>() else { return ControllerState::default() };
    let mut state = controllers.state();
    let now = world.get_resource::<Time<Real>>().map_or(0.0, |time| time.elapsed_secs_f64());
    state.clock_in_pulses = world.get_resource::<MusicClock>().map_or(0, |clock| clock.midi_pulse_rate(now));
    if let Some(out) = world.get_resource::<ClockOut>() {
        (state.clock_out, state.clock_out_error) = out.status();
    }
    state
}

pub fn live_state(world: &mut World) -> LiveState {
    let level_patches = level_scope(world).map(|(entity, scope)| LevelPatchesState { entity: entity.to_bits(), patches: scope.patches });
    let line_in = oxide_audio::brp::line_in_state(world, false).unwrap_or_default();
    let patches = world.get_resource::<LivePatches>();
    LiveState {
        analysis: world.get_resource::<AudioAnalysis>().map(AudioAnalysis::state).unwrap_or_default(),
        clock: world.get_resource::<MusicClock>().map(MusicClock::state).unwrap_or_default(),
        music: world.get_resource::<MusicPlayer>().map(MusicPlayer::state).unwrap_or_default(),
        level: level_state(world),
        controllers: controller_state(world),
        patches: patches.map(LivePatches::rows).unwrap_or_default(),
        applying: patches.is_some_and(|p| p.applying),
        level_patches,
        line_in,
    }
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    to_json(live_state(world))
}

fn controllers(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    // The list of ports can change (a controller plugged in).
    if let Ok(ports) = midi_port_names() {
        world.resource_mut::<Controllers>().midi_ports = ports;
    }
    if let Ok(outputs) = midi_output_names() {
        world.resource_mut::<Controllers>().midi_outputs = outputs;
    }
    to_json(controller_state(world))
}

fn midi_connect(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: MidiConnect = parse_params(params)?;
    let inbox = world.resource::<Inbox>().clone();
    let mut ports = world.remove_resource::<InputPorts>().unwrap_or_default();
    let result = ports.connect_midi(&request.ports, request.all, &inbox);
    let connected = ports.connected_midi();
    world.insert_resource(ports);
    let mut controllers = world.resource_mut::<Controllers>();
    controllers.midi_connected = connected;
    controllers.midi_ports = midi_port_names().unwrap_or_default();
    controllers.error = result.err();
    to_json(controllers.state())
}

fn osc_listen(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OscListen = parse_params(params)?;
    let lan = world.get_resource::<LiveSettings>().is_some_and(|s| s.osc_lan);
    let inbox = world.resource::<Inbox>().clone();
    let mut ports = world.remove_resource::<InputPorts>().unwrap_or_default();
    let result = ports.listen_osc(request.port, lan, &inbox);
    world.insert_resource(ports);
    let mut controllers = world.resource_mut::<Controllers>();
    match result {
        Ok(port) => {
            controllers.osc_port = port;
            controllers.error = None;
        }
        Err(err) => {
            controllers.osc_port = None;
            controllers.error = Some(err);
        }
    }
    to_json(controllers.state())
}

fn learn(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: LearnRequest = parse_params(params)?;
    let mut controllers = world.resource_mut::<Controllers>();
    if request.cancel {
        controllers.learning = None;
    } else {
        let name = request.name.trim();
        if name.is_empty() {
            return Err(invalid_params("`name`: the name of the control to learn"));
        }
        controllers.learning = Some(name.to_owned());
    }
    to_json(controllers.state())
}

fn mapping(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: MappingEdit = parse_params(params)?;
    let mut controllers = world.resource_mut::<Controllers>();
    if request.remove {
        if !controllers.remove_mapping(&request.name) {
            return Err(invalid_params(format!("no control {:?}", request.name)));
        }
    } else {
        if let Some(source) = &request.source {
            let source = Source::parse(source).ok_or_else(|| invalid_params("`source`: `cc 1/21`, `note 1/60`, `bend 1` or an OSC address `/…`"))?;
            controllers.set_mapping(&request.name, source);
        }
        if let Some(to) = &request.rename
            && !controllers.rename_mapping(&request.name, to)
        {
            return Err(invalid_params(format!("no control {:?}", request.name)));
        }
    }
    to_json(controllers.state())
}

fn patches(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    to_json(world.resource::<LivePatches>().rows())
}

fn patch_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PatchSet = parse_params(params)?;
    let mut patches = world.resource_mut::<LivePatches>();
    if !patches.running.contains_key(&request.patch) {
        return Err(invalid_params(format!("no patch {:?}", request.patch)));
    }
    if request.enabled {
        patches.disabled.remove(&request.patch);
    } else {
        patches.disabled.insert(request.patch.clone());
    }
    let row = patches.rows().into_iter().find(|row| row.name == request.patch);
    to_json(row)
}

fn entity(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityQuery = parse_params(params)?;
    let entity = Entity::try_from_bits(request.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let bindings = world.resource::<LivePatches>().bindings_of(entity);
    to_json(EntityBindings { entity: request.entity, bindings })
}

fn level_patches(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: LevelPatchesSet = parse_params(params)?;
    let mut wanted: Vec<String> = Vec::new();
    for name in request.patches {
        let name = name.trim().to_owned();
        if !name.is_empty() && !wanted.contains(&name) {
            wanted.push(name);
        }
    }
    let (entity, created, before) = match level_scope(world) {
        Some((entity, scope)) => {
            world.entity_mut(entity).insert(LevelPatches { patches: wanted.clone() });
            (entity, false, scope.patches)
        }
        None => {
            // A Transform makes it part of the level: saved with it, shown in the Outliner.
            let entity = world.spawn((Name::new(LevelPatches::ENTITY_NAME), Transform::default(), LevelPatches { patches: wanted.clone() })).id();
            (entity, true, Vec::new())
        }
    };
    to_json(LevelPatchesResult { entity: entity.to_bits(), created, before, patches: wanted })
}

fn patch_values(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PatchValuesQuery = parse_params(params)?;
    let patches = world.resource::<LivePatches>();
    let patch = patches.running.get(&request.patch).ok_or_else(|| invalid_params(format!("no patch {:?}", request.patch)))?;
    to_json(PatchValues {
        patch: request.patch.clone(),
        shape: patch.program.shape(),
        values: patch.state.values.iter().map(|v| v.components().to_vec()).collect(),
        running: patches.runs(&request.patch),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn level_patches_live_on_a_level_entity() {
        let mut world = World::new();
        let first: LevelPatchesResult = serde_json::from_value(level_patches(In(Some(json!({ "patches": ["Filter", " Filter", ""] }))), &mut world).unwrap()).unwrap();
        assert!(first.created);
        assert_eq!(first.patches, ["Filter"]);
        let entity = Entity::try_from_bits(first.entity).unwrap();
        // A Transform makes it part of the level (saved with it).
        assert!(world.entity(entity).contains::<Transform>());
        let second: LevelPatchesResult = serde_json::from_value(level_patches(In(Some(json!({ "patches": [] }))), &mut world).unwrap()).unwrap();
        assert!(!second.created);
        assert_eq!(second.entity, first.entity);
        assert_eq!(second.before, ["Filter"]);
        assert!(world.get::<LevelPatches>(entity).unwrap().patches.is_empty());
    }
}
