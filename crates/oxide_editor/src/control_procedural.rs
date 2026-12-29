//! The control API of the procedural graphs (`procedural.*`, `docs/procedural.md`): the library of
//! nodes, the graphs as files, and what the level made of them.

use std::collections::HashMap;

use anyhow::{Context as _, Result, anyhow, bail};
use gpui::App;
use oxide_procedural::nodes::{self, Initial, NodeDef, PinType};
use oxide_procedural::{EXTENSION, Graph, NodeId, PinRef, Value as Set, WeightedModel};
use oxide_protocol::editor_control::methods;
use oxide_protocol::procedural::{ShowPoints, methods as game};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::control::{Step, client};
use crate::i18n::trf;
use crate::project::ProjectState;
use crate::session::Session;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::PROCEDURAL_NODES => Ok(Step::Done(library())),
        methods::PROCEDURAL_GET => (|| {
            let path = path_of(params)?;
            Ok(Step::Done(told(path, &read(path, cx)?)))
        })(),
        methods::PROCEDURAL_SET => (|| {
            let path = path_of(params)?;
            let graph = given(params.get("graph").context("`graph`: the graph, as RON text or as JSON")?)?;
            write(path, &graph, cx)?;
            Ok(Step::Done(told(path, &graph)))
        })(),
        methods::PROCEDURAL_EDIT => (|| {
            let path = path_of(params)?;
            let edits: Vec<Edit> = serde_json::from_value(params.get("edits").cloned().context("`edits`")?)?;
            // A graph that is not there yet begins empty.
            let mut graph = if is_new(path, cx)? { Graph::default() } else { read(path, cx)? };
            let names = apply(&mut graph, edits)?;
            write(path, &graph, cx)?;
            let mut answer = told(path, &graph);
            answer["names"] = json!(names);
            Ok(Step::Done(answer))
        })(),
        methods::PROCEDURAL_CONVERT => (|| {
            let entity = params.get("entity").and_then(Value::as_u64).context("`entity`: the object with the graph")?;
            Session::global(cx).update(cx, |session, cx| session.convert_procedural(entity, cx));
            Ok(Step::Done(json!({ "entity": entity })))
        })(),
        methods::PROCEDURAL_SHOW => (|| {
            let points = ShowPoints { graph: path_of(params)?.to_owned(), node: params.get("node").and_then(Value::as_u64) };
            let client = client(cx)?;
            Ok(Step::Offload { work: Box::new(move || client.call(game::SHOW, Some(serde_json::to_value(points)?))), after: None })
        })(),
        methods::PROCEDURAL_STATE => client(cx).map(|client| Step::Offload { work: Box::new(move || client.call(game::STATE, None)), after: None }),
        _ => return None,
    };
    Some(result)
}

fn path_of(params: &Value) -> Result<&str> {
    params.get("path").and_then(Value::as_str).with_context(|| format!("`path` of a .{EXTENSION}"))
}

fn told(path: &str, graph: &Graph) -> Value {
    let problems: Vec<Value> = graph.check().into_iter().map(|problem| json!({ "node": problem.node, "text": problem.text })).collect();
    let parameters = graph.parameters().into_iter().map(|p| json!({ "name": p.name, "default": p.default, "min": p.min, "max": p.max }));
    json!({ "path": path, "graph": graph, "text": graph.to_ron(), "problems": problems, "parameters": parameters.collect::<Vec<_>>() })
}

fn type_name(ty: PinType) -> &'static str {
    match ty {
        PinType::Points => "points",
        PinType::Shape => "shape",
        PinType::Number => "number",
    }
}

fn library() -> Value {
    let initial = |initial: Initial| match initial {
        Initial::Required => json!("required"),
        Initial::Nothing => Value::Null,
        Initial::Number(number) => json!(number),
        Initial::Flag(flag) => json!(flag),
        Initial::Text(text) => json!(text),
        Initial::NoModels => json!([]),
    };
    let node = |def: &NodeDef| {
        let inputs: Vec<Value> = def.inputs.iter().map(|pin| json!({ "name": pin.name, "label": pin.label, "type": type_name(pin.ty), "initial": initial(pin.initial) })).collect();
        let props: Vec<Value> = def.props.iter().map(|prop| json!({ "name": prop.name, "label": prop.label, "initial": initial(prop.initial), "choices": prop.choices })).collect();
        let outputs: Vec<Value> = def.outputs.iter().map(|pin| json!({ "name": pin.name, "type": type_name(pin.ty) })).collect();
        json!({ "kind": def.kind, "title": def.title, "category": def.category, "description": def.description, "inputs": inputs, "properties": props, "outputs": outputs })
    };
    json!({ "nodes": nodes::all().iter().map(node).collect::<Vec<_>>() })
}

fn given(value: &Value) -> Result<Graph> {
    match value {
        Value::String(text) => Graph::from_ron(text).map_err(|error| anyhow!(error)),
        other => Ok(serde_json::from_value(other.clone())?),
    }
}

/// A node of the graph: its number, or the name that an `add` of the same call gave it.
#[derive(Deserialize)]
#[serde(untagged)]
enum Which {
    Number(u64),
    Name(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Edit {
    Add {
        kind: String,
        #[serde(default, rename = "as")]
        name: String,
        at: Option<[f32; 2]>,
        #[serde(default)]
        set: Map<String, Value>,
    },
    /// `node`, and beside it each property with its value.
    Set(Map<String, Value>),
    /// Back to what a property or an input is by default.
    Reset { node: Which, name: String },
    Link { from: Which, output: Option<String>, to: Which, input: Option<String> },
    Unlink { node: Which, input: String },
    Remove { node: Which },
    Move { node: Which, to: [f32; 2] },
    Describe { text: String },
}

/// Makes the changes, all of them or none; the numbers of the nodes that got a name.
fn apply(graph: &mut Graph, edits: Vec<Edit>) -> Result<HashMap<String, NodeId>> {
    let mut new = graph.clone();
    let mut names: HashMap<String, NodeId> = HashMap::new();
    for (index, edit) in edits.into_iter().enumerate() {
        apply_one(&mut new, &mut names, edit).with_context(|| format!("edit {index}"))?;
    }
    new.mend_parameters(graph);
    *graph = new;
    Ok(names)
}

fn apply_one(graph: &mut Graph, names: &mut HashMap<String, NodeId>, edit: Edit) -> Result<()> {
    let find = |graph: &Graph, which: &Which| -> Result<NodeId> {
        let id = match which {
            Which::Number(number) => NodeId(*number),
            Which::Name(name) => *names.get(name).with_context(|| format!("no `add` gave the name \"{name}\""))?,
        };
        graph.node(id).map(|_| id).with_context(|| format!("there is no node {id}"))
    };
    match edit {
        Edit::Add { kind, name, at, set } => {
            let def = nodes::find(&kind).with_context(|| format!("there is no node \"{kind}\": `procedural.nodes` lists them"))?;
            // Without a place, after the last one.
            let last = graph.nodes.last().map_or([0., 0.], |node| [node.pos[0] + 260., node.pos[1]]);
            let node = graph.add(&kind, at.unwrap_or(last));
            for (name, value) in set {
                graph.set(node, &name, value_for(def, &name, &value)?);
            }
            if !name.is_empty() {
                names.insert(name, node);
            }
        }
        Edit::Set(mut set) => {
            let node = serde_json::from_value(set.remove("node").context("`node` is missing")?).context("a node is its number, or the name that `add` gave it")?;
            let node = find(graph, &node)?;
            let def = graph.node(node).and_then(|node| nodes::find(&node.kind)).context("a node that this version does not know")?;
            for (name, value) in set {
                graph.set(node, &name, value_for(def, &name, &value)?);
            }
        }
        Edit::Reset { node, name } => {
            let node = find(graph, &node)?;
            graph.node_mut(node).map(|node| node.set.remove(&name));
        }
        Edit::Link { from, output, to, input } => {
            let (from, to) = (find(graph, &from)?, find(graph, &to)?);
            let def = |id: NodeId| graph.node(id).and_then(|node| nodes::find(&node.kind)).context("a node that this version does not know");
            let (gives, takes) = (def(from)?, def(to)?);
            let output = match &output {
                Some(name) => name.clone(),
                None => gives.outputs.first().context("nothing comes out of that node")?.name.to_owned(),
            };
            let ty = gives.outputs.iter().find(|pin| pin.name == output).map(|pin| pin.ty);
            let input = match &input {
                Some(name) => name.clone(),
                None => {
                    let fitting = || takes.inputs.iter().filter(|pin| Some(pin.ty) == ty);
                    let pin = fitting().find(|pin| graph.source_of(to, pin.name).is_none()).or_else(|| fitting().next());
                    pin.context("no input of that node takes it")?.name.to_owned()
                }
            };
            graph.can_link((from, &output), (to, &input)).map_err(|why| anyhow!("{why}"))?;
            graph.link((from, &output), (to, &input));
        }
        Edit::Unlink { node, input } => {
            let node = find(graph, &node)?;
            graph.unlink(&PinRef::new(node, &input));
        }
        Edit::Remove { node } => {
            let node = find(graph, &node)?;
            graph.remove(node);
        }
        Edit::Move { node, to } => {
            let node = find(graph, &node)?;
            graph.node_mut(node).context("no node")?.pos = to;
        }
        Edit::Describe { text } => graph.description = text,
    }
    Ok(())
}

/// A plain JSON value as the property or the input `name` of a node takes it.
fn value_for(def: &NodeDef, name: &str, value: &Value) -> Result<Set> {
    let initial = def.initial(name).with_context(|| format!("{} has nothing called \"{name}\"", def.title))?;
    let models = |value: &Value| -> Result<Vec<WeightedModel>> {
        let one = |value: &Value| match value {
            Value::String(model) => Ok(WeightedModel { model: model.clone(), weight: 1.0 }),
            other => serde_json::from_value(other.clone()).context("a model is its path, or { \"model\", \"weight\" }"),
        };
        value.as_array().context("a list of models")?.iter().map(one).collect()
    };
    Ok(match initial {
        Initial::Number(_) => Set::Number(value.as_f64().with_context(|| format!("\"{name}\" is a number"))? as f32),
        Initial::Flag(_) => Set::Flag(value.as_bool().with_context(|| format!("\"{name}\" is true or false"))?),
        Initial::Text(_) => {
            let text = value.as_str().with_context(|| format!("\"{name}\" is a text"))?;
            let choices = def.props.iter().find(|prop| prop.name == name).map_or(&[][..], |prop| prop.choices);
            if !choices.is_empty() && !choices.contains(&text) {
                bail!("\"{name}\" is one of {}", choices.join(", "));
            }
            Set::Text(text.to_owned())
        }
        Initial::NoModels => Set::Models(models(value)?),
        Initial::Required | Initial::Nothing => bail!("\"{name}\" is not a value: connect it with `link`"),
    })
}

fn is_new(path: &str, cx: &App) -> Result<bool> {
    Ok(!crate::asset_actions::open(cx)?.join(path).exists())
}

pub fn read_text(path: &str, cx: &App) -> Result<String> {
    std::fs::read_to_string(crate::asset_actions::open(cx)?.join(path)).with_context(|| format!("cannot read {path}"))
}

pub fn read(path: &str, cx: &App) -> Result<Graph> {
    Graph::from_ron(&read_text(path, cx)?).with_context(|| path.to_owned())
}

/// Writes the file, and says its text; the running game reads it again by itself.
pub fn write(path: &str, graph: &Graph, cx: &mut App) -> Result<String> {
    if !path.ends_with(&format!(".{EXTENSION}")) {
        bail!("{path} is not a .{EXTENSION}");
    }
    let file = crate::asset_actions::open(cx)?.join(path);
    let is_new = !file.exists();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let text = graph.to_ron();
    std::fs::write(file, &text)?;
    if is_new {
        ProjectState::global(cx).update(cx, |state, cx| state.import_all(trf("New {path}", &[("path", &path)]), cx));
    }
    Ok(text)
}

/// Puts an object that uses the graph in the middle of the viewport.
pub fn place(path: &str, cx: &mut App) {
    let path = path.to_owned();
    Session::global(cx).update(cx, |session, cx| session.spawn_asset(path, Some(crate::session::Spot::Viewport([0.5, 0.5])), None, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(graph: &mut Graph, edits: Value) -> Result<HashMap<String, NodeId>> {
        apply(graph, serde_json::from_value(edits)?)
    }

    #[test]
    fn a_whole_graph_is_made_in_one_call() {
        let mut graph = Graph::default();
        let names = edit(
            &mut graph,
            json!([
                { "add": { "kind": "scatter", "as": "all", "set": { "spacing": 6 } } },
                { "add": { "kind": "spline_strip", "as": "road", "set": { "spline": "Road" } } },
                { "add": { "kind": "outside", "as": "beside" } },
                { "add": { "kind": "models", "as": "trees", "set": { "models": ["oak.glb", { "model": "pine.glb", "weight": 2 }], "draw_distance": 300 } } },
                { "link": { "from": "all", "to": "beside" } },
                { "link": { "from": "road", "to": "beside" } },
                { "link": { "from": "beside", "to": "trees" } },
                { "set": { "node": "beside", "border": 3 } },
                { "describe": { "text": "A wood" } },
            ]),
        )
        .unwrap();
        assert!(graph.check().is_empty(), "{:?}", graph.check());
        assert_eq!(graph.source_of(names["beside"], "shape").unwrap().node, names["road"]);
        assert_eq!(graph.node(names["beside"]).unwrap().number("border"), 3.0);
        assert_eq!(Graph::from_ron(&graph.to_ron()).unwrap(), graph);
    }

    #[test]
    fn what_cannot_be_is_said_and_nothing_changes() {
        let mut graph = Graph::example();
        let before = graph.clone();
        for (wrong, why) in [
            (json!([{ "remove": { "node": 1 } }, { "add": { "kind": "tree" } }]), "no node \"tree\""),
            (json!([{ "set": { "node": 1, "colour": 3 } }]), "nothing called \"colour\""),
            (json!([{ "set": { "node": 1, "spacing": "wide" } }]), "is a number"),
            (json!([{ "set": { "node": 1, "inside": 3 } }]), "connect it"),
            (json!([{ "link": { "from": 3, "to": 2 } }]), "in a circle"),
            (json!([{ "link": { "from": "trees", "to": 2 } }]), "gave the name"),
            (json!([{ "remove": { "node": 40 } }]), "no node 40"),
        ] {
            let error = format!("{:#}", edit(&mut graph, wrong).unwrap_err());
            assert!(error.contains(why), "{error}");
            assert_eq!(graph, before);
        }
    }

    #[test]
    fn a_parameter_stays_between_its_smallest_and_its_largest() {
        let mut graph = Graph::default();
        let set = json!({ "name": "Between trees", "default": 5, "min": 3, "max": 12 });
        let node = edit(&mut graph, json!([{ "add": { "kind": "parameter", "as": "p", "set": set } }])).unwrap()["p"];
        let mut after = |set: Value| {
            edit(&mut graph, json!([{ "set": set }])).unwrap();
            ["default", "min", "max"].map(|name| graph.node(node).unwrap().number(name))
        };
        assert_eq!(after(json!({ "node": node.0, "default": 0 })), [3.0, 3.0, 12.0]);
        assert_eq!(after(json!({ "node": node.0, "default": 40 })), [12.0, 3.0, 12.0]);
        assert_eq!(after(json!({ "node": node.0, "max": 8 })), [8.0, 3.0, 8.0]);
        // The one that was changed wins over the other.
        assert_eq!(after(json!({ "node": node.0, "min": 10 })), [10.0, 10.0, 10.0]);
        assert_eq!(after(json!({ "node": node.0, "max": 6 })), [6.0, 6.0, 6.0]);
    }

    #[test]
    fn the_library_says_what_each_node_takes() {
        let library = library();
        let nodes = library["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), nodes::all().len());
        let scatter = nodes.iter().find(|node| node["kind"] == "scatter").unwrap();
        assert_eq!(scatter["inputs"][1], json!({ "name": "spacing", "label": "Distance (m)", "type": "number", "initial": 8.0 }));
    }
}
