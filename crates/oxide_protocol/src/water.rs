//! Water from the editor and the control API (`docs/water.md`): the water
//! query, the bodies and domains of the level with what they cost, and the
//! Flow commands (simulate, bake, mode).
//!
//! The values of a body or a domain change with the generic component
//! methods (`entity.set_field` on `WaterBody`, `FlowDomain`, `FlowModifier`,
//! `Buoyancy`); this module adds what the components do not hold.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::QueryParams`]. Answers with [`super::QueryResult`].
    pub const QUERY: &str = "oxide.water.query";
    /// No parameters. Answers with [`super::WaterBodies`].
    pub const BODIES: &str = "oxide.water.bodies";
    /// No parameters. Answers with [`super::WaterCost`].
    pub const COST: &str = "oxide.water.cost";
    /// [`super::SimulateParams`]. Answers with [`super::FlowDomainRow`].
    pub const SIMULATE: &str = "oxide.flow.simulate";
    /// [`super::BakeParams`]. Answers with [`super::BakeResult`].
    pub const BAKE: &str = "oxide.flow.bake";
    /// [`super::SetModeParams`]. Answers with [`super::ModeResult`].
    pub const SET_MODE: &str = "oxide.flow.set_mode";
    /// [`super::ProposeDomainParams`]. Spawns a Flow domain covering a river spline.
    pub const PROPOSE_DOMAIN: &str = "oxide.flow.propose_domain";
}

/// Type paths of the components (BRP and scenes).
pub const WATER_BODY: &str = "oxide_water::body::WaterBody";
pub const FLOW_DOMAIN: &str = "oxide_water::flow::FlowDomain";
pub const FLOW_MODIFIER: &str = "oxide_water::flow::FlowModifier";
pub const BUOYANCY: &str = "oxide_water::buoyancy::Buoyancy";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryParams {
    /// Where to ask. Without it: where the viewport camera is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
}

/// The water at a position.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryResult {
    pub position: [f32; 3],
    /// No water over or under the position.
    pub water: Option<WaterAt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WaterAt {
    /// The body or domain that answered.
    pub entity: u64,
    pub name: String,
    /// Height of the surface, metres.
    pub height: f32,
    pub normal: [f32; 3],
    /// m/s, the waves' motion and the current.
    pub velocity: [f32; 3],
    /// Water under the surface, when the bed is known.
    pub depth: Option<f32>,
    /// How far the position is under the surface (negative above).
    pub submersion: f32,
    /// Every machine gets the same answer.
    pub deterministic: bool,
}

/// Every water body and Flow domain of the level.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WaterBodies {
    pub bodies: Vec<WaterBodyRow>,
    pub domains: Vec<FlowDomainRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WaterBodyRow {
    pub entity: u64,
    pub name: String,
    /// `Ocean`, `Lake` or `River`.
    pub shape: String,
    /// Height of the water at rest, metres.
    pub level: f32,
    /// The significant height of the waves (the mean of the highest third),
    /// metres, and their peak period, seconds.
    pub wave_height: f32,
    pub wave_period: f32,
    /// Area drawn, m² (0 for an ocean: unbounded).
    pub area: f32,
    /// Time per frame on the GPU (waves and drawing), ms, measured when
    /// known, otherwise estimated.
    pub gpu_ms: f32,
    pub measured: bool,
}

/// What a Flow domain is and what it costs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FlowDomainRow {
    pub entity: u64,
    pub name: String,
    /// `Baked`, `BakedLocal` or `Live`.
    pub mode: String,
    /// Size of the domain on the ground, metres.
    pub size: [f32; 2],
    pub cell: f32,
    pub cells: u64,
    /// Memory of the state, bytes.
    pub memory: u64,
    /// Time per frame of the solver, ms: measured while it runs, otherwise
    /// estimated from the cells.
    pub ms: f32,
    pub measured: bool,
    /// The baked state, when there is one (Content path).
    pub baked: Option<String>,
    /// Water in the domain now, m³.
    pub volume: f32,
    /// Seconds simulated since the state was made.
    pub time: f32,
    /// The surface still moves by more than a millimetre per second.
    pub settling: bool,
    /// Problems in plain words, each with its fix.
    pub warnings: Vec<String>,
}

/// The cost of the water of the level.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WaterCost {
    pub bodies: Vec<WaterBodyRow>,
    pub domains: Vec<FlowDomainRow>,
    /// Totals: ms of CPU for the solvers and the wakes, ms of GPU for the
    /// surfaces, bytes.
    pub cpu_ms: f32,
    /// Of `cpu_ms`, the wakes of floating bodies around the camera.
    #[serde(default)]
    pub wakes_ms: f32,
    pub gpu_ms: f32,
    pub memory: u64,
    /// The frame budget of the project, ms (16.7 at 60 frames per second).
    pub budget_ms: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SimulateParams {
    pub entity: u64,
    /// Seconds to simulate. Without it: until the water settles (at most 10
    /// minutes of water time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f32>,
    /// Starts from a dry bed instead of the current water.
    #[serde(default)]
    pub reset: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeParams {
    pub entity: u64,
    /// Content path of the `.oxflow` file. Without it: next to the level,
    /// `<level>_<domain>.oxflow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BakeResult {
    pub domain: FlowDomainRow,
    /// Content path written.
    pub path: String,
    pub bytes: u64,
    /// The change of the domain's `baked` field, for the editor's history.
    pub edit: Option<crate::ComponentEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetModeParams {
    pub entity: u64,
    /// `Baked`, `BakedLocal` or `Live`.
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModeResult {
    pub domain: FlowDomainRow,
    /// The change of the domain's mode, for the editor's history.
    pub edit: Option<crate::ComponentEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProposeDomainParams {
    /// Entity id of a river `WaterBody` (with a `Spline`).
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProposeDomainResult {
    pub entity: u64,
    pub name: String,
    pub size: [f32; 2],
    pub cell: f32,
}

/// The names of the modes of a domain, in the order the editor shows them.
pub const FLOW_MODES: [&str; 3] = ["Baked", "BakedLocal", "Live"];
