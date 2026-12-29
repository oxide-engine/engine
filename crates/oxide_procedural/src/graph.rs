//! The model of a graph and its file (`.oxproc`: RON).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::nodes::{self, PinDef};
use crate::run::{Plan, Problem, Setup};
use crate::shape::{Path, Shape};

/// Extension of the files.
pub const EXTENSION: &str = "oxproc";
/// Format version written in the files. Old files are not migrated: when the format changes, the
/// files in the repository change with it.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What an input or a property is set to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Number(f32),
    Flag(bool),
    Text(String),
    Models(Vec<WeightedModel>),
}

/// One of the models among which each point takes its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WeightedModel {
    /// Its path in the Content folder.
    pub model: String,
    /// How often it is taken, compared with the others.
    #[serde(default = "one")]
    pub weight: f32,
}

fn one() -> f32 {
    1.0
}

/// A node. `kind` is the name of its type in the library ([`crate::nodes`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: String,
    /// Where it is in the window of the editor.
    #[serde(default)]
    pub pos: [f32; 2],
    /// Properties and inputs that are not connected, when they are not what they are by default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub set: BTreeMap<String, Value>,
    /// A note of the author, shown above the node.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Node {
    /// What a property or an input is set to; the default when it is not.
    pub fn value(&self, name: &str) -> Option<Value> {
        self.set.get(name).cloned().or_else(|| nodes::find(&self.kind)?.initial(name)?.value())
    }

    pub fn number(&self, name: &str) -> f32 {
        if let Some(Value::Number(number)) = self.value(name) { number } else { 0.0 }
    }

    pub fn flag(&self, name: &str) -> bool {
        matches!(self.value(name), Some(Value::Flag(true)))
    }

    pub fn text(&self, name: &str) -> String {
        if let Some(Value::Text(text)) = self.value(name) { text } else { String::new() }
    }
}

/// An end of a link: a node and the name of one of its pins.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PinRef {
    pub node: NodeId,
    pub pin: String,
}

impl PinRef {
    pub fn new(node: NodeId, pin: &str) -> Self {
        Self { node, pin: pin.to_owned() }
    }
}

/// A link from an output to an input.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Link {
    pub from: PinRef,
    pub to: PinRef,
}

/// A box with a title around some nodes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: NodeId,
    pub title: String,
    pub pos: [f32; 2],
    pub size: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    pub version: u32,
    /// What it makes, for who looks for a graph.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
}

impl Default for Graph {
    fn default() -> Self {
        Self { version: FORMAT_VERSION, description: String::new(), nodes: Vec::new(), links: Vec::new(), comments: Vec::new() }
    }
}

/// A number that a graph leaves to who uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

impl Parameter {
    pub(crate) fn of(node: &Node) -> Self {
        Self { name: node.text("name").trim().to_owned(), default: node.number("default"), min: node.number("min"), max: node.number("max") }
    }

    /// The nearest number that it can have.
    pub fn within(&self, value: f32) -> f32 {
        if self.min <= self.max { value.clamp(self.min, self.max) } else { value }
    }

    /// What it is on an object that chose `own`, or nothing.
    pub fn value(&self, own: Option<f32>) -> f32 {
        self.within(own.unwrap_or(self.default))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("not a valid procedural graph: {0}")]
    Parse(String),
    #[error("the graph was written by a newer version of the editor (format {found}, supported up to {supported})")]
    TooNew { found: u32, supported: u32 },
}

impl Graph {
    /// A number that no node and no comment has.
    pub fn free_id(&self) -> NodeId {
        let used = self.nodes.iter().map(|node| node.id.0).chain(self.comments.iter().map(|comment| comment.id.0));
        NodeId(used.max().map_or(1, |last| last + 1))
    }

    pub fn add(&mut self, kind: &str, pos: [f32; 2]) -> NodeId {
        let id = self.free_id();
        self.nodes.push(Node { id, kind: kind.to_owned(), pos, set: BTreeMap::new(), note: String::new() });
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }

    /// Sets a property or an input that is not connected.
    pub fn set(&mut self, node: NodeId, name: &str, value: Value) {
        if let Some(node) = self.node_mut(node) {
            node.set.insert(name.to_owned(), value);
        }
    }

    /// Takes away a node, a comment, and what was connected to it.
    pub fn remove(&mut self, id: NodeId) {
        self.nodes.retain(|node| node.id != id);
        self.comments.retain(|comment| comment.id != id);
        self.links.retain(|link| link.from.node != id && link.to.node != id);
    }

    /// Connects an output to an input, which has one link: the one that was there goes away.
    pub fn link(&mut self, (from, output): (NodeId, &str), (to, input): (NodeId, &str)) {
        let link = Link { from: PinRef::new(from, output), to: PinRef::new(to, input) };
        self.unlink(&link.to);
        self.links.push(link);
    }

    pub fn unlink(&mut self, to: &PinRef) {
        self.links.retain(|link| link.to != *to);
    }

    /// Where an input takes its value from.
    pub fn source_of(&self, node: NodeId, pin: &str) -> Option<&PinRef> {
        self.links.iter().find(|link| link.to.node == node && link.to.pin == pin).map(|link| &link.from)
    }

    /// Whether a node is another one, or needs what comes out of it.
    pub fn depends_on(&self, node: NodeId, other: NodeId) -> bool {
        let (mut open, mut seen) = (vec![node], HashSet::new());
        while let Some(node) = open.pop() {
            if node == other {
                return true;
            }
            if seen.insert(node) {
                open.extend(self.links.iter().filter(|link| link.to.node == node).map(|link| link.from.node));
            }
        }
        false
    }

    /// Whether an output can be connected to an input; why not, otherwise.
    pub fn can_link(&self, (from, output): (NodeId, &str), (to, input): (NodeId, &str)) -> Result<(), &'static str> {
        let def = |node: NodeId| self.node(node).and_then(|node| nodes::find(&node.kind)).ok_or("There is no such node");
        let ty = |pins: &[PinDef], name: &str| pins.iter().find(|pin| pin.name == name).map(|pin| pin.ty).ok_or("There is no such pin");
        if ty(&def(from)?.outputs, output)? != ty(&def(to)?.inputs, input)? {
            return Err("They are of different kinds");
        }
        if self.depends_on(from, to) { Err("The links would go around in a circle") } else { Ok(()) }
    }

    /// The names that its nodes have in a property: the splines of the level, for example.
    pub fn names_in(&self, property: &str) -> BTreeSet<String> {
        self.nodes.iter().map(|node| node.text(property)).filter(|name| !name.trim().is_empty()).collect()
    }

    /// What is wrong with it wherever it is used, that is without looking at any level.
    pub fn check(&self) -> Vec<Problem> {
        let around = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)].map(|(x, y)| Vec3::new(x, y, 0.0));
        let stand_in = Arc::new(Path::new(around.to_vec()));
        let splines = self.names_in("spline").into_iter().map(|name| (name, stand_in.clone())).collect();
        let own = Some(stand_in);
        let area = Shape::Rect { center: Vec2::ZERO, half: Vec2::ONE, turn: 0.0 };
        Plan::all(self, &Arc::new(Setup { area, center: Vec2::ZERO, turn: 0.0, seed: 0, parameters: BTreeMap::new(), splines, own })).1
    }

    /// What a new file has: something to see as soon as a model is chosen.
    pub fn example() -> Self {
        let mut graph = Self::default();
        let kinds = ["scatter", "slope", "vary", "models"];
        let nodes = [0, 1, 2, 3].map(|index| graph.add(kinds[index], [index as f32 * 260.0, 0.0]));
        for pair in nodes.windows(2) {
            graph.link((pair[0], "points"), (pair[1], "points"));
        }
        graph
    }

    /// The numbers it leaves to who uses it, in the order of the nodes. Two nodes with the same
    /// name are the same parameter.
    pub fn parameters(&self) -> Vec<Parameter> {
        let mut found: Vec<Parameter> = Vec::new();
        for node in self.nodes.iter().filter(|node| node.kind == nodes::PARAMETER) {
            let parameter = Parameter::of(node);
            if !parameter.name.is_empty() && !found.iter().any(|other| other.name == parameter.name) {
                found.push(Parameter { default: parameter.value(None), ..parameter });
            }
        }
        found
    }

    /// After a change to what was `before`: the smallest number of a parameter is not more than
    /// its largest, and its default is between the two. The one that was changed wins.
    pub fn mend_parameters(&mut self, before: &Self) {
        for node in self.nodes.iter_mut().filter(|node| node.kind == nodes::PARAMETER) {
            let mut now = Parameter::of(node);
            if now.min > now.max {
                let smallest_changed = before.node(node.id).is_none_or(|old| old.number("min") != now.min);
                let (name, value) = if smallest_changed { ("max", now.min) } else { ("min", now.max) };
                node.set.insert(name.to_owned(), Value::Number(value));
                (now.min, now.max) = (value, value);
            }
            let default = now.value(None);
            if default != now.default {
                node.set.insert("default".to_owned(), Value::Number(default));
            }
        }
    }

    pub fn from_ron(text: &str) -> Result<Self, FormatError> {
        let graph: Self = ron::from_str(text).map_err(|err| FormatError::Parse(err.to_string()))?;
        if graph.version > FORMAT_VERSION {
            return Err(FormatError::TooNew { found: graph.version, supported: FORMAT_VERSION });
        }
        Ok(graph)
    }

    /// The text of its file: a line for each node and each link, so two people who change
    /// different nodes do not meet.
    pub fn to_ron(&self) -> String {
        let mut text = format!("(\n    version: {},\n", self.version);
        if !self.description.is_empty() {
            text += &format!("    description: {},\n", line(&self.description));
        }
        text += &lines("nodes", &self.nodes);
        text += &lines("links", &self.links);
        if !self.comments.is_empty() {
            text += &lines("comments", &self.comments);
        }
        text + ")\n"
    }
}

fn line(value: &impl Serialize) -> String {
    let config = ron::ser::PrettyConfig::new().struct_names(false).compact_arrays(true).compact_maps(true).compact_structs(true);
    ron::ser::to_string_pretty(value, config).expect("a graph can always be written")
}

fn lines(name: &str, values: &[impl Serialize]) -> String {
    let values: String = values.iter().map(|value| format!("        {},\n", line(value))).collect();
    format!("    {name}: [\n{values}    ],\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_fits_is_connected() {
        let mut graph = Graph::example();
        let [scatter, slope, vary, models] = [1, 2, 3, 4].map(NodeId);
        assert!(graph.can_link((scatter, "points"), (vary, "points")).is_ok());
        assert_eq!(graph.can_link((vary, "points"), (slope, "points")), Err("The links would go around in a circle"));
        assert_eq!(graph.can_link((slope, "points"), (slope, "points")), Err("The links would go around in a circle"));
        assert_eq!(graph.can_link((scatter, "points"), (slope, "to")), Err("They are of different kinds"));
        assert_eq!(graph.can_link((models, "points"), (slope, "points")), Err("There is no such pin"));
        // One link for each input.
        graph.link((scatter, "points"), (vary, "points"));
        assert_eq!(graph.links.len(), 3);
        assert_eq!(graph.source_of(vary, "points"), Some(&PinRef::new(scatter, "points")));
    }

    #[test]
    fn a_parameter_is_never_beyond_its_smallest_and_its_largest() {
        let parameter = Parameter { name: "Spacing".into(), default: 5.0, min: 3.0, max: 12.0 };
        assert_eq!([None, Some(0.0), Some(7.0), Some(40.0)].map(|own| parameter.value(own)), [5.0, 3.0, 7.0, 12.0]);
        // What was written by hand is as good as it can be.
        let odd = Parameter { min: 8.0, max: 2.0, ..parameter };
        assert_eq!(odd.value(None), 5.0);
        let mut graph = Graph::default();
        let node = graph.add(nodes::PARAMETER, [0.0; 2]);
        for (name, value) in [("default", 0.0), ("min", 3.0), ("max", 12.0)] {
            graph.set(node, name, Value::Number(value));
        }
        graph.set(node, "name", Value::Text("Spacing".into()));
        assert_eq!(graph.parameters()[0].default, 3.0);
    }

    /// Their parameters start from a number that they can have.
    #[test]
    fn the_graphs_of_the_templates_are_in_order() {
        let mut open = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../templates"))];
        let mut count = 0;
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    open.push(path);
                } else if path.extension().is_some_and(|extension| extension == crate::EXTENSION) {
                    let graph = Graph::from_ron(&std::fs::read_to_string(&path).unwrap()).unwrap();
                    let mut mended = graph.clone();
                    mended.mend_parameters(&graph);
                    assert_eq!(mended, graph, "{}", path.display());
                    count += 1;
                }
            }
        }
        assert!(count >= 3, "{count}");
    }

    #[test]
    fn a_graph_is_checked_without_a_level() {
        let mut graph = Graph::example();
        let texts = |graph: &Graph| graph.check().into_iter().map(|problem| (problem.node.map(|node| node.0), problem.text)).collect::<Vec<_>>();
        assert_eq!(texts(&graph), [(Some(4), "No model was chosen".to_owned())]);
        graph.set(NodeId(4), "models", Value::Models(vec![WeightedModel { model: "tree.glb".into(), weight: 1.0 }]));
        // Whether a level has the road is not known here.
        let (strip, outside) = (graph.add("spline_strip", [0.0; 2]), graph.add("outside", [0.0; 2]));
        graph.set(strip, "spline", Value::Text("Road".into()));
        graph.link((NodeId(3), "points"), (outside, "points"));
        graph.link((strip, "shape"), (outside, "shape"));
        graph.link((outside, "points"), (NodeId(4), "points"));
        assert_eq!(texts(&graph), []);
        // Nor whether the object that uses it has a spline of its own.
        graph.set(strip, "spline", Value::Text(String::new()));
        assert_eq!(texts(&graph), []);
        graph.unlink(&PinRef::new(outside, "shape"));
        assert_eq!(texts(&graph), [(Some(6), "Outside a Shape: \"Shape\" is not connected".to_owned())]);
    }
}
