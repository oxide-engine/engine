//! Procedural content: what the graphs of a level made (`docs/procedural.md`).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// What every object with a graph has made, and what is wrong with it.
    pub const STATE: &str = "oxide.procedural.state";
    /// Parameters: [`crate::editing::EntityId`], an object with a graph. Puts in its place an
    /// object for each model that the graph makes in all its area. Answers with
    /// [`crate::actors::Replaced`].
    pub const CONVERT: &str = "oxide.procedural.convert";
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProceduralState {
    pub contents: Vec<ContentState>,
    /// The names that a graph can use here: the splines and the layers of the landscape.
    pub splines: Vec<String>,
    pub layers: Vec<String>,
}

/// An object with a graph.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ContentState {
    pub entity: u64,
    pub name: String,
    pub graph: String,
    /// The squares of the world that it is made in now.
    pub squares: usize,
    /// Those of them that are being made, or wait for it. 0: it is all there.
    pub waiting: usize,
    pub models: usize,
    pub problems: Vec<ProblemState>,
    pub nodes: Vec<NodeState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProblemState {
    /// The node it is about, if it is about one.
    pub node: Option<u64>,
    pub text: String,
}

/// What came out of a node, in all the squares.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct NodeState {
    pub node: u64,
    pub points: usize,
    pub ms: f32,
}
