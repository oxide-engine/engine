//! Control API of the graph materials (`material.*`): an agent reads and
//! edits the open graph the way the user would with the mouse. Every change
//! goes through the editor document (undo, validation, preview, live version
//! in the game): no direct writes to files, except `material.new`.

use crate::material::editor::MaterialEditor;
use crate::material::instance::InstanceEditor;
use crate::material::preview::{MESHES, Preview};
use crate::material::{self, NewAsset, OpenEditor};
use crate::session::Session;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use oxide_render::material_graph::core::codegen::Severity;
use oxide_render::material_graph::core::nodes::{self, PinDefault, PinKind};
use oxide_render::material_graph::core::{BlendMode, NodeId, PinRef, RampStop, ShadingModel, Value as GraphValue, WeatherResponse};
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    method.starts_with("material.").then(|| run(method, params, cx))
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params.get(key).and_then(Value::as_str).with_context(|| format!("{key} required"))
}

fn node_param(params: &Value, key: &str) -> Result<NodeId> {
    params.get(key).and_then(Value::as_u64).map(NodeId).with_context(|| format!("{key} required (a node id)"))
}

/// `[node, "pin"]` or `{ "node": id, "pin": "name" }`.
fn pin_param(params: &Value, key: &str) -> Result<PinRef> {
    let value = params.get(key).with_context(|| format!("{key} required: [node id, \"pin\"]"))?;
    let (node, pin) = match value {
        Value::Array(items) if items.len() == 2 => (items[0].as_u64(), items[1].as_str()),
        Value::Object(map) => (map.get("node").and_then(Value::as_u64), map.get("pin").and_then(Value::as_str)),
        _ => (None, None),
    };
    match (node, pin) {
        (Some(node), Some(pin)) => Ok(PinRef::new(NodeId(node), pin)),
        _ => bail!("{key} must be [node id, \"pin\"]"),
    }
}

/// A JSON value of the type of `like` (the current value of the property or pin).
pub fn value_from_json(value: &Value, like: Option<&GraphValue>) -> Result<GraphValue> {
    let numbers = |items: &[Value]| items.iter().map(|item| item.as_f64().map(|x| x as f32)).collect::<Option<Vec<f32>>>();
    Ok(match (value, like) {
        (Value::Bool(b), _) => GraphValue::Bool(*b),
        (Value::Number(n), Some(GraphValue::Int(_))) => GraphValue::Int(n.as_f64().unwrap_or(0.).round() as i32),
        (Value::Number(n), Some(GraphValue::Bool(_))) => GraphValue::Bool(n.as_f64().unwrap_or(0.) > 0.5),
        (Value::Number(n), _) => GraphValue::Float(n.as_f64().unwrap_or(0.) as f32),
        (Value::String(text), Some(GraphValue::Texture(_))) => GraphValue::Texture(text.replace('\\', "/")),
        (Value::String(text), _) => GraphValue::Text(text.clone()),
        // The stops of a ramp: [{ "position", "color": [r, g, b, a?] }].
        (Value::Array(items), Some(GraphValue::Ramp(_))) => GraphValue::Ramp(
            items
                .iter()
                .map(|item| {
                    let position = item.get("position").and_then(Value::as_f64).context("a stop needs a position")? as f32;
                    let color = item.get("color").and_then(Value::as_array).context("a stop needs a color [r, g, b, a]")?;
                    let color = numbers(color).context("a color holds numbers")?;
                    let color = match color.as_slice() {
                        [r, g, b] => [*r, *g, *b, 1.],
                        [r, g, b, a] => [*r, *g, *b, *a],
                        _ => bail!("a color has 3 or 4 numbers"),
                    };
                    Ok(RampStop::new(position, color))
                })
                .collect::<Result<Vec<_>>>()?,
        ),
        (Value::Array(items), like) => {
            let v = numbers(items).context("an array value must hold numbers")?;
            match (v.as_slice(), like) {
                ([r, g, b], Some(GraphValue::Color(_))) => GraphValue::Color([*r, *g, *b, 1.]),
                ([r, g, b, a], Some(GraphValue::Color(_))) => GraphValue::Color([*r, *g, *b, *a]),
                ([x, y], _) => GraphValue::Vec2([*x, *y]),
                ([x, y, z], _) => GraphValue::Vec3([*x, *y, *z]),
                ([x, y, z, w], _) => GraphValue::Vec4([*x, *y, *z, *w]),
                _ => bail!("an array value must have 2, 3 or 4 numbers"),
            }
        }
        _ => bail!("unsupported value: use a number, a bool, a string or an array of numbers"),
    })
}

pub fn value_to_json(value: &GraphValue) -> Value {
    match value {
        GraphValue::Float(x) => json!(x),
        GraphValue::Int(i) => json!(i),
        GraphValue::Bool(b) => json!(b),
        GraphValue::Vec2(v) => json!(v),
        GraphValue::Vec3(v) => json!(v),
        GraphValue::Vec4(v) | GraphValue::Color(v) => json!(v),
        GraphValue::Text(text) | GraphValue::Texture(text) => json!(text),
        GraphValue::Ramp(stops) => json!(stops.iter().map(|stop| json!({ "position": stop.position, "color": stop.color })).collect::<Vec<_>>()),
    }
}

fn kind_name(kind: PinKind) -> &'static str {
    match kind {
        PinKind::Fixed(ty) => ty.label(),
        PinKind::Dynamic => "Dynamic",
        PinKind::Any => "Any",
    }
}

/// The node editor of the path; opens the document if needed.
fn graph_editor(params: &Value, cx: &mut App) -> Result<Entity<MaterialEditor>> {
    let path = str_param(params, "path")?.replace('\\', "/");
    open_document(&path, cx)?;
    match material::editor_for(&path) {
        Some(OpenEditor::Graph(editor)) => Ok(editor),
        Some(OpenEditor::Instance(_)) => bail!("{path} is a material instance: use material.instance_state and material.instance_set"),
        None => bail!("cannot open {path}"),
    }
}

fn instance_editor(params: &Value, cx: &mut App) -> Result<Entity<InstanceEditor>> {
    let path = str_param(params, "path")?.replace('\\', "/");
    open_document(&path, cx)?;
    match material::editor_for(&path) {
        Some(OpenEditor::Instance(editor)) => Ok(editor),
        Some(OpenEditor::Graph(_)) => bail!("{path} is a material graph: use material.state"),
        None => bail!("cannot open {path}"),
    }
}

fn open_document(path: &str, cx: &mut App) -> Result<()> {
    if material::editor_for(path).is_some() {
        return Ok(());
    }
    let workspace = Workspace::try_global(cx).context("no project is open")?;
    workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.to_owned(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
    // The panel creates the editor on the first draw: here it is needed right away.
    material::ensure_open(path, cx).map_err(|error| anyhow::anyhow!(error))
}

/// Changes the preview view with the given parameters and returns it.
fn preview_view(preview: &mut Preview, params: &Value) -> Result<Value> {
    let number = |key: &str| params.get(key).and_then(Value::as_f64).map(|x| x as f32);
    if params.get("reset").and_then(Value::as_bool) == Some(true) {
        preview.reset_view();
    }
    if let Some(name) = params.get("mesh").and_then(Value::as_str) {
        let (mesh, _) = MESHES.into_iter().find(|(mesh, _)| *mesh == name).with_context(|| format!("unknown mesh '{name}'"))?;
        preview.set_mesh(mesh);
    }
    if let Some(unlit) = params.get("unlit").and_then(Value::as_bool) {
        preview.set_unlit(unlit);
    }
    if ["yaw", "pitch", "distance"].into_iter().any(|key| params.get(key).is_some()) {
        preview.yaw = number("yaw").unwrap_or(preview.yaw).rem_euclid(360.);
        preview.pitch = number("pitch").unwrap_or(preview.pitch).clamp(-85., 85.);
        preview.distance = number("distance").unwrap_or(preview.distance).clamp(1., 12.);
        preview.touch();
    }
    Ok(json!({
        "mesh": preview.mesh,
        "unlit": preview.unlit,
        "yaw": preview.yaw,
        "pitch": preview.pitch,
        "distance": preview.distance,
        "connected": preview.connected,
        "has_image": preview.image.is_some(),
        "latency_ms": preview.latency.map(|latency| latency.as_secs_f64() * 1000.),
        "images": preview.images,
        "error": preview.error,
    }))
}

fn graph_json(editor: &MaterialEditor) -> Value {
    let doc = &editor.doc;
    let nodes: Vec<Value> = doc
        .graph
        .nodes
        .iter()
        .map(|node| {
            let pins = doc.pins.get(&node.id).cloned().unwrap_or_default();
            let def = nodes::find(&node.kind);
            json!({
                "id": node.id.0,
                "kind": node.kind,
                "title": def.map(|def| def.title),
                "pos": node.pos,
                "selected": doc.selection.contains(&node.id),
                "note": node.note,
                "props": node.props.iter().map(|(name, value)| (name.clone(), value_to_json(value))).collect::<serde_json::Map<_, _>>(),
                "inputs": pins.inputs.iter().map(|pin| {
                    let source = doc.graph.source_of(node.id, &pin.name);
                    json!({
                        "name": pin.name,
                        "type": kind_name(pin.kind),
                        "from": source.map(|source| json!([source.node.0, source.pin])),
                        "value": node.inputs.get(&pin.name).map(value_to_json).or_else(|| match &pin.default {
                            PinDefault::Value(value) => Some(value_to_json(value)),
                            _ => None,
                        }),
                        "required": pin.default == PinDefault::Required,
                    })
                }).collect::<Vec<_>>(),
                "outputs": pins.outputs.iter().map(|(name, _, kind)| json!({
                    "name": name,
                    "type": doc.output_type(&PinRef::new(node.id, name)).map_or(kind_name(*kind), |ty| ty.label()),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let settings = &doc.graph.settings;
    json!({
        "path": doc.path,
        "kind": if editor.is_function() { "function" } else { "material" },
        "dirty": doc.is_dirty(),
        "can_undo": doc.can_undo(),
        "can_redo": doc.can_redo(),
        "settings": {
            "blend": settings.blend.label(),
            "shading": settings.shading.label(),
            "two_sided": settings.two_sided,
            "weather": settings.weather.label(),
            "mask_threshold": settings.opacity_mask_threshold,
            "max_wpo_displacement": settings.max_wpo_displacement,
            "displacement_magnitude": settings.displacement_magnitude,
            "displacement_center": settings.displacement_center,
            "tessellation_edge": settings.tessellation_edge,
            "displacement_distance": settings.displacement_distance,
        },
        "nodes": nodes,
        "links": doc.graph.links.iter().map(|link| json!({ "from": [link.from.node.0, link.from.pin], "to": [link.to.node.0, link.to.pin] })).collect::<Vec<_>>(),
        "comments": doc.graph.comments.iter().map(|comment| json!({ "id": comment.id.0, "title": comment.title, "pos": comment.pos, "size": comment.size })).collect::<Vec<_>>(),
        "parameters": doc.graph.parameters().iter().map(|parameter| json!({
            "name": parameter.name,
            "group": parameter.group,
            "type": parameter.default.pin_type().map(|ty| ty.label()),
            "default": value_to_json(&parameter.default),
            "static": parameter.is_static,
            "node": parameter.node.0,
        })).collect::<Vec<_>>(),
        "errors": doc.errors(),
        "diagnostics": doc.validation.diagnostics.iter().map(|d| json!({
            "node": d.node.map(|node| node.0),
            "pin": d.pin,
            "error": d.severity == Severity::Error,
            "message": d.message,
        })).collect::<Vec<_>>(),
    })
}

fn instance_json(editor: &InstanceEditor) -> Value {
    let inherited = editor.inherited();
    json!({
        "path": editor.path,
        "parent": editor.instance.parent,
        "graph": inherited.graph,
        "chain": inherited.chain,
        "error": inherited.error,
        "dirty": editor.is_dirty(),
        "parameters": inherited.parameters.iter().map(|parameter| json!({
            "name": parameter.name,
            "group": parameter.group,
            "type": parameter.default.pin_type().map(|ty| ty.label()),
            "static": parameter.is_static,
            "overridden": editor.instance.overrides.contains_key(&parameter.name),
            "value": value_to_json(&editor.effective(parameter)),
            "default": value_to_json(&parameter.default),
        })).collect::<Vec<_>>(),
    })
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    match method {
        methods::MATERIAL_LIST => Ok(json!(
            material::open_paths()
                .into_iter()
                .map(|path| json!({ "path": path, "dirty": material::is_dirty(&path) }))
                .collect::<Vec<_>>()
        )),
        methods::MATERIAL_NODE_TYPES => Ok(json!(
            nodes::all()
                .iter()
                .filter(|def| def.kind != nodes::MATERIAL_OUTPUT)
                .map(|def| json!({
                    "kind": def.kind,
                    "title": def.title,
                    "category": def.category,
                    "description": def.description,
                    "inputs": def.inputs.iter().map(|pin| json!({ "name": pin.name, "type": kind_name(pin.kind) })).collect::<Vec<_>>(),
                    "outputs": def.outputs.iter().map(|pin| json!({ "name": pin.name, "type": kind_name(pin.kind) })).collect::<Vec<_>>(),
                    "props": def.props.iter().map(|prop| json!({ "name": prop.name, "default": value_to_json(&prop.default), "choices": prop.choices })).collect::<Vec<_>>(),
                    "shortcut": material::placement::hint(def.kind),
                    "icon": material::canvas::node_icon(def.kind),
                }))
                .collect::<Vec<_>>()
        )),
        methods::MATERIAL_NEW => {
            let what = match params.get("kind").and_then(Value::as_str).unwrap_or("material") {
                "material" => NewAsset::Material,
                "function" => NewAsset::Function,
                "instance" => NewAsset::Instance,
                other => bail!("unknown kind '{other}': material, function or instance"),
            };
            let project = crate::project::ProjectState::global(cx);
            // The folder and (for an instance) the parent are those of the Content Browser.
            if let Some(folder) = params.get("folder").and_then(Value::as_str) {
                let folder = folder.trim_matches('/').replace('\\', "/");
                project.update(cx, |state, _| state.folder = folder);
            }
            if let Some(parent) = params.get("parent").and_then(Value::as_str) {
                let parent = parent.replace('\\', "/");
                project.update(cx, |state, _| state.selected = Some(parent));
            }
            let path = material::create(what, cx).map_err(|error| anyhow::anyhow!(error))?;
            Ok(json!({ "path": path, "note": "the document opens when the import has seen the file" }))
        }
        methods::MATERIAL_STATE => {
            let editor = graph_editor(params, cx)?;
            Ok(graph_json(editor.read(cx)))
        }
        methods::MATERIAL_ADD_NODE => {
            let editor = graph_editor(params, cx)?;
            let kind = str_param(params, "kind")?.to_owned();
            let function = params.get("function").and_then(Value::as_str).map(str::to_owned);
            if kind != "comment" && nodes::find(&kind).is_none() {
                bail!("unknown node kind '{kind}': see material.node_types");
            }
            let pos = [params.get("x").and_then(Value::as_f64).unwrap_or(0.) as f32, params.get("y").and_then(Value::as_f64).unwrap_or(0.) as f32];
            let props = params.get("props").and_then(Value::as_object).cloned().unwrap_or_default();
            let id = editor.update(cx, |editor, cx| -> Result<NodeId> {
                if kind == nodes::MATERIAL_OUTPUT && editor.doc.graph.output_node().is_some() {
                    bail!("the material already has its Material Output");
                }
                let id = match (kind.as_str(), &function) {
                    ("comment", _) => editor.doc.add_comment(pos),
                    (nodes::FUNCTION_CALL, Some(function)) => editor.doc.add_function_call(function, pos),
                    _ => editor.doc.add_node(&kind, pos),
                };
                for (name, value) in &props {
                    let like = editor.doc.graph.node(id).and_then(|node| node.props.get(name)).cloned();
                    let value = value_from_json(value, like.as_ref())?;
                    editor.doc.edit_live(|graph| graph.set_prop(id, name, value));
                }
                cx.notify();
                Ok(id)
            })?;
            Ok(json!({ "node": id.0 }))
        }
        methods::MATERIAL_REMOVE => {
            let editor = graph_editor(params, cx)?;
            let ids: Vec<NodeId> = params.get("nodes").and_then(Value::as_array).context("nodes required: [ids]")?.iter().filter_map(Value::as_u64).map(NodeId).collect();
            let removed = editor.update(cx, |editor, cx| {
                editor.doc.selection = ids.into_iter().collect();
                let removed = editor.doc.delete_selection();
                cx.notify();
                removed
            });
            Ok(json!({ "removed": removed }))
        }
        methods::MATERIAL_CONNECT => {
            let editor = graph_editor(params, cx)?;
            let (from, to) = (pin_param(params, "from")?, pin_param(params, "to")?);
            editor.update(cx, |editor, cx| {
                let known = |pin: &PinRef, output: bool| {
                    editor.doc.pins.get(&pin.node).is_some_and(|pins| if output { pins.outputs.iter().any(|(name, _, _)| *name == pin.pin) } else { pins.inputs.iter().any(|p| p.name == pin.pin) })
                };
                if !known(&from, true) {
                    bail!("node {} has no output '{}'", from.node, from.pin);
                }
                if !known(&to, false) {
                    bail!("node {} has no input '{}'", to.node, to.pin);
                }
                editor.doc.connect(from, to).map_err(|problem| anyhow::anyhow!(problem))?;
                cx.notify();
                Ok(())
            })?;
            Ok(json!({ "errors": editor.read(cx).doc.errors() }))
        }
        methods::MATERIAL_DISCONNECT => {
            let editor = graph_editor(params, cx)?;
            let node = node_param(params, "node")?;
            let pin = str_param(params, "pin")?.to_owned();
            let output = params.get("output").and_then(Value::as_bool) == Some(true);
            editor.update(cx, |editor, cx| {
                editor.doc.disconnect_pin(node, &pin, output);
                cx.notify();
            });
            Ok(Value::Null)
        }
        methods::MATERIAL_SET => {
            let editor = graph_editor(params, cx)?;
            let node = node_param(params, "node")?;
            let value = params.get("value").cloned();
            let prop = params.get("prop").and_then(Value::as_str).map(str::to_owned);
            let input = params.get("input").and_then(Value::as_str).map(str::to_owned);
            let position = params.get("pos").and_then(Value::as_array).and_then(|p| Some([p.first()?.as_f64()? as f32, p.get(1)?.as_f64()? as f32]));
            editor.update(cx, |editor, cx| -> Result<()> {
                let current = editor.doc.graph.node(node).with_context(|| format!("no node {node}"))?.clone();
                match (&prop, &input, position) {
                    (Some(prop), _, _) => {
                        let value = value.clone().context("value required")?;
                        let default = nodes::find(&current.kind).and_then(|def| def.props.iter().find(|p| p.name == prop)).map(|p| p.default.clone());
                        let like = current.props.get(prop).cloned().or(default).with_context(|| format!("the node has no property '{prop}'"))?;
                        // The default of a parameter has the type of the parameter.
                        let value = value_from_json(&value, Some(&like))?;
                        let value = like.pin_type().and_then(|ty| value.coerce(ty)).unwrap_or(value);
                        editor.doc.edit("Edit Property", |graph| graph.set_prop(node, prop, value));
                    }
                    (None, Some(input), _) => {
                        let value = value.clone().context("value required")?;
                        let pins = editor.doc.pins.get(&node).cloned().unwrap_or_default();
                        let pin = pins.inputs.iter().find(|p| p.name == *input).with_context(|| format!("the node has no input '{input}'"))?;
                        let like = current.inputs.get(input).cloned().or(match &pin.default {
                            PinDefault::Value(value) => Some(value.clone()),
                            _ => None,
                        });
                        let mut value = value_from_json(&value, like.as_ref())?;
                        if let PinKind::Fixed(ty) = pin.kind {
                            value = value.coerce(ty).with_context(|| format!("the input '{input}' is a {}", ty.label()))?;
                        }
                        editor.doc.edit("Edit Input", |graph| graph.set_input(node, input, value));
                    }
                    (None, None, Some(pos)) => editor.doc.edit("Move", |graph| {
                        if let Some(node) = graph.node_mut(node) {
                            node.pos = pos;
                        }
                    }),
                    _ => bail!("give prop, input or pos"),
                }
                cx.notify();
                Ok(())
            })?;
            Ok(json!({ "errors": editor.read(cx).doc.errors() }))
        }
        methods::MATERIAL_RESET => {
            let editor = graph_editor(params, cx)?;
            let node = node_param(params, "node")?;
            let prop = params.get("prop").and_then(Value::as_str).map(str::to_owned);
            let input = params.get("input").and_then(Value::as_str).map(str::to_owned);
            editor.update(cx, |editor, cx| -> Result<()> {
                let current = editor.doc.graph.node(node).with_context(|| format!("no node {node}"))?.clone();
                match (&prop, &input) {
                    (Some(prop), _) => {
                        crate::material::promote::prop_default(&current.kind, prop).with_context(|| format!("the node has no property '{prop}'"))?;
                        editor.doc.reset_prop(node, prop);
                    }
                    (None, Some(input)) => editor.doc.reset_input(node, input),
                    _ => bail!("give prop or input"),
                }
                cx.notify();
                Ok(())
            })?;
            Ok(json!({ "errors": editor.read(cx).doc.errors() }))
        }
        methods::MATERIAL_CONVERT => {
            let editor = graph_editor(params, cx)?;
            let node = node_param(params, "node")?;
            let to = str_param(params, "to")?.to_owned();
            let id = editor.update(cx, |editor, cx| match to.as_str() {
                "parameter" => editor.convert_to_parameter(node, cx),
                "constant" => editor.convert_to_constant(node, cx).map(|()| node),
                other => Err(format!("unknown target '{other}': parameter or constant")),
            });
            let id = id.map_err(|problem| anyhow::anyhow!(problem))?;
            Ok(json!({ "node": id.0, "parameters": editor.read(cx).doc.graph.parameters().iter().map(|p| p.name.clone()).collect::<Vec<_>>() }))
        }
        methods::MATERIAL_PROMOTE => {
            let editor = graph_editor(params, cx)?;
            let node = node_param(params, "node")?;
            let pin = str_param(params, "pin")?.to_owned();
            let at = match (params.get("x").and_then(Value::as_f64), params.get("y").and_then(Value::as_f64)) {
                (Some(x), Some(y)) => Some([x as f32, y as f32]),
                _ => None,
            };
            let id = editor.update(cx, |editor, cx| editor.promote_input(node, &pin, at, cx)).map_err(|problem| anyhow::anyhow!(problem))?;
            Ok(json!({ "node": id.0 }))
        }
        methods::MATERIAL_PLACE => {
            let editor = graph_editor(params, cx)?;
            let key = str_param(params, "key")?;
            let kind = material::placement::kind_for(key).with_context(|| {
                let keys: String = material::placement::KEYS.iter().map(|(key, _)| key.to_string()).collect::<Vec<_>>().join(" ");
                format!("'{key}' places no node: the keys are {keys}")
            })?;
            let at = [params.get("x").and_then(Value::as_f64).unwrap_or(0.) as f32, params.get("y").and_then(Value::as_f64).unwrap_or(0.) as f32];
            let id = editor.update(cx, |editor, cx| editor.place_node(kind, at, cx));
            Ok(json!({ "node": id.0, "kind": kind }))
        }
        methods::MATERIAL_DROP_ASSET => {
            let editor = graph_editor(params, cx)?;
            let asset = str_param(params, "asset")?.replace('\\', "/");
            let at = [params.get("x").and_then(Value::as_f64).unwrap_or(0.) as f32, params.get("y").and_then(Value::as_f64).unwrap_or(0.) as f32];
            let kind = crate::project::ProjectState::global(cx)
                .read(cx)
                .current
                .as_ref()
                .and_then(|project| project.record(&asset))
                .map(|record| record.kind)
                .with_context(|| format!("{asset} is not an asset of the project"))?;
            let label = crate::project::file_name(&asset).to_owned();
            let id = editor.update(cx, |editor, cx| editor.drop_asset(&asset, kind, &label, at, cx)).map_err(|problem| anyhow::anyhow!(problem))?;
            Ok(json!({ "node": id.0 }))
        }
        methods::MATERIAL_SETTINGS => {
            let editor = graph_editor(params, cx)?;
            let blend = match params.get("blend").and_then(Value::as_str) {
                Some(name) => Some(BlendMode::ALL.into_iter().find(|mode| mode.label().eq_ignore_ascii_case(name)).with_context(|| format!("unknown blend mode '{name}'"))?),
                None => None,
            };
            let shading = match params.get("shading").and_then(Value::as_str) {
                Some(name) => Some(ShadingModel::ALL.into_iter().find(|model| model.label().eq_ignore_ascii_case(name)).with_context(|| format!("unknown shading model '{name}'"))?),
                None => None,
            };
            let weather = match params.get("weather").and_then(Value::as_str) {
                Some(name) => Some(WeatherResponse::ALL.into_iter().find(|w| w.label().eq_ignore_ascii_case(name)).with_context(|| format!("unknown weather '{name}': automatic, none or custom"))?),
                None => None,
            };
            let two_sided = params.get("two_sided").and_then(Value::as_bool);
            let threshold = params.get("mask_threshold").and_then(Value::as_f64);
            let max_wpo = params.get("max_wpo_displacement").and_then(Value::as_f64);
            let magnitude = params.get("displacement_magnitude").and_then(Value::as_f64);
            let center = params.get("displacement_center").and_then(Value::as_f64);
            let tessellation = params.get("tessellation_edge").and_then(Value::as_f64);
            let distance = params.get("displacement_distance").and_then(Value::as_f64);
            editor.update(cx, |editor, cx| {
                editor.doc.edit("Material Settings", |graph| {
                    if let Some(blend) = blend {
                        graph.settings.blend = blend;
                    }
                    if let Some(shading) = shading {
                        graph.settings.shading = shading;
                    }
                    if let Some(weather) = weather {
                        graph.settings.weather = weather;
                    }
                    if let Some(two_sided) = two_sided {
                        graph.settings.two_sided = two_sided;
                    }
                    if let Some(threshold) = threshold {
                        graph.settings.opacity_mask_threshold = (threshold as f32).clamp(0., 1.);
                    }
                    if let Some(max_wpo) = max_wpo {
                        graph.settings.max_wpo_displacement = (max_wpo as f32).clamp(0., 100.);
                    }
                    if let Some(magnitude) = magnitude {
                        graph.settings.displacement_magnitude = (magnitude as f32).clamp(-100., 100.);
                    }
                    if let Some(center) = center {
                        graph.settings.displacement_center = (center as f32).clamp(0., 1.);
                    }
                    if let Some(tessellation) = tessellation {
                        graph.settings.tessellation_edge = (tessellation as f32).clamp(0., 100.);
                    }
                    if let Some(distance) = distance {
                        graph.settings.displacement_distance = (distance as f32).clamp(0., 1000.);
                    }
                });
                cx.notify();
            });
            Ok(graph_json(editor.read(cx))["settings"].clone())
        }
        methods::MATERIAL_PREVIEW => {
            let path = str_param(params, "path")?.replace('\\', "/");
            open_document(&path, cx)?;
            if let Some(on) = params.get("node_previews").and_then(Value::as_bool) {
                crate::settings::update(cx, |settings| settings.material_node_previews = on);
            }
            match material::editor_for(&path) {
                Some(OpenEditor::Graph(editor)) => editor.update(cx, |editor, cx| {
                    cx.notify();
                    preview_view(&mut editor.preview, params)
                }),
                Some(OpenEditor::Instance(editor)) => editor.update(cx, |editor, cx| {
                    cx.notify();
                    preview_view(&mut editor.preview, params)
                }),
                None => bail!("'{path}' is not open"),
            }
        }
        methods::MATERIAL_UNDO | methods::MATERIAL_REDO => {
            let path = str_param(params, "path")?.replace('\\', "/");
            open_document(&path, cx)?;
            let done = match material::editor_for(&path) {
                Some(OpenEditor::Graph(editor)) => editor.update(cx, |editor, cx| {
                    cx.notify();
                    if method == methods::MATERIAL_UNDO { editor.doc.undo() } else { editor.doc.redo() }
                }),
                Some(OpenEditor::Instance(editor)) => editor.update(cx, |editor, cx| {
                    cx.notify();
                    (if method == methods::MATERIAL_UNDO { editor.undo() } else { editor.redo() }).then(|| "Edit".to_owned())
                }),
                None => None,
            };
            Ok(json!({ "done": done }))
        }
        methods::MATERIAL_SAVE | methods::MATERIAL_REVERT => {
            let path = str_param(params, "path")?.replace('\\', "/");
            open_document(&path, cx)?;
            if method == methods::MATERIAL_SAVE {
                material::save(&path, cx)?;
            } else {
                match material::editor_for(&path) {
                    Some(OpenEditor::Graph(editor)) => editor.update(cx, |editor, cx| editor.revert(cx)),
                    Some(OpenEditor::Instance(editor)) => editor.update(cx, |editor, cx| editor.revert(cx)),
                    None => {}
                }
            }
            Ok(json!({ "path": path, "dirty": material::is_dirty(&path) }))
        }
        methods::MATERIAL_INSTANCE_STATE => {
            let editor = instance_editor(params, cx)?;
            Ok(instance_json(editor.read(cx)))
        }
        methods::MATERIAL_INSTANCE_SET => {
            let editor = instance_editor(params, cx)?;
            let parent = params.get("parent").and_then(Value::as_str).map(|p| p.replace('\\', "/"));
            let name = params.get("name").and_then(Value::as_str).map(str::to_owned);
            let value = params.get("value").cloned();
            editor.update(cx, |editor, cx| -> Result<()> {
                if let Some(parent) = parent {
                    editor.edit(|instance| instance.parent = parent);
                }
                if let Some(name) = name {
                    let parameter = editor.inherited().parameters.iter().find(|p| p.name == name).cloned().with_context(|| format!("the parent has no parameter '{name}'"))?;
                    match value {
                        // `null` (or no value) removes the override.
                        None | Some(Value::Null) => editor.edit(|instance| {
                            instance.overrides.remove(&name);
                        }),
                        Some(value) => {
                            let wanted = value_from_json(&value, Some(&parameter.default))?;
                            let ty = parameter.default.pin_type().context("parameter without a type")?;
                            let wanted = wanted.coerce(ty).with_context(|| format!("'{name}' is a {}", ty.label()))?;
                            editor.edit(|instance| {
                                instance.overrides.insert(name, wanted);
                            });
                        }
                    }
                }
                cx.notify();
                Ok(())
            })?;
            Ok(instance_json(editor.read(cx)))
        }
        methods::MATERIAL_ASSIGN => {
            let entity = params.get("entity").and_then(Value::as_u64).context("entity required")?;
            let path = str_param(params, "material")?.replace('\\', "/");
            let slot = params.get("slot").and_then(Value::as_str).map(str::to_owned);
            Session::global(cx).update(cx, |session, cx| {
                if let Some(slot) = slot {
                    session.assign_slot_material(entity, slot, path, cx);
                } else if path.is_empty() {
                    session.remove_component(entity, oxide_protocol::material::GRAPH_MATERIAL.to_owned(), cx);
                } else {
                    session.assign_material(entity, path, cx);
                }
            });
            Ok(Value::Null)
        }
        methods::MATERIAL_SLOTS => {
            let entity = params.get("entity").and_then(Value::as_u64).context("entity required")?;
            let slots = crate::control::client(cx)?.material_slots(entity, None)?;
            Ok(json!({ "slots": slots.slots }))
        }
        other => bail!("unknown method '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_values_take_the_type_of_what_they_replace() {
        let color = GraphValue::Color([0.; 4]);
        assert_eq!(value_from_json(&json!([1, 0.5, 0]), Some(&color)).unwrap(), GraphValue::Color([1., 0.5, 0., 1.]));
        assert_eq!(value_from_json(&json!([1, 0.5, 0]), None).unwrap(), GraphValue::Vec3([1., 0.5, 0.]));
        assert_eq!(value_from_json(&json!(3), Some(&GraphValue::Int(1))).unwrap(), GraphValue::Int(3));
        assert_eq!(value_from_json(&json!(0.25), None).unwrap(), GraphValue::Float(0.25));
        assert_eq!(value_from_json(&json!("a\\b.png"), Some(&GraphValue::Texture(String::new()))).unwrap(), GraphValue::Texture("a/b.png".into()));
        assert_eq!(value_from_json(&json!("xyz"), Some(&GraphValue::Text(String::new()))).unwrap(), GraphValue::Text("xyz".into()));
        assert!(value_from_json(&json!([1]), None).is_err());
        assert!(value_from_json(&json!({}), None).is_err());
        for value in [GraphValue::Vec2([1., 2.]), GraphValue::Bool(true), GraphValue::Float(0.5), GraphValue::Texture("t.png".into())] {
            assert_eq!(value_from_json(&value_to_json(&value), Some(&value)).unwrap(), value);
        }
        assert_eq!(pin_param(&json!({ "from": [3, "out"] }), "from").unwrap(), PinRef::new(NodeId(3), "out"));
        assert!(pin_param(&json!({ "from": [3] }), "from").is_err());
    }
}
