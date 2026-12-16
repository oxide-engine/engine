//! Which textures a graph uses and how: the importer needs it to choose the
//! compression (a normal map goes to linear BC5, a color to sRGB BC7).

use super::graph::{MaterialGraph, Node, NodeId};
use super::nodes;
use super::types::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextureUse {
    /// Color (sRGB) with alpha.
    Color,
    /// Tangent-space normal map.
    Normal,
}

/// The textures of a graph: the paths with their use, and the use of each
/// texture parameter (for the instance overrides).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextureUsage {
    pub paths: BTreeMap<String, TextureUse>,
    pub parameters: BTreeMap<String, TextureUse>,
}

fn samples_normals(kind: &str) -> Option<bool> {
    match kind {
        "normal_map" | "triplanar_normal" => Some(true),
        "texture_sample" | "triplanar" => Some(false),
        _ => None,
    }
}

/// The node that provides the texture to pin `pin` of `node`, going up through the reroutes.
fn texture_source<'g>(graph: &'g MaterialGraph, node: NodeId, pin: &str) -> Option<&'g Node> {
    let mut current = graph.source_of(node, pin)?.node;
    for _ in 0..graph.nodes.len() {
        let source = graph.node(current)?;
        if source.kind != nodes::REROUTE {
            return Some(source);
        }
        current = graph.source_of(source.id, "in")?.node;
    }
    None
}

fn texture_path(node: &Node) -> Option<String> {
    let prop = if node.kind == "texture_parameter" { "default" } else { "texture" };
    let path = match node.props.get(prop)? {
        Value::Texture(path) | Value::Text(path) => path.trim().replace('\\', "/"),
        _ => return None,
    };
    (!path.is_empty()).then_some(path)
}

fn note(usage: &mut TextureUsage, node: &Node, wanted: TextureUse) {
    if let Some(path) = texture_path(node) {
        let entry = usage.paths.entry(path).or_insert(wanted);
        *entry = (*entry).max(wanted);
    }
    if node.kind == "texture_parameter"
        && let Some(name) = node.prop_text("name").map(str::trim).filter(|n| !n.is_empty())
    {
        let entry = usage.parameters.entry(name.to_owned()).or_insert(wanted);
        *entry = (*entry).max(wanted);
    }
}

pub fn texture_usage(graph: &MaterialGraph) -> TextureUsage {
    let mut usage = TextureUsage::default();
    // Whoever samples decides the use of the texture it reads.
    for node in &graph.nodes {
        let Some(normal) = samples_normals(&node.kind) else { continue };
        let wanted = if normal { TextureUse::Normal } else { TextureUse::Color };
        match texture_source(graph, node.id, "texture") {
            Some(source) => note(&mut usage, source, wanted),
            None => note(&mut usage, node, wanted),
        }
    }
    // The textures that nobody samples here (passed to a function): color.
    for node in &graph.nodes {
        if !matches!(node.kind.as_str(), "texture_object" | "texture_parameter" | nodes::FUNCTION_INPUT) {
            continue;
        }
        let known_path = texture_path(node).is_none_or(|path| usage.paths.contains_key(&path));
        let known_parameter = node.kind != "texture_parameter" || node.prop_text("name").is_some_and(|n| usage.parameters.contains_key(n.trim()));
        if !known_path || !known_parameter {
            note(&mut usage, node, TextureUse::Color);
        }
    }
    usage
}
