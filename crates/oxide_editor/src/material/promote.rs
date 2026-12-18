//! Parameters made from constants and pins, as in Unreal: "Convert to
//! Parameter" turns a constant node into the matching parameter node (same
//! node id, so the links stay), "Convert to Constant" goes back, and
//! "Promote to Parameter" on an unconnected input pin creates a parameter
//! node wired to it with the pin's value. A Texture Sample's own texture
//! becomes a Texture Parameter wired to its texture pin.
//!
//! Plain functions on the graph: the document wraps them in an undo step.

use oxide_render::material_graph::core::nodes;
use oxide_render::material_graph::core::{MaterialGraph, NodeId, PinRef, Value};

/// A constant node and the parameter node it becomes (same output pins).
const PAIRS: &[(&str, &str)] = &[
    ("constant", "scalar_parameter"),
    ("constant2", "vector2_parameter"),
    ("constant3", "vector3_parameter"),
    ("constant4", "vector_parameter"),
    ("color", "color_parameter"),
    ("bool_constant", "bool_parameter"),
    ("texture_object", "texture_parameter"),
];

/// What can be done on a node from its context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeConversion {
    /// A constant that becomes a parameter in place.
    ToParameter,
    /// A node with its own texture (Texture Sample, Normal Map…): the
    /// texture moves to a Texture Parameter wired to its texture pin.
    TextureToParameter,
    /// A parameter that becomes a constant in place.
    ToConstant,
}

/// The conversion a node offers, if any.
pub fn conversion_of(graph: &MaterialGraph, node: NodeId) -> Option<NodeConversion> {
    let node = graph.node(node)?;
    if PAIRS.iter().any(|(constant, _)| *constant == node.kind) {
        return Some(NodeConversion::ToParameter);
    }
    if PAIRS.iter().any(|(_, parameter)| *parameter == node.kind) {
        return Some(NodeConversion::ToConstant);
    }
    let def = nodes::find(&node.kind)?;
    let own_texture = def.props.iter().any(|prop| prop.name == "texture") && def.inputs.iter().any(|pin| pin.name == "texture");
    (own_texture && graph.source_of(node.id, "texture").is_none()).then_some(NodeConversion::TextureToParameter)
}

/// A parameter name not used yet: `base`, `base 2`, `base 3`…
pub fn unique_name(graph: &MaterialGraph, base: &str) -> String {
    let taken: Vec<&str> = graph.nodes.iter().filter_map(|node| node.prop_text("name")).collect();
    let base = if base.trim().is_empty() { "Param" } else { base.trim() };
    if !taken.contains(&base) {
        return base.to_owned();
    }
    (2..).map(|index| format!("{base} {index}")).find(|name| !taken.contains(&name.as_str())).unwrap_or_else(|| base.to_owned())
}

/// The label of the one input a node feeds ("Roughness"), if it feeds one.
fn fed_input_label(graph: &MaterialGraph, id: NodeId) -> Option<String> {
    let mut fed = graph.links.iter().filter(|link| link.from.node == id).map(|link| &link.to);
    let (Some(to), None) = (fed.next(), fed.next()) else { return None };
    let target = graph.node(to.node)?;
    let def = nodes::find(&target.kind)?;
    def.inputs.iter().find(|pin| pin.name == to.pin).map(|pin| pin.label.to_string())
}

/// A parameter name from a texture path: `textures/rock_albedo.png` → "Rock Albedo".
fn texture_name(path: &str) -> Option<String> {
    let stem = std::path::Path::new(path).file_stem()?.to_str()?;
    let words: Vec<String> = stem
        .split(|c: char| c == '_' || c == '-' || c == ' ')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// Turns a constant into the matching parameter (value → default) or a node's
/// own texture into a Texture Parameter. Returns the parameter node.
pub fn to_parameter(graph: &mut MaterialGraph, id: NodeId) -> Result<NodeId, String> {
    match conversion_of(graph, id) {
        Some(NodeConversion::ToParameter) => {
            let node = graph.node(id).ok_or("No such node.")?;
            let (_, parameter) = PAIRS.iter().find(|(constant, _)| *constant == node.kind).ok_or("Not a constant.")?;
            let value_prop = if node.kind == "texture_object" { "texture" } else { "value" };
            let value = node.props.get(value_prop).cloned();
            let base = match &value {
                Some(Value::Texture(path)) => texture_name(path),
                _ => fed_input_label(graph, id),
            };
            let name = unique_name(graph, base.as_deref().unwrap_or("Param"));
            let def = nodes::find(parameter).ok_or("Unknown parameter node.")?;
            let node = graph.node_mut(id).ok_or("No such node.")?;
            node.kind = (*parameter).to_owned();
            node.props.clear();
            for prop in &def.props {
                node.props.insert(prop.name.to_owned(), prop.default.clone());
            }
            node.props.insert("name".to_owned(), Value::Text(name));
            if let Some(value) = value {
                // A scalar outside the default slider range widens it.
                if let (Value::Float(v), true) = (&value, *parameter == "scalar_parameter") {
                    node.props.insert("min".to_owned(), Value::Float(v.min(0.0)));
                    node.props.insert("max".to_owned(), Value::Float(v.max(1.0)));
                }
                node.props.insert("default".to_owned(), value);
            }
            Ok(id)
        }
        Some(NodeConversion::TextureToParameter) => {
            let node = graph.node(id).ok_or("No such node.")?;
            let texture = node.props.get("texture").cloned().unwrap_or(Value::Texture(String::new()));
            let pos = [node.pos[0] - 240., node.pos[1]];
            let base = match &texture {
                Value::Texture(path) => texture_name(path),
                _ => None,
            };
            let name = unique_name(graph, base.as_deref().unwrap_or("Texture"));
            let parameter = graph.add_node("texture_parameter", pos);
            graph.set_prop(parameter, "name", Value::Text(name));
            graph.set_prop(parameter, "default", texture);
            graph.set_prop(id, "texture", Value::Texture(String::new()));
            graph.connect(PinRef::new(parameter, "texture"), PinRef::new(id, "texture"));
            Ok(parameter)
        }
        _ => Err("Only constants and nodes with their own texture can become parameters.".to_owned()),
    }
}

/// Turns a parameter back into the matching constant (default → value).
pub fn to_constant(graph: &mut MaterialGraph, id: NodeId) -> Result<(), String> {
    let node = graph.node(id).ok_or("No such node.")?;
    let (constant, _) = PAIRS.iter().find(|(_, parameter)| *parameter == node.kind).ok_or("Only parameters can become constants.")?;
    let value = node.props.get("default").cloned();
    let value_prop = if *constant == "texture_object" { "texture" } else { "value" };
    let def = nodes::find(constant).ok_or("Unknown constant node.")?;
    let node = graph.node_mut(id).ok_or("No such node.")?;
    node.kind = (*constant).to_owned();
    node.props.clear();
    for prop in &def.props {
        node.props.insert(prop.name.to_owned(), prop.default.clone());
    }
    if let Some(value) = value {
        node.props.insert(value_prop.to_owned(), value);
    }
    Ok(())
}

/// The parameter node for a value, and its output to wire.
fn parameter_for(value: &Value, colour: bool) -> Option<(&'static str, &'static str, Value)> {
    Some(match value {
        Value::Float(_) | Value::Int(_) => ("scalar_parameter", "out", Value::Float(value.as_f32()?)),
        Value::Vec2(_) => ("vector2_parameter", "out", value.clone()),
        // A colour-like pin (Base Color, Emissive) gets a colour parameter.
        Value::Vec3([r, g, b]) if colour => ("color_parameter", "rgb", Value::Color([*r, *g, *b, 1.0])),
        Value::Vec3(_) => ("vector3_parameter", "out", value.clone()),
        Value::Vec4(_) => ("vector_parameter", "out", value.clone()),
        Value::Color(_) => ("color_parameter", "rgba", value.clone()),
        Value::Bool(_) => ("bool_parameter", "out", value.clone()),
        Value::Texture(_) => ("texture_parameter", "texture", value.clone()),
        Value::Text(_) | Value::Ramp(_) => return None,
    })
}

/// Creates a parameter node with the value of the unconnected input `pin`
/// of `node` (its own value or the pin's default), named after the pin and
/// wired to it. With `at` (a wire dropped there) the parameter's output sits
/// on that point, otherwise left of the node. Returns the new node.
pub fn promote_input(graph: &mut MaterialGraph, node: NodeId, pin: &str, at: Option<[f32; 2]>) -> Result<NodeId, String> {
    if graph.source_of(node, pin).is_some() {
        return Err("The pin is already connected.".to_owned());
    }
    let target = graph.node(node).ok_or("No such node.")?;
    let def = nodes::find(&target.kind).ok_or("This node has no pins to promote.")?;
    let pin_def = def.inputs.iter().find(|input| input.name == pin).ok_or("No such pin.")?;
    let default = match &pin_def.default {
        nodes::PinDefault::Value(value) => Some(value.clone()),
        _ => None,
    };
    let value = target.inputs.get(pin).cloned().or(default).ok_or("This pin has no value to promote.")?;
    let colour = pin.contains("color") || pin.contains("colour") || pin == "emissive";
    let (kind, output, value) = parameter_for(&value, colour).ok_or("This kind of value cannot be a parameter.")?;
    let label = pin_def.label.clone();
    let pos = match at {
        Some(at) => {
            let row = nodes::find(kind).and_then(|def| def.outputs.iter().position(|out| out.name == output)).unwrap_or(0) as f32;
            [at[0] - super::layout::NODE_WIDTH, at[1] - super::layout::HEADER - row * super::layout::ROW - super::layout::ROW / 2.]
        }
        None => [target.pos[0] - 240., target.pos[1] + 40. * def.inputs.iter().position(|input| input.name == pin).unwrap_or(0) as f32],
    };
    let name = unique_name(graph, &label);
    let parameter = graph.add_node(kind, pos);
    graph.set_prop(parameter, "name", Value::Text(name));
    graph.set_prop(parameter, "default", value);
    graph.connect(PinRef::new(parameter, output), PinRef::new(node, pin));
    Ok(parameter)
}

/// The default of a node property, from the node library.
pub fn prop_default(kind: &str, prop: &str) -> Option<Value> {
    nodes::find(kind)?.props.iter().find(|p| p.name == prop).map(|p| p.default.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_constant_becomes_a_parameter_and_back_keeping_its_links() {
        let mut graph = MaterialGraph::new_material();
        let output = graph.output_node().unwrap().id;
        let constant = graph.add_node("constant", [0.0, 0.0]);
        graph.set_prop(constant, "value", Value::Float(2.5));
        graph.connect(PinRef::new(constant, "out"), PinRef::new(output, "roughness"));
        assert_eq!(conversion_of(&graph, constant), Some(NodeConversion::ToParameter));

        assert_eq!(to_parameter(&mut graph, constant), Ok(constant));
        let node = graph.node(constant).unwrap();
        assert_eq!(node.kind, "scalar_parameter");
        assert_eq!(node.props.get("default"), Some(&Value::Float(2.5)));
        assert_eq!(node.props.get("max"), Some(&Value::Float(2.5)));
        // Named after the one input it feeds.
        assert_eq!(node.prop_text("name"), Some("Roughness"));
        assert_eq!(graph.source_of(output, "roughness"), Some(&PinRef::new(constant, "out")));
        assert_eq!(graph.parameters().len(), 1);

        // Feeding nothing: "Param", then "Param 2".
        let other = graph.add_node("color", [0.0, 100.0]);
        to_parameter(&mut graph, other).unwrap();
        assert_eq!(graph.node(other).unwrap().prop_text("name"), Some("Param"));
        let third = graph.add_node("constant", [0.0, 200.0]);
        to_parameter(&mut graph, third).unwrap();
        assert_eq!(graph.node(third).unwrap().prop_text("name"), Some("Param 2"));

        assert_eq!(conversion_of(&graph, constant), Some(NodeConversion::ToConstant));
        to_constant(&mut graph, constant).unwrap();
        let node = graph.node(constant).unwrap();
        assert_eq!((node.kind.as_str(), node.props.get("value")), ("constant", Some(&Value::Float(2.5))));
        assert!(node.props.get("name").is_none());
        assert_eq!(graph.source_of(output, "roughness"), Some(&PinRef::new(constant, "out")));
    }

    #[test]
    fn a_texture_sample_moves_its_texture_to_a_parameter() {
        let mut graph = MaterialGraph::new_material();
        let sample = graph.add_node("texture_sample", [0.0, 0.0]);
        graph.set_prop(sample, "texture", Value::Texture("Textures/rock.png".into()));
        assert_eq!(conversion_of(&graph, sample), Some(NodeConversion::TextureToParameter));
        let parameter = to_parameter(&mut graph, sample).unwrap();
        assert_eq!(graph.node(parameter).unwrap().props.get("default"), Some(&Value::Texture("Textures/rock.png".into())));
        assert_eq!(graph.node(parameter).unwrap().prop_text("name"), Some("Rock"));
        assert_eq!(texture_name("a/rock_albedo-2.png").as_deref(), Some("Rock Albedo 2"));
        assert_eq!(graph.node(sample).unwrap().props.get("texture"), Some(&Value::Texture(String::new())));
        assert_eq!(graph.source_of(sample, "texture"), Some(&PinRef::new(parameter, "texture")));
        // Wired: nothing more to convert on the sample.
        assert_eq!(conversion_of(&graph, sample), None);
    }

    #[test]
    fn an_unconnected_pin_is_promoted_with_its_value() {
        let mut graph = MaterialGraph::new_material();
        let output = graph.output_node().unwrap().id;
        graph.set_input(output, "metallic", Value::Float(0.75));
        let parameter = promote_input(&mut graph, output, "metallic", None).unwrap();
        let node = graph.node(parameter).unwrap();
        assert_eq!((node.kind.as_str(), node.props.get("default")), ("scalar_parameter", Some(&Value::Float(0.75))));
        assert_eq!(node.prop_text("name"), Some("Metallic"));
        assert_eq!(graph.source_of(output, "metallic"), Some(&PinRef::new(parameter, "out")));
        // Connected now: it cannot be promoted again.
        assert!(promote_input(&mut graph, output, "metallic", None).is_err());
        // Base Color becomes a colour parameter wired by its RGB output.
        let colour = promote_input(&mut graph, output, "base_color", None).unwrap();
        assert_eq!(graph.node(colour).unwrap().kind, "color_parameter");
        assert_eq!(graph.source_of(output, "base_color"), Some(&PinRef::new(colour, "rgb")));
    }

    #[test]
    fn a_pin_promoted_from_a_dropped_wire_lands_under_the_drop() {
        let mut graph = MaterialGraph::new_material();
        let panner = graph.add_node("panner", [0.0, 0.0]);
        let at = [-300.0, 120.0];
        let speed = promote_input(&mut graph, panner, "speed", Some(at)).unwrap();
        let node = graph.node(speed).unwrap();
        assert_eq!(node.kind, "vector2_parameter");
        assert_eq!(node.props.get("default"), Some(&Value::Vec2([0.1, 0.0])));
        assert_eq!(graph.source_of(panner, "speed"), Some(&PinRef::new(speed, "out")));
        // Its output pin is where the wire was dropped.
        let pins = oxide_render::material_graph::core::node_pins(node, &oxide_render::material_graph::core::NoFunctions);
        let pin = super::super::layout::pin_position(node, &pins, "out", true).unwrap();
        assert!((pin[0] - at[0]).abs() < 0.01 && (pin[1] - at[1]).abs() < 0.01, "{pin:?}");
        // Time has no value of its own: nothing to promote.
        assert!(promote_input(&mut graph, panner, "time", Some(at)).is_err());
    }
}
