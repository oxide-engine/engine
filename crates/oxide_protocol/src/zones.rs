//! Zones from the editor (control API, Details): shapes with a weight that
//! change values of the level by place (`docs/zones.md`).
//!
//! The values of a zone are changed with the generic component methods on
//! `Zone`, `ZoneSphere`, `ZoneRegion` and `Spline` (`entity.set_field`); this module adds what the
//! components do not hold: what the zones do at a position.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::StateParams`]. Answers with [`super::ZoneState`].
    pub const STATE: &str = "oxide.zone.state";
    /// [`super::OverrideParams`]. Answers with [`super::OverrideResult`].
    pub const OVERRIDE: &str = "oxide.zone.override";
}

/// Adds, changes or removes an override of a zone.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverrideParams {
    pub entity: u64,
    /// `RenderSettings.height_fog.density`: one of [`ZoneState::catalog`].
    pub field: String,
    /// The value the zone wants: a number, `true`/`false`, the name of a
    /// choice, `[x, y, z]`, or `[r, g, b]`/`[r, g, b, a]` (linear) for a
    /// colour. Without it a new override starts from the level's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Removes the override instead.
    #[serde(default)]
    pub remove: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverrideResult {
    /// What changed, for the editor's command log; nothing when nothing did.
    pub edit: Option<crate::ComponentEdit>,
    /// The fields the zone overrides now.
    pub overrides: Vec<String>,
}

/// Type paths of the components (BRP and scenes).
pub const ZONE: &str = "oxide_zones::Zone";
pub const ZONE_SPHERE: &str = "oxide_zones::ZoneSphere";
pub const ZONE_REGION: &str = "oxide_zones::ZoneRegion";
/// The outline of a region zone.
pub const SPLINE: &str = "oxide_spline::Spline";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StateParams {
    /// Where to ask, in the world. Without it: where the camera that draws
    /// the viewport is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
}

/// What the zones do at a position.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneState {
    pub position: [f32; 3],
    /// Every zone of the level, those with some weight here first.
    pub zones: Vec<ZoneRow>,
    /// The fields of the rendering settings the zones change here.
    pub fields: Vec<ZoneField>,
    /// Every field a zone can override, with the value the level gives it:
    /// what *Add Override* offers.
    #[serde(default)]
    pub catalog: Vec<TargetField>,
}

/// A field a zone can override.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TargetField {
    /// `RenderSettings.height_fog.density`.
    pub field: String,
    /// The value of the level, as an override holds it (`{ "Number": 0.02 }`,
    /// `{ "Switch": true }`, `{ "Choice": "Soft" }`, `{ "Vector": [x, y, z] }`,
    /// `{ "Color": … }`): a new override starts from it.
    pub value: serde_json::Value,
    /// For a choice: the names it can take.
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneRow {
    pub entity: u64,
    pub name: String,
    /// The weight at the position (shape × strength), 0–1.
    pub weight: f32,
    pub strength: f32,
    /// The fields the zone overrides.
    pub overrides: Vec<String>,
}

/// A field as the level has it and as it is at the position.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ZoneField {
    pub field: String,
    pub level: String,
    pub value: String,
}
