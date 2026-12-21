//! [`EaseCurve`]: an easing curve in a component (`docs/curves.md`).

use bevy::prelude::*;
use oxide_curve::Ease;

/// How something goes from start to end: a cubic Bezier from `(0, 0)` to
/// `(1, 1)`, across the time and up how much of the way is done. In Details it
/// is a small picture of the curve that opens an editor with the presets.
///
/// A field of this type in a component is all it takes: `curve.at(t)` gives the
/// eased value, [`EaseCurve::named`] starts from a preset.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default)]
pub struct EaseCurve {
    /// The handle of the start (0..1 across).
    pub start: Vec2,
    /// The handle of the end (0..1 across).
    pub end: Vec2,
}

impl Default for EaseCurve {
    fn default() -> Self {
        Self::SMOOTH
    }
}

impl EaseCurve {
    pub const LINEAR: Self = Self::from_ease(Ease::LINEAR);
    /// Starts and stops gently.
    pub const SMOOTH: Self = Self::from_ease(Ease::SMOOTH);

    pub const fn from_ease(ease: Ease) -> Self {
        Self { start: Vec2::new(ease.x1, ease.y1), end: Vec2::new(ease.x2, ease.y2) }
    }

    pub fn ease(&self) -> Ease {
        Ease::new(self.start.x, self.start.y, self.end.x, self.end.y)
    }

    /// A preset by name (`"Ease In Out"`, `"back_out"`): see [`oxide_curve::PRESETS`].
    pub fn named(name: &str) -> Option<Self> {
        Ease::named(name).map(Self::from_ease)
    }

    /// A preset by name, or four numbers as in CSS (`0.4, 0, 0.2, 1`).
    pub fn parse(text: &str) -> Option<Self> {
        Ease::parse(text).map(Self::from_ease)
    }

    /// How much of the way is done at `time` (0..1).
    pub fn at(&self, time: f32) -> f32 {
        self.ease().at(time)
    }
}

impl From<Ease> for EaseCurve {
    fn from(ease: Ease) -> Self {
        Self::from_ease(ease)
    }
}
