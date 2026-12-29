//! Graph materials: a graph of nodes (`.oxmat`) that becomes a WESL shader
//! hooked into the passes of `StandardMaterial` (see `docs/material-graph.md`).
//!
//! - [`core`]: model, node library, validation and code
//!   generation. No Bevy.
//! - `runtime` (feature `bevy`): the assets, the [`GraphMaterial`] component and
//!   the Bevy material that uses the generated shader.
//! - [`preview`] (feature `bevy`): the preview for the editor, rendered by the game.
//! - [`preview_desk`] (feature `bevy`): the requests of the editor to the preview.
//! - `studio` (feature `bevy`): the graph materials without the rest of the renderer.
//! - [`tessellation`] (feature `bevy`): meshes subdivided for Displacement.

pub use oxide_material as core;

#[cfg(feature = "bevy")]
pub mod clock;
#[cfg(feature = "bevy")]
pub mod preview;
#[cfg(feature = "bevy")]
pub mod preview_desk;
#[cfg(feature = "bevy")]
mod relief;
#[cfg(feature = "bevy")]
mod studio;
#[cfg(feature = "bevy")]
pub(crate) mod runtime;
#[cfg(feature = "bevy")]
pub mod tessellation;

#[cfg(feature = "bevy")]
pub use runtime::*;
#[cfg(feature = "bevy")]
pub use studio::MaterialStudioPlugin;
