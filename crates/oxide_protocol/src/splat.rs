//! Gaussian splats from the editor (control API, Details).
//!
//! The values of a splat are changed with the generic component methods on
//! `GaussianSplat` (`entity.set_field … path=.opacity`); this module only adds
//! the state that the component does not hold.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Answers with `Vec<`[`super::SplatRow`]`>`.
    pub const STATE: &str = "oxide.splat.state";
}

/// Type path of the component (BRP and scenes).
pub const GAUSSIAN_SPLAT: &str = "oxide_render::splat::GaussianSplat";

/// A splat of the level.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SplatRow {
    pub entity: u64,
    pub name: String,
    /// Source in the Content (`.ply`, `.spz`); empty when none is chosen.
    pub splat: String,
    /// `loading`, `loaded`, `failed` or `none`.
    pub status: String,
    /// Splats in the file (0 until loaded).
    pub count: u32,
    /// Bands of spherical harmonics in the file.
    pub sh_degree: u32,
    /// Bounds of the splat centres, local space.
    pub min: [f32; 3],
    pub max: [f32; 3],
}
