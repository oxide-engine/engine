//! The animation editor from the control API: what is open and chosen, and the edits
//! to a graph. They go through the same session as the mouse: the draft of the
//! document, undo, the preview that follows.

use crate::control::Step;
use crate::panels::anim_document::{AnimSession, Selection, clip_files};
use crate::panels::anim_edit::{self, Inside, NewNode, Place};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use gpui::App;
use oxide_protocol::animation::{AnimGraphDef, ClipDef, Motion, MotionSetDef, ParamValue};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::mpsc;

/// What is open in the editor of `path`: the place, the choice, the state of the draft.
fn view(path: &str, cx: &mut App) -> Value {
    let session = AnimSession::get(path, cx);
    let session = session.read(cx);
    let selection = match &session.selection {
        Selection::Nothing => Value::Null,
        Selection::Nodes(names) => json!({ "nodes": names }),
        Selection::States(names) => json!({ "states": names }),
        Selection::Transition(index) => json!({ "transition": index }),
        Selection::Point(index) => json!({ "point": index }),
        Selection::Comment(index) => json!({ "comment": index }),
        Selection::Param(index) => json!({ "param": index }),
        Selection::Clip(index) => json!({ "clip": index }),
        Selection::MotionSet(index) => json!({ "motion_set": index }),
    };
    json!({
        "path": path,
        "place": session.place.text(),
        "selection": selection,
        "watch": session.watch,
        "characters": session.characters.iter().map(|row| json!({ "entity": row.entity, "name": row.name })).collect::<Vec<_>>(),
        "unsaved": crate::panels::asset_document::is_dirty(path),
        "errors": session.def().map(AnimGraphDef::validate).unwrap_or_default(),
        "refused": session.refused,
    })
}

fn text<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params.get(key).and_then(Value::as_str).with_context(|| format!("{key:?} required"))
}

fn names(value: &Value) -> Vec<String> {
    match value {
        Value::String(name) => vec![name.clone()],
        Value::Array(list) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// `animation.open`, after the document was opened: goes to a place, chooses, watches.
pub fn show(path: &str, params: &Value, cx: &mut App) -> Result<Value> {
    let session = AnimSession::get(path, cx);
    session.update(cx, |session, cx| -> Result<()> {
        session.read_file(cx);
        if let Some(place) = params.get("place").and_then(Value::as_str) {
            let def = session.def().context("the graph is not loaded yet")?;
            let place = Place::find(def, place).with_context(|| format!("{place:?} is not a graph, a state machine or a blend space of {path}"))?;
            session.go(place, cx);
        }
        if let Some(wanted) = params.get("select") {
            let index = || wanted.as_u64().or_else(|| wanted.as_object()?.values().next()?.as_u64()).map(|index| index as usize);
            let selection = match wanted.as_object().and_then(|o| o.keys().next()).map(String::as_str) {
                Some("transition") => Selection::Transition(index().context("transition: a number")?),
                Some("point") => Selection::Point(index().context("point: a number")?),
                Some("param") => Selection::Param(index().context("param: a number")?),
                Some("clip") => Selection::Clip(index().context("clip: a number")?),
                Some("motion_set") => Selection::MotionSet(index().context("motion_set: a number")?),
                _ if names(wanted).is_empty() => Selection::Nothing,
                _ if matches!(session.place.inside, Inside::Machine(_)) => Selection::States(names(wanted)),
                _ => Selection::Nodes(names(wanted)),
            };
            session.select(selection, cx);
        }
        if let Some(watch) = params.get("watch") {
            session.watch(watch.as_u64(), cx);
        }
        Ok(())
    })?;
    Ok(view(path, cx))
}

/// Puts the fields of `patch` in a value that can be written as JSON.
fn merged<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T, patch: &Value) -> Result<T, String> {
    fn merge(into: &mut Value, patch: &Value) {
        match (into, patch) {
            // One kind for another (`{"Clip": …}` for `{"Graph": …}`) replaces it.
            (Value::Object(into), Value::Object(patch)) if patch.len() != 1 || into.len() != 1 || into.keys().eq(patch.keys()) => {
                for (key, value) in patch {
                    merge(into.entry(key.clone()).or_insert(Value::Null), value);
                }
            }
            (into, patch) => *into = patch.clone(),
        }
    }
    let mut json = serde_json::to_value(value).map_err(|err| err.to_string())?;
    merge(&mut json, patch);
    serde_json::from_value(json).map_err(|err| err.to_string())
}

/// `add_clips`: the animations of a file that the graph does not have; answers with the names.
fn add_clips(def: &mut AnimGraphDef, edit: &Value, files: &anim_edit::ClipFiles) -> Result<Value, String> {
    let wanted = serde_json::from_value(edit.clone()).map_err(|err| err.to_string())?;
    anim_edit::add_clips(def, files, wanted).map(|names| json!(names))
}

/// One edit; answers with what it made.
fn apply(def: &mut AnimGraphDef, edit: &Value, bones: &[String]) -> Result<Value, String> {
    let need = |key: &str| text(edit, key).map(str::to_owned).map_err(|err| err.to_string());
    let given = |key: &str| edit.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let place_text = given("place");
    let place = Place::find(def, &place_text).ok_or_else(|| format!("{place_text:?} is not a graph, a state machine or a blend space"))?;
    let at = edit.get("at").and_then(|at| serde_json::from_value::<(f32, f32)>(at.clone()).ok());
    let no_graph = || format!("{place_text:?} is not a graph of nodes");
    let no_machine = || format!("{place_text:?} is not a state machine");
    match need("op")?.as_str() {
        "add_node" => {
            let kind = need("kind")?;
            let new = NewNode::ALL.into_iter().find(|new| new.title().eq_ignore_ascii_case(&kind));
            let new = new.ok_or_else(|| format!("no kind of node {kind:?}: {}", NewNode::ALL.map(NewNode::title).join(", ")))?;
            let mut name = anim_edit::add_node(def, &place, new, at.unwrap_or_default(), bones).ok_or_else(no_graph)?;
            if at.is_none()
                && let Some(node) = place.graph_mut(def).and_then(|graph| graph.node_mut(&name))
            {
                node.at = None;
            }
            if !given("name").is_empty() {
                anim_edit::rename_node(def, &place, &name, &given("name"))?;
                name = given("name").trim().to_owned();
            }
            for (pin, from) in edit.get("inputs").and_then(Value::as_object).into_iter().flatten() {
                anim_edit::connect(place.graph_mut(def).ok_or_else(no_graph)?, from.as_str().unwrap_or_default(), &name, pin)?;
            }
            Ok(json!(name))
        }
        "connect" => {
            let from = need("from")?;
            let graph = place.graph_mut(def).ok_or_else(no_graph)?;
            if graph.node(&from).is_none() {
                return Err(format!("no node {from:?}"));
            }
            let pin = if given("pin").is_empty() { "pose".to_owned() } else { given("pin") };
            anim_edit::connect(graph, &from, &given("to"), &pin).map(|()| Value::Null)
        }
        "disconnect" => {
            anim_edit::disconnect(place.graph_mut(def).ok_or_else(no_graph)?, &need("to")?, &need("pin")?);
            Ok(Value::Null)
        }
        "rename" => {
            let (old, new) = (need("old")?, need("new")?);
            match place.inside {
                Inside::Machine(_) => anim_edit::rename_state(place.states_mut(def).ok_or_else(no_machine)?, &old, &new)?,
                _ => anim_edit::rename_node(def, &place, &old, &new)?,
            }
            Ok(Value::Null)
        }
        "remove" => {
            if let Some(nodes) = edit.get("nodes") {
                anim_edit::remove_nodes(def, &place, &names(nodes))?;
            } else if let Some(states) = edit.get("states") {
                anim_edit::remove_states(place.states_mut(def).ok_or_else(no_machine)?, &names(states))?;
            } else if let Some(index) = edit.get("transition").and_then(Value::as_u64) {
                let machine = place.states_mut(def).ok_or_else(no_machine)?;
                if index as usize >= machine.transitions.len() {
                    return Err(format!("no transition {index}"));
                }
                machine.transitions.remove(index as usize);
            } else {
                return Err("remove: nodes, states or transition".into());
            }
            Ok(Value::Null)
        }
        "add_state" => {
            let motion = match edit.get("motion") {
                Some(motion) => serde_json::from_value::<Motion>(motion.clone()).map_err(|err| err.to_string())?,
                None => {
                    let first = def.clips.first().map(|clip| clip.name.clone()).unwrap_or_default();
                    Motion::Clip(if given("clip").is_empty() { first } else { given("clip") })
                }
            };
            let name = if given("name").is_empty() { "New State".to_owned() } else { given("name") };
            Ok(json!(anim_edit::add_state(place.states_mut(def).ok_or_else(no_machine)?, &name, motion, at)))
        }
        "add_transition" => anim_edit::add_transition(place.states_mut(def).ok_or_else(no_machine)?, &need("from")?, &need("to")?).map(|index| json!(index)),
        "add_clip" => {
            let clip: ClipDef = serde_json::from_value(edit.get("value").cloned().ok_or("add_clip: \"value\" required")?).map_err(|err| err.to_string())?;
            if clip.name.is_empty() || clip.source.is_empty() {
                return Err("add_clip: \"name\" and \"source\" (<glb>#<animation>) required".into());
            }
            // The same name again: the clip was made again.
            match def.clips.iter_mut().find(|known| known.name == clip.name) {
                Some(known) => *known = clip,
                None => def.clips.push(clip),
            }
            Ok(Value::Null)
        }
        "add_motion_set" => {
            let new = anim_edit::new_motion_set(def);
            let mut set = match edit.get("value") {
                Some(value) => serde_json::from_value::<MotionSetDef>(value.clone()).map_err(|err| err.to_string())?,
                None => new.clone(),
            };
            // The final name before the set goes in: a value is often the copy of another
            // set, and the nodes that search that one must not follow.
            if !given("name").is_empty() {
                set.name = given("name");
            } else if set.name.is_empty() {
                set.name = new.name;
            }
            anim_edit::push_motion_set(def, set)?;
            Ok(json!(def.motion_sets.last().map(|set| &set.name)))
        }
        "remove_motion_set" => {
            let name = need("name")?;
            let index = def.motion_sets.iter().position(|set| set.name == name).ok_or_else(|| format!("no motion set {name:?}"))?;
            anim_edit::remove_motion_set(def, index).map(|()| Value::Null)
        }
        "add_param" => {
            let value = serde_json::from_value::<ParamValue>(edit.get("default").cloned().unwrap_or(json!({ "Float": 0.0 }))).map_err(|err| err.to_string())?;
            let index = anim_edit::add_param(def, value);
            if !given("name").is_empty() {
                anim_edit::rename_param(def, index, &given("name"))?;
            }
            Ok(json!(def.parameters[index].name))
        }
        "remove_param" => {
            let name = need("name")?;
            let index = def.parameters.iter().position(|p| p.name == name).ok_or_else(|| format!("no parameter {name:?}"))?;
            anim_edit::remove_param(def, index).map(|()| Value::Null)
        }
        "set" => {
            let patch = edit.get("value").ok_or("set: \"value\" required")?;
            if let Some(name) = edit.get("node").and_then(Value::as_str) {
                let node = place.graph_mut(def).ok_or_else(no_graph)?.node_mut(name).ok_or_else(|| format!("no node {name:?}"))?;
                let kept = (node.name.clone(), std::mem::discriminant(&node.node));
                let new = merged(node, &json!({ "node": wrap_kind(&node.node, patch) }))?;
                if std::mem::discriminant(&new.node) != kept.1 {
                    return Err("set changes the fields of a node, not its kind".into());
                }
                *node = new;
                node.name = kept.0;
            } else if let Some(name) = edit.get("state").and_then(Value::as_str) {
                let machine = place.states_mut(def).ok_or_else(no_machine)?;
                let state = machine.states.iter_mut().find(|state| state.name == name).ok_or_else(|| format!("no state {name:?}"))?;
                let mut new = merged(state, patch)?;
                new.name = name.to_owned();
                *state = new;
            } else if let Some(index) = edit.get("transition").and_then(Value::as_u64) {
                let machine = place.states_mut(def).ok_or_else(no_machine)?;
                let transition = machine.transitions.get_mut(index as usize).ok_or_else(|| format!("no transition {index}"))?;
                *transition = merged(transition, patch)?;
            } else if let Some(name) = edit.get("clip").and_then(Value::as_str) {
                let clip = def.clips.iter_mut().find(|clip| clip.name == name).ok_or_else(|| format!("no clip {name:?}"))?;
                let mut new = merged(clip, patch)?;
                new.name = name.to_owned();
                *clip = new;
            } else if let Some(name) = edit.get("motion_set").and_then(Value::as_str) {
                let set = def.motion_sets.iter_mut().find(|set| set.name == name).ok_or_else(|| format!("no motion set {name:?}"))?;
                let mut new = merged(set, patch)?;
                new.name = name.to_owned();
                *set = new;
            } else {
                return Err("set: node, state, transition, clip or motion_set".into());
            }
            Ok(Value::Null)
        }
        op => Err(format!("no operation {op:?}: add_node, connect, disconnect, rename, remove, add_state, add_transition, add_clip, add_clips, add_param, remove_param, add_motion_set, remove_motion_set, set")),
    }
}

/// The fields of a node are inside its kind: `{"weight": 0.5}` for `{"Blend": {"weight": 0.5}}`.
fn wrap_kind(node: &oxide_protocol::animation::NodeKind, patch: &Value) -> Value {
    match serde_json::to_value(node) {
        Ok(Value::Object(kind)) if kind.len() == 1 && !patch.as_object().is_some_and(|patch| patch.keys().eq(kind.keys())) => {
            json!({ kind.keys().next().expect("one").clone(): patch })
        }
        _ => patch.clone(),
    }
}

/// `animation.edit`: all the edits, or none, as a single step to undo. The files of `add_clips`
/// can be long to read: the editor goes on in the meantime.
pub fn edit(params: Value, cx: &mut App) -> Result<Step> {
    let path = text(&params, "path")?.to_owned();
    if !path.to_ascii_lowercase().ends_with(".oxanim") {
        bail!("only a .oxanim can be edited");
    }
    let edits = match params.get("edits") {
        Some(Value::Array(edits)) => edits.clone(),
        Some(other) => vec![other.clone()],
        None => Vec::new(),
    };
    let model = model_of(&path, cx)?;
    let mut reads = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        if edit.get("op").and_then(Value::as_str) == Some("add_clips") {
            let read = text(edit, "file").and_then(|file| clip_files(&model, file, cx).map_err(|err| anyhow!(err)));
            reads.push((index, read.with_context(|| format!("edit {index}"))?));
        }
    }
    if reads.is_empty() {
        return change(&path, &edits, &HashMap::new(), &params, cx).map(Step::Done);
    }
    let (sender, files) = mpsc::channel();
    Ok(Step::Finish {
        work: Box::new(move || {
            for (index, read) in reads {
                let _ = sender.send((index, read().map_err(|err| anyhow!("edit {index}: {err}"))?));
            }
            Ok(Value::Null)
        }),
        finish: Box::new(move |_, cx| {
            // The clips were compared with the skeleton of that model.
            ensure!(model_of(&path, cx)? == model, "the model of the graph changed while the files were read: try again");
            change(&path, &edits, &files.try_iter().collect(), &params, cx)
        }),
    })
}

/// The character of a graph.
fn model_of(path: &str, cx: &mut App) -> Result<String> {
    AnimSession::get(path, cx).update(cx, |session, cx| {
        session.read_file(cx);
        Ok(session.def().context("the graph cannot be read")?.model.clone())
    })
}

/// Makes the edits; `files`: what was read for the `add_clips`, by number of the edit.
fn change(path: &str, edits: &[Value], files: &HashMap<usize, anim_edit::ClipFiles>, params: &Value, cx: &mut App) -> Result<Value> {
    let made = AnimSession::get(path, cx).update(cx, |session, cx| -> Result<Vec<Value>> {
        let bones: Vec<String> = session.info.as_ref().map(|info| info.bones.iter().map(|(name, _)| name.clone()).collect()).unwrap_or_default();
        let mut made = Vec::new();
        if !edits.is_empty() {
            let done = session.try_edit(
                |def| {
                    for (index, edit) in edits.iter().enumerate() {
                        let done = match files.get(&index) {
                            Some(files) => add_clips(def, edit, files),
                            None => apply(def, edit, &bones),
                        };
                        made.push(done.map_err(|err| format!("edit {index}: {err}"))?);
                    }
                    Ok(())
                },
                cx,
            );
            if done.is_none() {
                return Err(anyhow!(session.refused.clone().unwrap_or_default()));
            }
        }
        match params.get("then").and_then(Value::as_str) {
            Some("save") => session.save(cx),
            Some("revert") => session.revert(cx),
            Some("undo") => session.undo(cx),
            Some("redo") => session.redo(cx),
            Some(other) => bail!("then: save, revert, undo or redo, not {other:?}"),
            None => {}
        }
        Ok(made)
    })?;
    let mut out = view(path, cx);
    out["made"] = json!(made);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def() -> AnimGraphDef {
        AnimGraphDef::from_ron(&anim_edit::new_graph("a.glb", &["Idle".into(), "Run".into()]).unwrap()).unwrap()
    }

    #[test]
    fn an_agent_builds_a_graph() {
        let mut def = def();
        let bones = ["neck_01".to_owned(), "Head".to_owned()];
        let edits = json!([
            { "op": "add_clip", "value": { "name": "Wave", "source": "clips/wave.glb#wave", "retarget": true } },
            { "op": "add_state", "place": "Body", "name": "Run", "clip": "Run" },
            { "op": "add_param", "name": "speed" },
            { "op": "add_motion_set", "name": "Walks", "value": { "clips": [{ "clip": "Wave", "tags": [{ "name": "never", "from": 1.0 }] }] } },
            { "op": "set", "motion_set": "Walks", "value": { "weights": { "feet_position": 2.0 } } },
            { "op": "add_node", "kind": "motion matching", "name": "Legs" },
            { "op": "add_transition", "place": "Body", "from": "Idle", "to": "Run" },
            { "op": "set", "place": "Body", "transition": 0, "value": { "when": [{ "param": "speed", "test": { "Greater": 1.0 } }], "exit_time": null, "blend": "Inertial" } },
            { "op": "add_node", "kind": "look at", "name": "Eyes", "inputs": { "pose": "Body" } },
            { "op": "set", "node": "Eyes", "value": { "max_angle": 60.0 } },
            { "op": "connect", "from": "Eyes", "to": "" },
            { "op": "set", "clip": "Run", "value": { "root_motion": true } }
        ]);
        for edit in edits.as_array().unwrap() {
            apply(&mut def, edit, &bones).unwrap_or_else(|err| panic!("{edit}: {err}"));
        }
        assert_eq!(def.validate(), Vec::<String>::new());
        assert_eq!(def.graph.output, "Eyes");
        let machine = def.graph.machine("Body").unwrap();
        assert_eq!(machine.transitions[0].exit_time, None);
        assert_eq!(machine.transitions[0].duration, 0.2, "what is not given stays");
        let look = serde_json::to_value(&def.graph.node("Eyes").unwrap().node).unwrap();
        assert_eq!((look["LookAt"]["max_angle"].as_f64(), look["LookAt"]["pose"].as_str()), (Some(60.0), Some("Body")));
        assert!(def.clip("Run").unwrap().root_motion);
        let walks = def.motion_set("Walks").unwrap();
        assert_eq!((walks.clips.len(), walks.weights.feet_position, walks.weights.path_direction), (1, 2.0, 1.5));
        assert!(def.clip("Wave").is_some_and(|clip| clip.retarget && clip.looping));
    }

    #[test]
    fn a_copy_of_a_motion_set_leaves_the_nodes_where_they_are() {
        let mut def = def();
        apply(&mut def, &json!({ "op": "add_node", "kind": "motion matching", "name": "Legs" }), &[]).unwrap();
        let mut copy = serde_json::to_value(&def.motion_sets[0]).unwrap();
        let taken = def.motion_sets[0].name.clone();
        let add = |def: &mut AnimGraphDef, edit: Value| apply(def, &edit, &[]);
        assert_eq!(add(&mut def, json!({ "op": "add_motion_set", "name": "Fast", "value": copy })), Ok(json!("Fast")));
        let mut searched = Vec::new();
        def.for_each_motion_set(|set| searched.push(set.clone()));
        assert_eq!(searched, [taken.clone()]);
        // A name that is taken is refused, however it is given; none at all: a free one.
        assert!(add(&mut def, json!({ "op": "add_motion_set", "value": copy })).unwrap_err().contains(&taken));
        assert!(add(&mut def, json!({ "op": "add_motion_set", "name": "Fast" })).is_err());
        assert_eq!(def.motion_sets.len(), 2);
        copy["name"] = json!("");
        let made = add(&mut def, json!({ "op": "add_motion_set", "value": copy })).unwrap();
        assert_eq!((made.as_str(), def.motion_sets.len()), (Some(def.motion_sets[2].name.as_str()), 3));
        assert_eq!(def.validate(), Vec::<String>::new());
    }

    #[test]
    fn the_clips_of_a_file_are_added_as_the_editor_does() {
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide_runtime/assets/mannequin");
        let files = anim_edit::ClipFiles { file: anim_edit::ClipFile::read(&content, "Mannequin.glb", 1.0).unwrap(), model: None };
        let mut def = def();
        let made = add_clips(&mut def, &json!({ "op": "add_clips", "file": "Mannequin.glb", "root_motion": true }), &files).unwrap();
        assert!(made.as_array().unwrap().contains(&json!("Idle_Loop")), "{made}");
        assert!(def.clips[2..].iter().all(|clip| clip.retarget && clip.root_motion && clip.source.starts_with("Mannequin.glb#")));
        assert_eq!(def.validate(), Vec::<String>::new());
        assert!(add_clips(&mut def, &json!({ "op": "add_clips", "retarget": "yes" }), &files).is_err());
    }

    #[test]
    fn a_state_becomes_a_graph_and_a_mistake_is_told() {
        let mut def = def();
        let graph = json!({ "Graph": { "nodes": [{ "name": "A", "node": { "Play": { "motion": { "Clip": "Run" } } } }], "output": "A" } });
        apply(&mut def, &json!({ "op": "set", "place": "Body", "state": "Idle", "value": { "motion": graph } }), &[]).unwrap();
        assert_eq!(def.validate(), Vec::<String>::new());
        assert_eq!(Place::find(&def, "Body/Idle").unwrap().graph(&def).unwrap().output, "A");
        for (edit, told) in [
            (json!({ "op": "fly" }), "add_node"),
            (json!({ "op": "add_node", "kind": "Teapot" }), "Two Bone IK"),
            (json!({ "op": "add_state", "place": "" }), "not a state machine"),
            (json!({ "op": "connect", "from": "Nobody", "to": "" }), "Nobody"),
            (json!({ "op": "add_node", "place": "Moon", "kind": "Blend" }), "Moon"),
        ] {
            let err = apply(&mut def, &edit, &[]).unwrap_err();
            assert!(err.contains(told), "{edit}: {err}");
        }
    }
}
