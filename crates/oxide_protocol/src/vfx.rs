//! Particle effects from the editor (Particles panel, control API).
//!
//! The effect's values are changed with the generic component methods
//! on the `definition` field of `ParticleEffect`: if the effect comes from an
//! `.oxfx` file, the game rewrites the file (and the other effects that use it
//! update).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with `Vec<`[`super::EffectRow`]`>`.
    pub const STATE: &str = "oxide.vfx.state";
    /// `{ "entity": id }`: the effect starts again from zero (no particles).
    pub const RESTART: &str = "oxide.vfx.restart";
    /// [`super::SaveEffect`] → [`super::SavedEffect`]: the definition
    /// of the effect in an `.oxfx` file of the Content, which the effect then uses.
    pub const SAVE: &str = "oxide.vfx.save";
    /// [`super::PreviewParams`] → [`super::PreviewReply`]: an effect on its own,
    /// even unsaved, rendered outside the scene. Must be called again at intervals:
    /// without requests the game tears down the preview.
    pub const PREVIEW: &str = "oxide.vfx.preview";
}

/// Path of the component (for BRP and scenes).
pub const PARTICLE_EFFECT: &str = "oxide_render::vfx::ParticleEffect";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EffectRow {
    pub entity: u64,
    pub name: String,
    /// `.oxfx` file; empty if the definition is in the component.
    pub effect: String,
    pub playing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreviewParams {
    /// The document that asks: each has its own studio.
    pub session: String,
    /// RON of the effect (that of an `.oxfx`).
    pub effect: String,
    /// Pixels of the image.
    pub size: [u32; 2],
    /// Camera orbit: degrees, distance in metres and looked-at point.
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: [f32; 3],
    pub paused: bool,
    /// 1 = real time.
    pub speed: f32,
    /// An effect that ends by itself starts again.
    pub looping: bool,
    pub floor: bool,
    /// When it changes, the effect starts again from zero.
    pub restart: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PreviewReply {
    /// The block with the latest image (BGRA, see [`crate::shared_image`]);
    /// empty until there is one.
    pub shared: String,
    /// Changes with every new image.
    pub frame: u64,
    /// Live particles.
    pub alive: u32,
    /// Seconds since the last start.
    pub time: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SaveEffect {
    pub entity: u64,
    /// Path in the Content; without it, `effects/<name>.oxfx`.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedEffect {
    pub path: String,
    pub file: String,
}
