//! Quali texture usa un grafo e come: serve all'import per scegliere la
//! compressione (una normal map va in BC5 lineare, un colore in BC7 sRGB).

use super::graph::{MaterialGraph, Node, NodeId};
use super::nodes;
use super::types::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextureUse {
    /// Colore (sRGB) con alpha.
    Color,
    /// Normal map in spazio tangente.
    Normal,
}

/// Le texture di un grafo: i percorsi con il loro uso, e l'uso di ogni
/// parametro texture (per gli override delle istanze).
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

/// Il nodo che fornisce la texture al pin `pin` di `node`, risalendo i reroute.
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
    // Chi campiona decide l'uso della texture che legge.
    for node in &graph.nodes {
        let Some(normal) = samples_normals(&node.kind) else { continue };
        let wanted = if normal { TextureUse::Normal } else { TextureUse::Color };
        match texture_source(graph, node.id, "texture") {
            Some(source) => note(&mut usage, source, wanted),
            None => note(&mut usage, node, wanted),
        }
    }
    // Le texture che nessuno campiona qui (passate a una funzione): colore.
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
