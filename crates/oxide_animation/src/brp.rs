//! BRP methods of the animation (`oxide.animation.*`), for the editor (Animation
//! panel, Asset Editor) and for the CLI. Names and types in
//! `oxide_protocol::animation`.

use crate::animator::{AnimValue, Animator, AnimatorRuntime};
use crate::asset::AnimGraphAsset;
use crate::graph::{GraphRt, GraphState, NodeRt, NodeState, Program};
use crate::library::{AnimGraphLibrary, GraphRequests, GraphStatus};
use crate::preview::{self, AnimPreview, AnimPreviewModel};
use crate::AnimationContent;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::animation::{
    AnimGraphDef, AnimatorList, AnimatorRow, AnimatorState, ClipDef, ClipInfo, ClipState, EntityRef, GraphInfo, GraphRef, MachineState, MatchingState, Motion, MotionSetInfo, NodeKind, ParamState,
    ParamValue, PlayDef, PoseGraph, PoseNode, PreviewControl, PreviewFrame, PreviewOpen, SaveGraph, SetParam, TryGraph, methods,
};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::{Value, json};

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::LIST, list)
        .with_method(methods::INSPECT, inspect)
        .with_method(methods::SET_PARAM, set_param)
        .with_method(methods::GRAPH, graph)
        .with_method(methods::SAVE_GRAPH, save_graph)
        .with_method(methods::TRY_GRAPH, try_graph)
        .with_method(methods::PREVIEW_OPEN, preview_open)
        .with_method(methods::PREVIEW_SET, preview_set)
        .with_method(methods::PREVIEW_FRAME, preview_frame)
        .with_method(methods::PREVIEW_CLOSE, preview_close)
}

fn to_json<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn name_of(world: &World, entity: Entity) -> String {
    world.get::<Name>(entity).map_or_else(|| format!("Entity {}", entity.index()), |n| n.as_str().to_owned())
}

fn entity_from(world: &World, bits: u64) -> Result<Entity, bevy::remote::BrpError> {
    let entity = Entity::try_from_bits(bits).ok_or_else(|| invalid_params("invalid entity"))?;
    world.get_entity(entity).map_err(|_| invalid_params("the entity does not exist"))?;
    Ok(entity)
}

/// The state of an animated entity, as the editor sees it.
pub fn animator_state(world: &World, entity: Entity) -> Option<AnimatorState> {
    let animator = world.get::<Animator>(entity)?;
    let runtime = world.get::<AnimatorRuntime>(entity);
    let mut state = AnimatorState {
        entity: entity.to_bits(),
        name: name_of(world, entity),
        graph: animator.graph.clone(),
        paused: animator.paused,
        speed: animator.speed,
        root_motion: format!("{:?}", animator.root_motion),
        ..default()
    };
    let Some(runtime) = runtime else { return Some(state) };
    state.error = runtime.error.clone();
    state.events = runtime.history.iter().cloned().collect();
    state.root_velocity = runtime.root_velocity.to_array();
    let Some(compiled) = &runtime.compiled else {
        // Parameters as set by the game.
        state.params = animator.params.iter().map(|p| ParamState { name: p.name.clone(), kind: kind_of(p.value), value: value_of(p.value) }).collect();
        return Some(state);
    };
    state.ready = true;
    let program = &compiled.program;
    state.params = program
        .params
        .iter()
        .zip(&runtime.values)
        .map(|((name, default), value)| ParamState {
            name: name.clone(),
            kind: default.kind().to_owned(),
            value: match value {
                ParamValue::Float(x) => json!(x),
                ParamValue::Bool(b) => json!(b),
                ParamValue::Trigger => json!(false),
                ParamValue::Target => animator.params.iter().find(|p| p.name == *name).map_or(Value::Null, |p| value_of(p.value)),
            },
        })
        .collect();
    state.curves = program.curves.iter().zip(&runtime.pose.curves).filter(|(_, v)| !v.is_nan()).map(|(name, v)| (name.clone(), *v)).collect();
    let playing = || runtime.output.contributions.iter().filter(|_| runtime.state.preview.is_none());
    let clip = |c: &crate::graph::Contribution, weight: f32| {
        let clip = &program.clips[c.clip];
        ClipState { clip: clip.name.clone(), weight, time: c.cursor.time, duration: clip.duration }
    };
    state.clips = playing().map(|c| clip(c, c.weight)).collect();
    if runtime.state.preview.is_none() {
        node_weights(&program.graph, &runtime.state.graph, "", &mut state.nodes);
    }
    if runtime.state.preview.is_none() {
        matching_nodes(program, &program.graph, &runtime.state.graph, "", &mut state.matching);
    }
    for (id, path) in program.machines.iter().enumerate() {
        let (Some(machine), Some(ms)) = (program.machine(id), runtime.state.graph.machine(&program.graph, id)) else { continue };
        let Some(current) = ms.stack.last() else { continue };
        state.machines.push(MachineState {
            path: path.clone(),
            weight: state.nodes.iter().find(|(p, _)| p == path).map_or(0.0, |(_, w)| *w),
            state: machine.states[current.state].name.clone(),
            state_time: current.time,
            normalized_time: current.normalized,
            fading: ms.stack[..ms.stack.len() - 1].iter().map(|i| (machine.states[i.state].name.clone(), i.weight)).collect(),
            transition: ms.last_transition,
            clips: playing().filter(|c| c.machine == Some(id)).map(|c| clip(c, c.local)).collect(),
        });
    }
    Some(state)
}

/// The motion matching nodes that play, by path.
fn matching_nodes(program: &Program, graph: &GraphRt, state: &GraphState, above: &str, out: &mut Vec<MatchingState>) {
    for ((node, state), name) in graph.nodes.iter().zip(&state.nodes).zip(&graph.names) {
        let path = format!("{above}{name}");
        match (node, state) {
            (NodeRt::Machine(machine), NodeState::Machine(state)) => {
                for instance in &state.stack {
                    let inside = &machine.states[instance.state];
                    matching_nodes(program, &inside.graph, &instance.graph, &format!("{path}/{}/", inside.name), out);
                }
            }
            (NodeRt::Match(node), NodeState::Match(state)) => {
                let (set, Some((clip, cursor))) = (&program.sets[node.set], state.playing) else { continue };
                let point = |(place, yaw): (Vec2, f32)| [place.x, place.y, yaw.to_degrees()];
                out.push(MatchingState {
                    path,
                    set: set.name.clone(),
                    clip: program.clips[clip].name.clone(),
                    time: cursor.time,
                    cost: state.last.cost,
                    stay: state.last.stay,
                    costs: state.costs(set),
                    searches: state.last.searches,
                    jumps: state.last.jumps,
                    wanted: set.ahead.iter().map(|t| point(state.wanted().at(*t))).collect(),
                    found: set.row_at(clip, cursor.time).map(|row| set.way_of(row).into_iter().map(point).collect()).unwrap_or_default(),
                });
            }
            _ => {}
        }
    }
}

/// How much each node of the active graphs counts, by path.
fn node_weights(graph: &GraphRt, state: &GraphState, above: &str, out: &mut Vec<(String, f32)>) {
    for (((node, state), name), weight) in graph.nodes.iter().zip(&state.nodes).zip(&graph.names).zip(&state.weights) {
        let path = format!("{above}{name}");
        if let (NodeRt::Machine(machine), NodeState::Machine(state)) = (node, state) {
            for instance in &state.stack {
                let inside = &machine.states[instance.state];
                // A state with only a clip has no graph to show.
                if inside.graph.names != [inside.name.clone()] {
                    node_weights(&inside.graph, &instance.graph, &format!("{path}/{}/", inside.name), out);
                }
            }
        }
        match out.iter_mut().find(|(p, _)| *p == path) {
            Some((_, sum)) => *sum = (*sum + weight).min(1.0),
            None => out.push((path, *weight)),
        }
    }
}

fn kind_of(value: AnimValue) -> String {
    match value {
        AnimValue::Float(_) => "float".into(),
        AnimValue::Bool(_) => "bool".into(),
        AnimValue::Point(_) | AnimValue::Entity(_) | AnimValue::Nothing => "target".into(),
    }
}

fn value_of(value: AnimValue) -> Value {
    match value {
        AnimValue::Float(x) => json!(x),
        AnimValue::Bool(b) => json!(b),
        AnimValue::Point(point) => json!(point.to_array()),
        AnimValue::Entity(entity) => json!({ "entity": entity.to_bits() }),
        AnimValue::Nothing => Value::Null,
    }
}

fn list(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let mut query = world.query_filtered::<(Entity, &Animator, Option<&AnimatorRuntime>), Without<AnimPreviewModel>>();
    let mut animators: Vec<AnimatorRow> = query
        .iter(world)
        .map(|(entity, animator, runtime)| AnimatorRow {
            entity: entity.to_bits(),
            name: String::new(),
            graph: animator.graph.clone(),
            states: runtime
                .and_then(|r| {
                    let compiled = r.compiled.as_ref()?;
                    let program = &compiled.program;
                    let current = |id| {
                        let state = r.state.graph.machine(&program.graph, id)?.stack.last()?.state;
                        Some(program.machine(id)?.states[state].name.clone())
                    };
                    Some((0..program.machines.len()).filter_map(current).collect())
                })
                .unwrap_or_default(),
            error: runtime.and_then(|r| r.error.clone()),
        })
        .collect();
    for row in &mut animators {
        row.name = name_of(world, Entity::from_bits(row.entity));
    }
    animators.sort_by(|a, b| a.name.cmp(&b.name).then(a.entity.cmp(&b.entity)));
    to_json(AnimatorList { animators })
}

fn inspect(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: EntityRef = parse_params(params)?;
    let entity = entity_from(world, request.entity)?;
    to_json(animator_state(world, entity).ok_or_else(|| invalid_params("the entity has no Animator"))?)
}

/// A JSON value for a parameter: number, boolean; for a target a point, an object, nothing.
fn anim_value(value: &Value) -> Result<AnimValue, bevy::remote::BrpError> {
    match value {
        Value::Bool(b) => Ok(AnimValue::Bool(*b)),
        Value::Number(n) => Ok(AnimValue::Float(n.as_f64().unwrap_or(0.0) as f32)),
        Value::Null => Ok(AnimValue::Nothing),
        Value::Array(_) => serde_json::from_value::<[f32; 3]>(value.clone()).map(|p| AnimValue::Point(Vec3::from_array(p))).map_err(|_| invalid_params("a point is [x, y, z]")),
        Value::Object(object) => object
            .get("entity")
            .and_then(Value::as_u64)
            .and_then(Entity::try_from_bits)
            .map(AnimValue::Entity)
            .ok_or_else(|| invalid_params("an object is {\"entity\": number}")),
        _ => Err(invalid_params("a parameter value is a number, a boolean, a point [x, y, z] or {\"entity\": number}")),
    }
}

fn apply_param(animator: &mut Animator, name: &str, value: AnimValue) {
    match value {
        AnimValue::Float(x) => animator.set_float(name, x),
        AnimValue::Bool(b) => animator.set_bool(name, b),
        AnimValue::Point(point) => animator.set_point(name, point),
        AnimValue::Entity(entity) => animator.set_entity(name, Some(entity)),
        AnimValue::Nothing => animator.set_entity(name, None),
    }
}

fn set_param(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SetParam = parse_params(params)?;
    let entity = entity_from(world, request.entity)?;
    let value = anim_value(&request.value)?;
    let mut animator = world.get_mut::<Animator>(entity).ok_or_else(|| invalid_params("the entity has no Animator"))?;
    apply_param(&mut animator, &request.name, value);
    to_json(json!({ "name": request.name, "value": request.value }))
}

fn graph(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: GraphRef = parse_params(params)?;
    let library = world.resource::<AnimGraphLibrary>();
    let Some(entry) = library.get(&request.path) else {
        // First request: loading starts, ask again shortly.
        world.resource_mut::<GraphRequests>().0.push(request.path.clone());
        return to_json(GraphInfo { path: request.path, ..default() });
    };
    let mut info = GraphInfo { path: request.path.clone(), errors: entry.errors(), ready: matches!(entry.status, GraphStatus::Ready), ..default() };
    if let Some(handle) = &entry.asset {
        match world.resource::<Assets<AnimGraphAsset>>().get(handle).map(|a| a.def.clone()) {
            Some(Ok(def)) => info.graph = Some(def),
            Some(Err(err)) if info.errors.is_empty() => info.errors.push(err),
            _ => {}
        }
    }
    if let Some(compiled) = &entry.compiled {
        if info.graph.is_none() {
            info.graph = Some(compiled.def.clone());
        }
        info.clips = compiled
            .clips
            .iter()
            .zip(&compiled.def.clips)
            .map(|(c, d)| ClipInfo {
                name: c.name.clone(),
                source: c.source.clone(),
                duration: c.duration,
                looping: d.looping,
                root_motion: d.root_motion,
                retargeted: c.retargeted,
                root_distance: c.root.as_ref().map_or(0.0, |r| r.distance()),
                bytes: c.bytes as u64,
                events: d.events.clone(),
            })
            .collect();
        info.motion_sets = compiled
            .program
            .sets
            .iter()
            .map(|set| MotionSetInfo { name: set.name.clone(), poses: set.rows() as u32, seconds: set.seconds(), bytes: set.bytes() as u64 })
            .collect();
        info.bones = compiled.skeleton.bones.iter().map(|b| (b.name.clone(), b.parent)).collect();
    }
    to_json(info)
}

fn save_graph(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: SaveGraph = parse_params(params)?;
    if !crate::library::is_graph_path(&request.path) || request.path.contains("..") {
        return Err(invalid_params("the path must be a .oxanim file inside Content"));
    }
    let errors = request.graph.validate();
    let text = request.graph.to_ron().map_err(internal_error)?;
    let dir = world.resource::<AnimationContent>().content_dir.clone().ok_or_else(|| internal_error("the project Content folder is not known (packaged game?)"))?;
    let file = dir.join(&request.path);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|err| internal_error(err.to_string()))?;
    }
    // Atomic write: the editor's watcher never sees a half-written file.
    let temp = file.with_extension("oxanim.tmp");
    std::fs::write(&temp, &text).map_err(|err| internal_error(err.to_string()))?;
    std::fs::rename(&temp, &file).map_err(|err| internal_error(err.to_string()))?;
    // Immediately in the game, without waiting for the reimport.
    let handle = world.resource::<AnimGraphLibrary>().get(&request.path).and_then(|e| e.asset.clone());
    if let Some(handle) = handle
        && let Some(mut asset) = world.resource_mut::<Assets<AnimGraphAsset>>().get_mut(&handle)
    {
        *asset = AnimGraphAsset::parse(text.clone());
    }
    info!("animation graph saved: {}", file.display());
    to_json(json!({ "file": file.to_string_lossy(), "errors": errors }))
}

fn try_graph(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: TryGraph = parse_params(params)?;
    let handle = world.resource::<AnimGraphLibrary>().get(&request.path).and_then(|e| e.asset.clone());
    let handle = handle.ok_or_else(|| invalid_params("the graph is not loaded"))?;
    let Some(def) = request.graph else {
        // The file again.
        world.resource::<AssetServer>().reload(request.path.clone());
        return to_json(json!({ "errors": [] }));
    };
    let errors = def.validate();
    if errors.is_empty()
        && let Some(mut asset) = world.resource_mut::<Assets<AnimGraphAsset>>().get_mut(&handle)
    {
        *asset = AnimGraphAsset { text: String::new(), def: Ok(def) };
    }
    to_json(json!({ "errors": errors }))
}

fn no_preview() -> bevy::remote::BrpError {
    internal_error("the animation preview needs the renderer")
}

fn preview_open(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PreviewOpen = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    if !world.contains_resource::<AnimPreview>() {
        return Err(no_preview());
    }
    let size = request.size.map(UVec2::from_array).unwrap_or(preview::DEFAULT_SIZE);
    if let Some(clip) = request.clip {
        return preview_file(world, &clip, request.graph.as_deref(), request.model, request.travels, size);
    }
    let (key, model) = match (request.graph, request.model) {
        (Some(graph), model) => {
            // The model: the one indicated or the one of the definition.
            let library = world.resource::<AnimGraphLibrary>();
            let from_def = library.get(&graph).and_then(|e| e.compiled.as_ref().map(|c| c.def.model.clone()));
            let model = model.or(from_def).or_else(|| read_model_from_file(world, &graph));
            let Some(model) = model else {
                world.resource_mut::<GraphRequests>().0.push(graph.clone());
                return Err(internal_error("the graph is still loading: retry in a moment"));
            };
            (graph, model)
        }
        (None, Some(model)) => (model.clone(), model),
        (None, None) => return Err(invalid_params("give \"graph\" (.oxanim) or \"model\" (glTF)")),
    };
    world.resource_mut::<GraphRequests>().0.push(key.clone());
    preview::open(world, key.clone(), model.clone(), size);
    to_json(json!({ "graph": key, "model": model }))
}

/// The studio with a clip that is in no `.oxanim`: on the character of a graph, on a model, or
/// alone.
fn preview_file(world: &mut World, clip: &str, graph: Option<&str>, model: Option<String>, travels: bool, size: UVec2) -> BrpResult {
    let file = clip.split('#').next().unwrap_or(clip).to_owned();
    let character = match graph {
        Some(graph) => Some(read_def_from_file(world, graph).ok_or_else(|| invalid_params(format!("{graph} cannot be read")))?),
        None => model.map(|model| AnimGraphDef { model, ..default() }),
    };
    let on_character = character.is_some();
    let character = character.unwrap_or_else(|| AnimGraphDef { model: file, ..default() });
    // With a root bone the movement on the ground is the root motion, which the preview does
    // not apply; without, it stays in the pose and the character goes around.
    let root_bone = match (travels, character.root_bone.is_empty()) {
        (true, _) => String::new(),
        (false, false) => character.root_bone,
        (false, true) => "root".to_owned(),
    };
    let def = AnimGraphDef {
        model: character.model.clone(),
        clips: vec![ClipDef { name: "clip".into(), source: clip.to_owned(), root_motion: !root_bone.is_empty(), retarget: on_character, ..default() }],
        root_bone,
        graph: PoseGraph { nodes: vec![PoseNode { name: "Clip".into(), at: None, node: NodeKind::Play(PlayDef { motion: Motion::Clip("clip".into()), ..default() }) }], output: "Clip".into(), ..default() },
        ..default()
    };
    let key = format!("preview:{clip}:{}:{travels}", character.model);
    world.resource_mut::<AnimGraphLibrary>().give(&key, def);
    world.resource_mut::<GraphRequests>().0.push(key.clone());
    let open = world.resource::<AnimPreview>();
    let same_character = open.open && open.of_file && open.model_path == character.model && open.size == size;
    match open.model.filter(|_| same_character) {
        // The character stays: only what it plays changes.
        Some(model) => {
            if let Some(mut animator) = world.get_mut::<Animator>(model) {
                animator.graph.clone_from(&key);
            }
            world.resource_mut::<AnimPreview>().key.clone_from(&key);
        }
        None => preview::open(world, key.clone(), character.model.clone(), size),
    }
    preview::set_travels(world, travels);
    let mut preview = world.resource_mut::<AnimPreview>();
    preview.of_file = true;
    preview.in_place = !travels;
    to_json(json!({ "graph": key, "model": character.model }))
}

fn read_def_from_file(world: &World, path: &str) -> Option<AnimGraphDef> {
    let dir = world.resource::<AnimationContent>().content_dir.clone()?;
    AnimGraphDef::from_ron(&std::fs::read_to_string(dir.join(path)).ok()?).ok()
}

/// The model written in the `.oxanim`, reading the Content file.
fn read_model_from_file(world: &World, path: &str) -> Option<String> {
    let dir = world.resource::<AnimationContent>().content_dir.clone()?;
    let text = std::fs::read_to_string(dir.join(path)).ok()?;
    oxide_protocol::animation::AnimGraphDef::from_ron(&text).ok().map(|d| d.model).filter(|m| !m.is_empty())
}

fn preview_set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PreviewControl = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    let Some(mut preview) = world.get_resource_mut::<AnimPreview>() else { return Err(no_preview()) };
    if !preview.open {
        return Err(invalid_params("the preview is not open (oxide.animation.preview.open)"));
    }
    if let Some(clip) = &request.clip {
        preview.clip = (!clip.is_empty()).then(|| clip.clone());
    }
    if let Some(playing) = request.playing {
        preview.playing = playing;
    }
    if let Some(looping) = request.looping {
        preview.looping = looping;
    }
    if let Some(orbit) = request.orbit {
        preview.orbit = Vec3::from_array(orbit);
    }
    if let Some(in_place) = request.in_place {
        preview.in_place = in_place;
    }
    if request.steer.is_some() {
        preview.steer = request.steer;
    }
    if request.time.is_some() && request.playing.is_none() {
        preview.playing = false;
    }
    if let Some(show) = request.show {
        preview.show = show;
    }
    if let Some(bone) = &request.bone {
        preview.bone = (!bone.is_empty()).then(|| bone.clone());
    }
    let model = preview.model;
    let clip_name = preview.clip.clone();
    if let Some(size) = request.size {
        preview::resize(world, UVec2::from_array(size));
    }
    let Some(model) = model else { return to_json(json!({})) };
    let character = world.get::<GlobalTransform>(model).copied().unwrap_or_default();
    let graph = world.get::<Animator>(model).map(|animator| animator.graph.clone());
    let ready = world.get::<AnimatorRuntime>(model).is_some_and(|runtime| runtime.compiled.is_some() && Some(&runtime.key) == graph.as_ref());
    if let Some(mut animator) = world.get_mut::<Animator>(model) {
        for (name, value) in &request.params {
            let value = match anim_value(value)? {
                AnimValue::Point(point) => AnimValue::Point(character.transform_point(point)),
                value => value,
            };
            apply_param(&mut animator, name, value);
        }
        if let Some(speed) = request.speed {
            animator.speed = speed.max(0.0);
        }
        if (request.time.is_some() && request.playing.is_none()) || request.playing == Some(false) {
            animator.paused = true;
        }
    }
    if let Some(mut runtime) = world.get_mut::<AnimatorRuntime>(model) {
        if request.clip.is_some() {
            crate::animator::preview_clip(&mut runtime, clip_name.as_deref());
        }
        if request.restart {
            if let Some(compiled) = runtime.compiled.clone() {
                runtime.state = crate::graph::ProgramState::new(&compiled.program);
                crate::animator::preview_clip(&mut runtime, clip_name.as_deref());
            }
        }
        if let Some(time) = request.time.filter(|_| ready) {
            seek(&mut runtime, time);
        }
    }
    if !ready {
        world.resource_mut::<AnimPreview>().seek_to = request.time;
    }
    to_json(json!({}))
}

/// Brings the clip in preview (or the current state of the first layer) to the
/// given second. Whoever calls it handles the pause.
pub(crate) fn seek(runtime: &mut AnimatorRuntime, time: f32) {
    let Some(compiled) = runtime.compiled.clone() else { return };
    let program = &compiled.program;
    if let Some((clip, cursor)) = &mut runtime.state.preview {
        let t = time.clamp(0.0, program.clips[*clip].duration);
        *cursor = crate::graph::ClipCursor { time: t, prev: t, wraps: 0, weight: 1.0 };
    } else {
        runtime.state.graph.for_each_player(&program.graph, &mut |player, state| {
            let duration = player.motion.clips().iter().map(|&c| program.clips[c].duration).fold(1e-4f32, f32::max);
            state.seek(program, player, time / duration);
        });
    }
    // The output at once, even when paused.
    let mut values = runtime.values.clone();
    crate::graph::update(program, &mut runtime.state, &mut values, 0.0, &mut runtime.output);
}

fn preview_frame(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let Some(mut preview) = world.get_resource_mut::<AnimPreview>() else { return Err(no_preview()) };
    let mut frame = PreviewFrame {
        open: preview.open,
        frame: preview.frame,
        width: preview.size.x,
        height: preview.size.y,
        shared: preview.watch(),
        show: preview.show,
        bone: preview.bone.clone(),
        clip: preview.clip.clone(),
        playing: preview.playing,
        looping: preview.looping,
        error: preview.error.clone(),
        camera: preview.camera_of_frame,
        ..default()
    };
    let model = preview.model;
    if let Some(model) = model {
        if let Some(runtime) = world.get::<AnimatorRuntime>(model)
            && let Some(compiled) = &runtime.compiled
        {
            // The heaviest clip of the first state machine.
            let shown = runtime.output.contributions.iter().filter(|c| c.machine.is_none_or(|m| m == 0)).max_by(|a, b| a.local.total_cmp(&b.local));
            if let Some(shown) = shown {
                frame.time = shown.cursor.time;
                frame.duration = compiled.program.clips[shown.clip].duration;
                frame.scale = compiled.clips[shown.clip].scale;
            }
        }
        frame.state = animator_state(world, model);
        // As they are given: from the character.
        let to_model = world.get::<GlobalTransform>(model).map(|t| t.affine().inverse()).unwrap_or_default();
        for param in frame.state.iter_mut().flat_map(|state| &mut state.params).filter(|param| param.kind == "target") {
            if let Ok(point) = serde_json::from_value::<[f32; 3]>(param.value.clone()) {
                param.value = json!(to_model.transform_point3(Vec3::from_array(point)).to_array());
            }
        }
        if frame.error.is_none() {
            frame.error = frame.state.as_ref().and_then(|s| s.error.clone());
        }
    }
    to_json(frame)
}

fn preview_close(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    if world.contains_resource::<AnimPreview>() {
        preview::close(world);
    }
    to_json(json!({ "closed": true }))
}
