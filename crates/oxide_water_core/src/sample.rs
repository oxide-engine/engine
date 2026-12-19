//! The answer of the water query (`docs/water.md`, *One query*).

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// The water at a point: what buoyancy, particles, audio, the camera and
/// gameplay read. Surface and Flow answer it the same way.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaterSample {
    /// Height of the surface over the point, metres.
    pub height: f32,
    /// Normal of the surface (unit, up is +Z).
    pub normal: Vec3,
    /// Velocity of the water at the surface: the motion of the waves plus the
    /// current, m/s.
    pub velocity: Vec3,
    /// Depth of the water column under the surface (surface minus bed), when
    /// the bed is known.
    pub depth: Option<f32>,
    /// Every machine computes the same answer (Surface waves and baked flow;
    /// not live simulation).
    pub deterministic: bool,
}

impl WaterSample {
    /// Still water at `height`.
    pub fn flat(height: f32) -> Self {
        Self { height, normal: Vec3::Z, velocity: Vec3::ZERO, depth: None, deterministic: true }
    }

    /// How far `position` is under the surface (negative above it).
    pub fn submersion(&self, position: Vec3) -> f32 {
        self.height - position.z
    }
}
