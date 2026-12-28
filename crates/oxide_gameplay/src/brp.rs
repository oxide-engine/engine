//! BRP methods for the editor and for whoever drives the game from outside: game
//! state, saves, input, navmesh, AI and the Cameraman. Names and parameters in
//! `oxide_protocol::gameplay`.

use std::sync::Arc;

use bevy::prelude::*;
use bevy::reflect::serde::TypedReflectSerializer;
use bevy::remote::BrpResult;
use oxide_protocol::ai::{AiQuery, DebugAsk, QueryPreview, QueryRun, methods as ai_methods};
use oxide_protocol::gameplay::{
    AiDefinition, AiDefinitionKind, AiEntity, CameraClickParams, CameraModeName, CameraModeParams, CameraRailAction, CameraRailParams, CameraRailState,
    CameraRailStates, CameraTargetParams, CameraViewParams, DebugDraw,
    GameCommand, GameStateParams, InputControls, InputInject, InputRebind, NavInfo, NavPathQuery, SaveSlot, methods,
};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::{Value, json};

use crate::camera_rail::{CameraRail, CameraRailCommand, RailAction, RailPlayer};
use crate::cameraman::{CameraMode, Cameraman, CameramanAction, CameramanRig, apply_action};
use crate::ai::debug::{self, AiHistory, EditedQuery};
use crate::ai::query::run_now;
use crate::ai::{BehaviorTree, QueryAsk, BehaviorTreeRunner, BehaviorTrees, Blackboard, StateMachine, StateMachineDef, StateMachines};
use crate::flow::{GameFlow, GameMode, GameState, MatchState};
use crate::character::PlayerControls;
use crate::input::{ActionState, InjectedInput, InputMap, InputSource, Rebinding};
use crate::nav::{CurrentNavMesh, NavMeshSettings, NavMeshStatus, RebuildNavMesh};
use crate::save::{SaveRequest, SaveStatus};
use crate::view::{GameView, ViewChoice, ViewCommand, ViewTransition};

/// Adds the `oxide.gameplay.*`, `oxide.input.*`, `oxide.nav.*`, `oxide.ai.*`, `oxide.camera.*` and
/// `oxide.camera_rail.*` methods.
pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::GAMEPLAY_STATE, game_state)
        .with_method(methods::GAMEPLAY_SAVE, save)
        .with_method(methods::GAMEPLAY_LOAD, load)
        .with_method(methods::GAMEPLAY_SAVES, saves)
        .with_method(methods::INPUT_ACTIONS, input_actions)
        .with_method(methods::INPUT_REBIND, input_rebind)
        .with_method(methods::INPUT_INJECT, input_inject)
        .with_method(methods::INPUT_CONTROLS, input_controls)
        .with_method(methods::NAV_DEBUG_DRAW, nav_debug_draw)
        .with_method(methods::NAV_INFO, nav_info)
        .with_method(methods::NAV_PATH, nav_path)
        .with_method(methods::NAV_REBUILD, nav_rebuild)
        .with_method(methods::AI_AGENTS, ai_agents)
        .with_method(methods::AI_INSPECT, ai_inspect)
        .with_method(methods::AI_DEFINE, ai_define)
        .with_method(ai_methods::DEBUG, ai_debug)
        .with_method(ai_methods::QUERY_PREVIEW, ai_query_preview)
        .with_method(ai_methods::QUERY_RUN, ai_query_run)
        .with_method(methods::CAMERA_STATE, camera_state)
        .with_method(methods::CAMERA_MODE, camera_mode)
        .with_method(methods::CAMERA_TARGET, camera_target)
        .with_method(methods::CAMERA_CLICK, camera_click)
        .with_method(methods::CAMERA_VIEW, camera_view)
        .with_method(methods::CAMERA_RAIL_STATE, camera_rail_state)
        .with_method(methods::CAMERA_RAIL_CONTROL, camera_rail_control)
}

/// A `Reflect` value in JSON (the same format as BRP).
fn reflect_json(world: &World, value: &dyn PartialReflect) -> Value {
    let registry = world.resource::<AppTypeRegistry>().read();
    serde_json::to_value(TypedReflectSerializer::new(value, &registry)).unwrap_or(Value::Null)
}

fn optional<T: serde::de::DeserializeOwned + Default>(params: Option<Value>) -> Result<T, bevy::remote::BrpError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        params => parse_params(params),
    }
}

fn not_enabled() -> bevy::remote::BrpError {
    internal_error("the gameplay framework is not enabled in this game")
}

fn game_state(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: GameStateParams = optional(params)?;
    if !world.contains_resource::<MatchState>() {
        return Err(not_enabled());
    }
    let queued = params.command.is_some();
    if let Some(command) = params.command {
        world.write_message(match command {
            GameCommand::Start => GameFlow::StartMatch,
            GameCommand::Pause => GameFlow::Pause,
            GameCommand::Resume => GameFlow::Resume,
            GameCommand::TogglePause => GameFlow::TogglePause,
            GameCommand::Menu => GameFlow::ToMenu,
        });
    }
    let state = *world.resource::<State<GameState>>().get();
    let mode = world.resource::<GameMode>().clone();
    let matches = world.resource::<MatchState>().clone();
    Ok(json!({
        "state": format!("{state:?}"),
        "queued": queued,
        "mode": reflect_json(world, &mode),
        "match": reflect_json(world, &matches),
        "time_left": matches.time_left(&mode),
    }))
}

fn save(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: SaveSlot = parse_params(params)?;
    if !world.contains_resource::<SaveStatus>() {
        return Err(not_enabled());
    }
    world.write_message(SaveRequest::Save { slot: params.slot, label: params.label });
    Ok(json!({ "queued": true }))
}

fn load(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: SaveSlot = parse_params(params)?;
    if !world.contains_resource::<SaveStatus>() {
        return Err(not_enabled());
    }
    world.write_message(SaveRequest::Load { slot: params.slot });
    Ok(json!({ "queued": true }))
}

fn saves(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let status = world.get_resource::<SaveStatus>().ok_or_else(not_enabled)?.clone();
    world.write_message(SaveRequest::RefreshSlots);
    let directory = world.resource::<crate::save::SaveSettings>().directory.display().to_string();
    Ok(json!({
        "directory": directory,
        "pending": status.pending,
        "last_message": status.last_message,
        "slots": serde_json::to_value(&status.slots).unwrap_or_default(),
    }))
}

fn input_actions(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let map = world.get_resource::<InputMap>().ok_or_else(not_enabled)?.clone();
    let state = world.resource::<ActionState>().clone();
    let listening = world.resource::<Rebinding>().target.clone();
    let actions: Vec<Value> = map
        .actions
        .iter()
        .map(|action| {
            let value = state.get(&action.name).cloned().unwrap_or_default();
            json!({
                "name": action.name,
                "kind": format!("{:?}", action.kind),
                "context": action.context,
                "bindings": action.bindings.iter().map(|b| json!({
                    "label": b.source.label(),
                    "binding": serde_json::to_value(b).unwrap_or_default(),
                })).collect::<Vec<_>>(),
                "value": [value.value.x, value.value.y],
                "pressed": value.pressed,
            })
        })
        .collect();
    Ok(json!({
        "contexts": serde_json::to_value(&map.contexts).unwrap_or_default(),
        "actions": actions,
        "listening": listening.map(|t| json!({ "action": t.action, "slot": t.slot })),
    }))
}

fn input_rebind(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: InputRebind = parse_params(params)?;
    if world.get_resource::<InputMap>().and_then(|m| m.action(&params.action)).is_none() {
        return Err(invalid_params(format!("unknown action \"{}\"", params.action)));
    }
    if params.listen {
        world.resource_mut::<Rebinding>().start(params.action, params.slot);
        return Ok(json!({ "listening": true }));
    }
    let source = params.source.ok_or_else(|| invalid_params("pass `source` or `listen: true`"))?;
    let source: InputSource = serde_json::from_value(source).map_err(|err| invalid_params(err.to_string()))?;
    world.resource_mut::<InputMap>().rebind(&params.action, params.slot, source);
    world.write_message(crate::input::BindingChanged { action: params.action, slot: params.slot, source });
    Ok(json!({ "label": source.label() }))
}

fn input_inject(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: InputInject = parse_params(params)?;
    let mut injected = world.get_resource_mut::<InjectedInput>().ok_or_else(not_enabled)?;
    if params.tap {
        injected.tap(params.action.clone());
    }
    match params.value {
        Some([x, y]) => injected.hold(params.action, Vec2::new(x, y)),
        None if !params.tap => injected.release(&params.action),
        None => {}
    }
    Ok(json!({ "held": injected.held.len() }))
}

fn input_controls(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: InputControls = optional(params)?;
    let mut controls = world.get_resource_mut::<PlayerControls>().ok_or_else(not_enabled)?;
    if let Some(enabled) = params.enabled {
        controls.enabled = enabled;
    }
    if let Some(show_mouse) = params.show_mouse {
        controls.show_mouse = show_mouse;
    }
    Ok(json!({
        "enabled": controls.enabled,
        "show_mouse": controls.show_mouse,
        "active": controls.active(),
        "mouse_shown": controls.mouse_shown(),
    }))
}

fn nav_debug_draw(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut settings = world.get_resource_mut::<NavMeshSettings>().ok_or_else(not_enabled)?;
    let enabled = match params {
        None | Some(Value::Null) => !settings.debug_draw,
        params => parse_params::<DebugDraw>(params)?.enabled,
    };
    settings.debug_draw = enabled;
    Ok(json!({ "enabled": enabled }))
}

fn nav_info(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NavInfo = optional(params)?;
    let status = world.get_resource::<NavMeshStatus>().ok_or_else(not_enabled)?.clone();
    let settings = world.resource::<NavMeshSettings>().clone();
    let mut out = json!({
        "status": reflect_json(world, &status),
        "settings": reflect_json(world, &settings),
    });
    if params.polygons {
        let mesh = world.resource::<CurrentNavMesh>().0.clone();
        out["polygons"] = mesh.polygons.iter().map(|p| p.corners.map(|c| c.to_array()).to_vec()).collect::<Vec<_>>().into();
    }
    Ok(out)
}

fn nav_path(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: NavPathQuery = parse_params(params)?;
    let mesh = world.get_resource::<CurrentNavMesh>().ok_or_else(not_enabled)?.0.clone();
    let started = oxide_platform::time::Instant::now();
    let path = mesh.find_path(Vec3::from_array(params.from), Vec3::from_array(params.to));
    let micros = started.elapsed().as_micros() as u64;
    Ok(match path {
        Some(points) => {
            let length: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
            json!({ "found": true, "points": points.iter().map(|p| p.to_array()).collect::<Vec<_>>(), "length": length, "micros": micros })
        }
        None => json!({ "found": false, "micros": micros }),
    })
}

fn nav_rebuild(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    if !world.contains_resource::<NavMeshStatus>() {
        return Err(not_enabled());
    }
    world.write_message(RebuildNavMesh);
    Ok(json!({ "queued": true }))
}

fn entity_name(world: &World, entity: Entity) -> Option<String> {
    world.get::<Name>(entity).map(|n| n.as_str().to_owned())
}

fn ai_agents(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut query = world.query::<(Entity, Option<&BehaviorTreeRunner>, Option<&StateMachine>)>();
    let rows: Vec<(Entity, Option<BehaviorTreeRunner>, Option<StateMachine>)> = query
        .iter(world)
        .filter(|(_, runner, machine)| runner.is_some() || machine.is_some())
        .map(|(e, r, m)| (e, r.cloned(), m.cloned()))
        .collect();
    let agents: Vec<Value> = rows
        .into_iter()
        .map(|(entity, runner, machine)| {
            json!({
                "entity": entity.to_bits(),
                "name": entity_name(world, entity),
                "tree": runner.as_ref().map(|r| r.tree.clone()),
                "action": runner.as_ref().and_then(|r| r.action.clone()),
                "status": runner.as_ref().map(|r| format!("{:?}", r.status)),
                "machine": machine.as_ref().map(|m| m.machine.clone()),
                "state": machine.as_ref().map(|m| m.current.clone()),
            })
        })
        .collect();
    Ok(json!({ "agents": agents }))
}

fn ai_inspect(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: AiEntity = parse_params(params)?;
    let entity = Entity::try_from_bits(params.entity).ok_or_else(|| invalid_params("invalid entity"))?;
    let entity_ref = world.get_entity(entity).map_err(|_| invalid_params("entity not found"))?;
    let runner = entity_ref.get::<BehaviorTreeRunner>().cloned();
    let machine = entity_ref.get::<StateMachine>().cloned();
    let blackboard = entity_ref.get::<Blackboard>().cloned().unwrap_or_default();
    let tree = runner.as_ref().and_then(|r| world.resource::<BehaviorTrees>().get(&r.tree).cloned());
    let nodes: Vec<Value> = match (&tree, &runner) {
        (Some(tree), Some(runner)) => tree
            .nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                json!({
                    "index": i,
                    "depth": node.depth,
                    "label": node.label(),
                    "status": format!("{:?}", runner.node_status.get(i).copied().unwrap_or_default()),
                    "running_action": runner.action_node == Some(i as u32),
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    let machine_def = machine.as_ref().and_then(|m| world.resource::<StateMachines>().get(&m.machine).cloned());
    Ok(json!({
        "entity": params.entity,
        "name": entity_name(world, entity),
        "tree": runner.as_ref().map(|r| json!({
            "name": r.tree,
            "status": format!("{:?}", r.status),
            "action": r.action,
            "action_secs": r.action_secs,
            "nodes": nodes,
        })),
        "state_machine": machine.as_ref().map(|m| json!({
            "name": m.machine,
            "current": m.current,
            "previous": m.previous,
            "time_in_state": m.time_in_state,
            "states": machine_def.map(|d| d.states.iter().map(|s| s.name.clone()).collect::<Vec<_>>()),
        })),
        "blackboard": reflect_json(world, &blackboard),
    }))
}

fn ai_debug(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let ask: DebugAsk = optional(params)?;
    if !world.contains_resource::<AiHistory>() {
        return Err(not_enabled());
    }
    serde_json::to_value(debug::tell(world, ask)).map_err(|error| internal_error(error.to_string()))
}

fn ai_query_preview(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: QueryPreview = parse_params(params)?;
    let query = params.query.as_deref().map(AiQuery::from_ron).transpose().map_err(invalid_params)?;
    let result = world.resource_scope(|world, mut edited: Mut<EditedQuery>| {
        if edited.query.as_deref() != query.as_ref() || edited.path != params.path || edited.chosen != params.chosen {
            edited.query = query.map(Arc::new);
            (edited.path, edited.chosen) = (params.path, params.chosen);
        }
        edited.result(world)
    });
    serde_json::to_value(result.as_deref()).map_err(|error| internal_error(error.to_string()))
}

fn ai_query_run(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: QueryRun = parse_params(params)?;
    let query = AiQuery::from_ron(&params.query).map_err(invalid_params)?;
    let object = |bits: Option<u64>| match bits {
        Some(bits) => Entity::try_from_bits(bits).filter(|entity| world.get_entity(*entity).is_ok()).map(Some).ok_or_else(|| invalid_params("entity not found")),
        None => Ok(None),
    };
    let (asker, target) = (object(params.entity)?, object(params.target)?);
    // From a place: somebody who is there only to ask.
    let stand_in = match (asker, params.at) {
        (Some(_), _) => None,
        (None, Some(at)) => Some(world.spawn((oxide_remote::EditorOnly, GlobalTransform::from_translation(at.into()))).id()),
        (None, None) => return Err(invalid_params("say who asks (`entity`) or from where (`at`)")),
    };
    let ask = QueryAsk { query: params.path, given: Some(Arc::new(query)), key: "run".into(), target, full: true, ..default() };
    let answer = asker.or(stand_in).and_then(|asker| run_now(world, asker, ask));
    if let Some(stand_in) = stand_in {
        world.despawn(stand_in);
    }
    let answer = answer.ok_or_else(|| internal_error("the query could not be run"))?;
    serde_json::to_value(&*answer.result).map_err(|error| internal_error(error.to_string()))
}

fn ai_define(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: AiDefinition = parse_params(params)?;
    if !world.contains_resource::<BehaviorTrees>() {
        return Err(not_enabled());
    }
    let name = match params.kind {
        AiDefinitionKind::BehaviorTree => {
            let tree = BehaviorTree::from_ron(params.name.clone(), &params.ron).map_err(invalid_params)?;
            let nodes = tree.nodes.len();
            world.resource_mut::<BehaviorTrees>().insert(tree);
            // Whoever was using it restarts from scratch with the new version.
            for mut runner in world.query::<&mut BehaviorTreeRunner>().iter_mut(world) {
                if runner.tree == params.name {
                    runner.reset();
                }
            }
            json!({ "name": params.name, "nodes": nodes })
        }
        AiDefinitionKind::StateMachine => {
            let def = StateMachineDef::from_ron(&params.ron).map_err(invalid_params)?;
            let name = def.name.clone();
            world.resource_mut::<StateMachines>().insert(def);
            json!({ "name": name })
        }
    };
    Ok(name)
}

fn camera_state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut cameras = world.query::<(Entity, &Cameraman, &CameramanRig, &Transform)>();
    let names = |world: &World, entity: Entity| world.get::<Name>(entity).map(|name| name.as_str().to_owned());
    let list: Vec<Value> = cameras
        .iter(world)
        .map(|(entity, cameraman, rig, transform)| {
            let pose = rig.pose();
            json!({
                "entity": entity.to_bits(),
                "name": names(world, entity),
                "mode": cameraman.mode.name(),
                "target": rig.target().map(|target| json!({ "entity": target.to_bits(), "name": names(world, target) })),
                "blending": rig.blend_progress(),
                "position": transform.translation.to_array(),
                "rotation": transform.rotation.to_array(),
                "fov_degrees": pose.map(|pose| pose.fov.to_degrees()),
                "arm_length": rig.arm_length(),
                "destination": rig.destination().map(|point| point.to_array()),
                "path": rig.path().iter().map(|point| point.to_array()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let view = world.get_resource::<GameView>().and_then(|view| {
        let camera = view.camera()?;
        Some(json!({
            "camera": camera.to_bits(),
            "name": names(world, camera),
            "own": view.is_own(),
            "blending": view.blending(),
            "black": view.black(),
            "position": view.pose().map(|pose| pose.translation.to_array()),
            "rotation": view.pose().map(|pose| pose.rotation.to_array()),
            "fov_degrees": view.pose().map(|pose| pose.fov.to_degrees()),
        }))
    });
    Ok(json!({ "cameras": list, "view": view }))
}

fn camera_view(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: CameraViewParams = optional(params)?;
    if !world.get_resource::<oxide_remote::editor::EditorState>().is_none_or(|state| state.playing) {
        return Err(invalid_params("only available while playing"));
    }
    let to = match (params.camera, params.name) {
        (Some(bits), _) => ViewChoice::Camera(
            Entity::try_from_bits(bits)
                .filter(|entity| world.get::<Camera3d>(*entity).is_some())
                .ok_or_else(|| invalid_params(format!("entity {bits} is not a camera")))?,
        ),
        (None, Some(name)) => {
            let found = world.query_filtered::<(Entity, &Name), With<Camera3d>>().iter(world).find(|(_, found)| found.as_str() == name).map(|(entity, _)| entity);
            ViewChoice::Camera(found.ok_or_else(|| invalid_params(format!("the level has no camera named \"{name}\"")))?)
        }
        (None, None) => ViewChoice::Own,
    };
    let transition = match &params.transition {
        Some(text) => Some(ViewTransition::parse(text).ok_or_else(|| invalid_params(format!("\"{text}\" is not a transition: `glide` or `fade_to_black`")))?),
        None => None,
    };
    let curve = match &params.curve {
        Some(text) => Some(oxide_spline::EaseCurve::parse(text).ok_or_else(|| invalid_params(format!("\"{text}\" is not a curve: a preset or `x1, y1, x2, y2`")))?),
        None => None,
    };
    world.write_message(ViewCommand { to, transition, seconds: params.seconds, curve });
    Ok(json!({ "queued": true }))
}

fn camera_rail_state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut rails = world.query::<(Entity, Option<&Name>, &CameraRail, &RailPlayer, &GlobalTransform)>();
    let rails = rails
        .iter(world)
        .map(|(entity, name, rail, player, place)| CameraRailState {
            entity: entity.to_bits(),
            name: name.map(|name| name.as_str().to_owned()),
            playing: player.is_playing(),
            time: player.time(),
            seconds: player.run(rail).seconds,
            distance: player.distance(rail),
            length: player.length(),
            position: place.translation().to_array(),
            rotation: place.rotation().to_array(),
        })
        .collect();
    serde_json::to_value(CameraRailStates { rails }).map_err(|err| internal_error(err.to_string()))
}

fn camera_rail_control(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: CameraRailParams = parse_params(params)?;
    let action = match params.action {
        CameraRailAction::Play => RailAction::Play,
        CameraRailAction::Pause => RailAction::Pause,
        CameraRailAction::Stop => RailAction::Stop,
        CameraRailAction::Seek => RailAction::Seek(params.seconds.ok_or_else(|| invalid_params("`seek` wants `seconds`"))?),
    };
    let wanted = |entity: Entity, name: Option<&Name>| match (params.entity, &params.name) {
        (Some(bits), _) => entity.to_bits() == bits,
        (None, Some(wanted)) => name.is_some_and(|name| name.as_str() == wanted),
        (None, None) => true,
    };
    let rails: Vec<(Entity, bool)> = world
        .query::<(Entity, Option<&Name>, &RailPlayer)>()
        .iter(world)
        .filter(|(entity, name, _)| wanted(*entity, *name))
        .map(|(entity, _, player)| (entity, player.length().is_some()))
        .collect();
    if rails.is_empty() {
        return Err(invalid_params("no such Camera Rail in the level"));
    }
    if rails.iter().all(|(_, track)| !track) {
        return Err(invalid_params("the Camera Rail has no spline to follow"));
    }
    for (rail, _) in &rails {
        world.write_message(CameraRailCommand::new(*rail, action));
    }
    Ok(json!({ "queued": true, "rails": rails.len() }))
}

/// Applies `action` to the Cameraman `camera` (bits) or to all of them.
fn camera_action(world: &mut World, camera: Option<u64>, action: CameramanAction) -> BrpResult {
    let mut cameras = world.query::<(Entity, &mut Cameraman, &mut CameramanRig)>();
    let mut count = 0;
    for (entity, mut cameraman, mut rig) in cameras.iter_mut(world) {
        if camera.is_none_or(|bits| bits == entity.to_bits()) {
            apply_action(&mut cameraman, &mut rig, &action);
            count += 1;
        }
    }
    if count == 0 {
        return Err(internal_error(match camera {
            Some(bits) => format!("entity {bits} has no Cameraman"),
            None => "the level has no Cameraman".to_owned(),
        }));
    }
    Ok(json!({ "queued": true, "cameras": count }))
}

fn camera_mode(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: CameraModeParams = parse_params(params)?;
    let mode = match params.mode {
        CameraModeName::ThirdPerson => CameraMode::ThirdPerson,
        CameraModeName::TopDown => CameraMode::TopDown,
        CameraModeName::PointAndClick => CameraMode::PointAndClick,
    };
    camera_action(world, params.camera, CameramanAction::Mode { mode, seconds: params.seconds })
}

fn camera_target(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: CameraTargetParams = optional(params)?;
    let action = match (params.entity, params.name) {
        (Some(bits), _) => {
            let entity = Entity::try_from_bits(bits)
                .filter(|entity| world.get_entity(*entity).is_ok())
                .ok_or_else(|| invalid_params(format!("no entity {bits}")))?;
            CameramanAction::Follow(Some(entity))
        }
        (None, Some(name)) => CameramanAction::FollowNamed(name),
        (None, None) => CameramanAction::Follow(None),
    };
    camera_action(world, params.camera, action)
}

fn camera_click(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params: CameraClickParams = parse_params(params)?;
    let action = match (params.screen, params.point) {
        (Some([x, y]), _) => CameramanAction::Click(Vec2::new(x, y)),
        (None, Some(point)) => CameramanAction::MoveTo(Vec3::from_array(point)),
        (None, None) => return Err(invalid_params("give `screen` or `point`")),
    };
    camera_action(world, params.camera, action)
}
