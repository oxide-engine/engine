//! Vertex colours painted on the objects of a level (`oxide_runtime::vertex_paint`).
//! See `docs/vertex-paint.md`.

use serde::{Deserialize, Serialize};

/// The component with the colours painted on an object.
pub const VERTEX_PAINT: &str = "oxide_runtime::vertex_paint::VertexPaint";

/// The brush of the vertex colours.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PaintBrush {
    /// Red, green, blue and alpha, linear, 0–1.
    pub color: [f32; 4],
    /// What Shift paints instead.
    pub erase_color: [f32; 4],
    /// Paints with `erase_color`.
    pub erase: bool,
    /// Which of red, green, blue and alpha change.
    pub channels: [bool; 4],
    /// In metres.
    pub radius: f32,
    /// 0–1; at 1 the first touch gives the whole colour.
    pub strength: f32,
    /// Part of the radius in which the effect fades, 0–1.
    pub falloff: f32,
    /// Also the vertices that face away.
    pub back_faces: bool,
}

impl Default for PaintBrush {
    fn default() -> Self {
        Self {
            color: [1.0, 0.0, 0.0, 1.0],
            erase_color: [0.0, 0.0, 0.0, 1.0],
            erase: false,
            // The alpha of a material is often its opacity.
            channels: [true, true, true, false],
            radius: 0.5,
            strength: 0.5,
            falloff: 0.5,
            back_faces: false,
        }
    }
}

/// What the selected objects show instead of their materials.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PaintView {
    /// The colours, without the alpha.
    Colors,
    Red,
    Green,
    Blue,
    Alpha,
}

impl PaintView {
    pub const ALL: [Self; 5] = [Self::Colors, Self::Red, Self::Green, Self::Blue, Self::Alpha];

    /// English name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Colors => "Colors",
            Self::Red => "Red",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Alpha => "Alpha",
        }
    }
}

/// The brush active in the viewport and what the selection shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct PaintTool {
    pub brush: Option<PaintBrush>,
    pub view: Option<PaintView>,
}

/// The answer of [`methods::STATE`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PaintState {
    pub tool: PaintTool,
    /// The selected objects that can be painted.
    pub objects: Vec<PaintedObject>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PaintedObject {
    pub entity: u64,
    pub name: String,
    pub meshes: usize,
    /// `None` while a model that streams from the disk is being read.
    pub vertices: Option<usize>,
    /// How many have a painted colour.
    pub painted: usize,
}

/// A stroke made by a program.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StrokePaint {
    pub entity: u64,
    #[serde(default)]
    pub brush: PaintBrush,
    /// Points of the world the brush goes through.
    pub points: Vec<[f32; 3]>,
    /// Seconds spent on each point.
    #[serde(default = "stroke_seconds")]
    pub seconds: f32,
}

fn stroke_seconds() -> f32 {
    0.5
}

/// One colour on every vertex.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FillPaint {
    pub entities: Vec<u64>,
    pub color: [f32; 4],
    #[serde(default = "every_channel")]
    pub channels: [bool; 4],
}

fn every_channel() -> [bool; 4] {
    [true; 4]
}

/// The colours of an object on others with the same model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CopyPaint {
    pub from: u64,
    pub to: Vec<u64>,
}

/// Back to the colours of the model.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClearPaint {
    pub entities: Vec<u64>,
}

pub mod methods {
    /// The brush, and the selected objects.
    pub const STATE: &str = "oxide.paint.state";
    /// Chooses the brush and the view ([`super::PaintTool`]).
    pub const TOOL: &str = "oxide.paint.tool";
    /// These answer with the changes, a list of [`crate::ComponentEdit`].
    pub const STROKE: &str = "oxide.paint.stroke";
    pub const FILL: &str = "oxide.paint.fill";
    pub const COPY: &str = "oxide.paint.copy";
    pub const CLEAR: &str = "oxide.paint.clear";
}
