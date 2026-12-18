//! Splines from the editor (control API, viewport handles): the points of a
//! path or of an outline (`oxide_spline::Spline`).
//!
//! In the viewport the points of the selected spline are handles: a click
//! selects one, a drag moves it, Alt+drag pulls a copy out of it, Ctrl+click
//! on the curve adds one there, Delete removes the selected one. The same
//! changes are made here by index.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// [`super::SplineParams`]. Answers with [`super::SplineState`].
    pub const GET: &str = "oxide.spline.get";
    /// [`super::EditParams`]. Answers with [`super::EditResult`].
    pub const EDIT: &str = "oxide.spline.edit";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SplineParams {
    pub entity: u64,
}

/// A point as the control API shows it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PointRow {
    /// In the space of the entity.
    pub position: [f32; 3],
    /// In the world.
    pub world: [f32; 3],
    /// `Auto`, `Linear` or `Free`.
    pub mode: String,
    pub tangent: [f32; 3],
    pub width: f32,
    pub roll: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SplineState {
    pub entity: u64,
    pub closed: bool,
    /// Metres along the curve.
    pub length: f32,
    pub points: Vec<PointRow>,
    /// The point selected in the viewport.
    pub selected: Option<usize>,
}

/// One change to a spline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum SplineChange {
    /// Changes the given values of a point; the others stay.
    SetPoint {
        index: usize,
        #[serde(default)]
        position: Option<[f32; 3]>,
        /// With `position`: it is in the world, not in the space of the entity.
        #[serde(default)]
        world: bool,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        tangent: Option<[f32; 3]>,
        #[serde(default)]
        width: Option<f32>,
        #[serde(default)]
        roll: Option<f32>,
    },
    /// Adds a point on the curve at `t` (`1.5`: halfway between the second
    /// and the third point), or at the end of a path when `t` is missing and
    /// `position` (space of the entity) is given.
    InsertPoint {
        #[serde(default)]
        t: Option<f32>,
        #[serde(default)]
        position: Option<[f32; 3]>,
    },
    RemovePoint { index: usize },
    SetClosed { closed: bool },
    /// Selects a point in the viewport, or none: not a change of the level.
    SelectPoint {
        #[serde(default)]
        index: Option<usize>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditParams {
    pub entity: u64,
    #[serde(flatten)]
    pub change: SplineChange,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditResult {
    /// What changed, for the editor's command log; nothing when nothing did.
    pub edit: Option<crate::ComponentEdit>,
    pub state: SplineState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_read_from_flat_parameters() {
        let params: EditParams = serde_json::from_value(serde_json::json!({ "entity": 7, "change": "set_point", "index": 2, "position": [1.0, 2.0, 3.0] })).unwrap();
        assert_eq!(params.entity, 7);
        assert_eq!(
            params.change,
            SplineChange::SetPoint { index: 2, position: Some([1.0, 2.0, 3.0]), world: false, mode: None, tangent: None, width: None, roll: None }
        );
        let params: EditParams = serde_json::from_value(serde_json::json!({ "entity": 7, "change": "select_point" })).unwrap();
        assert_eq!(params.change, SplineChange::SelectPoint { index: None });
    }
}
