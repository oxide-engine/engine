//! Asset import: from the sources in `Content` to the processed files in `.oxide/imported`.
//! Packaging of the shipped game does not live here but in `oxide_build`.
//!
//! It does not depend on Bevy: it produces files that Bevy's loaders already read
//! (glTF and KTX2), so the runtime needs no loaders of its own.

pub mod assembly;
pub mod axes;
pub mod collision;
pub mod displacement;
pub mod facet;
mod fields;
pub mod fbx;
pub mod import;
pub mod lights;
pub mod lods;
mod normals;
pub mod objects;
pub mod package;
pub mod preview_clip;
pub mod picture;
mod sound;
pub mod splat;
pub mod virtual_textures;
pub mod worlds;

pub use import::{ImportOptions, ImportReport, import};
pub use package::{OxpakPackager, pack_project};
