//! Procedural content: a graph of nodes says where things go in a level (woods on a slope, lamps
//! along a road, bushes around the trees), and this crate finds the places. It does not know
//! Bevy: the ground and the splines come from who runs it ([`World`]).
//!
//! What a graph makes is worked out a cell at a time ([`Plan::run`]), in any order and by any
//! thread, and comes out the same: a point is born from the seed and from where it is, never
//! from the ones that were made before it. A node that looks around itself (a tree must be so far
//! from the next one) says how far, and what is before it is worked out as much beyond the cell.

mod graph;
pub mod nodes;
mod points;
mod run;
mod shape;

pub use graph::{Comment, EXTENSION, FORMAT_VERSION, FormatError, Graph, Link, Node, NodeId, Parameter, PinRef, Value, WeightedModel};
pub use points::Point;
pub use run::{Ground, Made, Models, NodeReport, Placed, Plan, Problem, Setup, World};
pub use shape::{Area, Path, Shape};
