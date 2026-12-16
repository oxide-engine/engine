//! BRP methods of the animation (`oxide.animation.*`), for the editor (Animation
//! panel, Asset Editor) and for the CLI. Names and types in
//! `oxide_protocol::animation`.

use crate::animator::{AnimValue, Animator, AnimatorRuntime};
use crate::asset::{AnimGraphAsset, to_ron};
use crate::library::{AnimGraphLibrary, GraphRequests, GraphStatus};
use crate::preview::{self, AnimPreview, AnimPreviewModel};
use crate::AnimationContent;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::animation::{
    AnimatorList, AnimatorRow, AnimatorState, ClipInfo, ClipState, EntityRef, GraphInfo, GraphRef, LayerMode, LayerState, ParamState, ParamValue,
    PreviewControl, PreviewFrame, PreviewOpen, SaveGraph, SetParam, methods,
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
    let def = &compiled.machine;
    state.params = def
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
            },
        })
        .collect();
    for (li, layer) in def.layers.iter().enumerate() {
        let Some(ls) = runtime.machine.layers.get(li) else { continue };
        let Some(current) = ls.stack.last() else { continue };
        let clips = runtime
            .output
            .contributions
            .iter()
            .filter(|c| c.layer == li && runtime.machine.preview.is_none())
            .map(|c| ClipState { clip: def.clips[c.clip].name.clone(), weight: c.layer_weight, time: c.cursor.time, duration: def.clips[c.clip].duration })
            .collect();
        state.layers.push(LayerState {
            name: layer.name.clone(),
            mode: match layer.mode {
                LayerMode::Override => "override".into(),
                LayerMode::Additive => "additive".into(),
            },
            weight: ls.weight,
            state: layer.states[current.state].name.clone(),
            state_time: current.time,
            normalized_time: current.normalized(def, li),
            fading: ls.stack[..ls.stack.len() - 1].iter().map(|i| (layer.states[i.state].name.clone(), i.weight)).collect(),
            clips,
        });
    }
    Some(state)
}

fn kind_of(value: AnimValue) -> String {
    match value {
        AnimValue::Float(_) => "float".into(),
        AnimValue::Bool(_) => "bool".into(),
    }
}

fn value_of(value: AnimValue) -> Value {
    match value {
        AnimValue::Float(x) => json!(x),
        AnimValue::Bool(b) => json!(b),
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
                    Some(
                        r.machine
                            .layers
                            .iter()
                            .enumerate()
                            .filter_map(|(li, l)| Some(compiled.machine.layers[li].states[l.stack.last()?.state].name.clone()))
                            .collect(),
                    )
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

/// A JSON value for a parameter: number, boolean.
fn anim_value(value: &Value) -> Result<AnimValue, bevy::remote::BrpError> {
    match value {
        Value::Bool(b) => Ok(AnimValue::Bool(*b)),
        Value::Number(n) => Ok(AnimValue::Float(n.as_f64().unwrap_or(0.0) as f32)),
        _ => Err(invalid_params("a parameter value is a number or a boolean")),
    }
}

fn apply_param(animator: &mut Animator, name: &str, value: AnimValue) {
    match value {
        AnimValue::Float(x) => animator.set_float(name, x),
        AnimValue::Bool(b) => animator.set_bool(name, b),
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
                events: d.events.clone(),
            })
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
    let text = to_ron(&request.graph).map_err(internal_error)?;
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

fn no_preview() -> bevy::remote::BrpError {
    internal_error("the animation preview needs the renderer")
}

fn preview_open(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PreviewOpen = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    if !world.contains_resource::<AnimPreview>() {
        return Err(no_preview());
    }
    let size = request.size.map(UVec2::from_array).unwrap_or(preview::DEFAULT_SIZE);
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

/// The model written in the `.oxanim`, reading the Content file.
fn read_model_from_file(world: &World, path: &str) -> Option<String> {
    let dir = world.resource::<AnimationContent>().content_dir.clone()?;
    let text = std::fs::read_to_string(dir.join(path)).ok()?;
    ron::from_str::<oxide_protocol::animation::AnimGraphDef>(&text).ok().map(|d| d.model).filter(|m| !m.is_empty())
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
    if request.time.is_some() {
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
    if let Some(mut animator) = world.get_mut::<Animator>(model) {
        for (name, value) in &request.params {
            apply_param(&mut animator, name, anim_value(value)?);
        }
        if let Some(speed) = request.speed {
            animator.speed = speed.max(0.0);
        }
        if request.time.is_some() || request.playing == Some(false) {
            animator.paused = true;
        }
    }
    if let Some(mut runtime) = world.get_mut::<AnimatorRuntime>(model) {
        if request.clip.is_some() {
            crate::animator::preview_clip(&mut runtime, clip_name.as_deref());
        }
        if request.restart {
            if let Some(compiled) = runtime.compiled.clone() {
                runtime.machine = crate::machine::MachineState::new(&compiled.machine);
                crate::animator::preview_clip(&mut runtime, clip_name.as_deref());
            }
        }
        if let Some(time) = request.time {
            seek(&mut runtime, time);
        }
    }
    to_json(json!({}))
}

/// Brings the clip in preview (or the current state of the first layer) to the
/// given second. Whoever calls it handles the pause.
fn seek(runtime: &mut AnimatorRuntime, time: f32) {
    let Some(compiled) = runtime.compiled.clone() else { return };
    let def = &compiled.machine;
    if let Some((clip, cursor)) = &mut runtime.machine.preview {
        let t = time.clamp(0.0, def.clips[*clip].duration);
        *cursor = crate::machine::ClipCursor { time: t, prev: t, wraps: 0, weight: 1.0 };
        // Output updated immediately, even when paused.
        let mut values = runtime.values.clone();
        crate::machine::update(def, &mut runtime.machine, &mut values, 0.0, &mut runtime.output);
        return;
    }
    for (li, layer) in runtime.machine.layers.iter_mut().enumerate() {
        let Some(top) = layer.stack.last_mut() else { continue };
        let state = &def.layers[li].states[top.state];
        let clips = state.motion.clips();
        let duration = clips.iter().map(|&c| def.clips[c].duration).fold(0.0f32, f32::max).max(1e-4);
        top.phase = (time / duration).max(0.0);
        top.time = time;
        for (k, cursor) in top.cursors.iter_mut().enumerate() {
            let d = def.clips[clips[k]].duration;
            let t = if def.clips[clips[k]].looping { (top.phase.fract()) * d } else { top.phase.clamp(0.0, 1.0) * d };
            *cursor = crate::machine::ClipCursor { time: t, prev: t, wraps: 0, weight: cursor.weight };
        }
    }
    let mut values = runtime.values.clone();
    crate::machine::update(def, &mut runtime.machine, &mut values, 0.0, &mut runtime.output);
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
        ..default()
    };
    let model = preview.model;
    if let Some(model) = model {
        if let Some(runtime) = world.get::<AnimatorRuntime>(model)
            && let Some(compiled) = &runtime.compiled
        {
            if let Some((clip, cursor)) = runtime.machine.preview {
                frame.time = cursor.time;
                frame.duration = compiled.clips[clip].duration;
            } else if let Some(top) = runtime.machine.current(0) {
                let def = &compiled.machine;
                let state = &def.layers[0].states[top.state];
                let dominant = top.cursors.iter().enumerate().max_by(|a, b| a.1.weight.total_cmp(&b.1.weight)).map(|(k, c)| (state.motion.clips()[k], *c));
                if let Some((clip, cursor)) = dominant {
                    frame.time = cursor.time;
                    frame.duration = def.clips[clip].duration;
                }
            }
        }
        frame.state = animator_state(world, model);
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
