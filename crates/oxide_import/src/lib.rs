//! Import degli asset: dalle sorgenti in `Content` ai processati in `.oxide/imported`.
//! Il packaging del gioco distribuito non sta qui ma in `oxide_build`.
//!
//! Non dipende da Bevy: produce file che i loader di Bevy leggono già (glTF e
//! KTX2), così il runtime non ha bisogno di loader nostri.

pub mod axes;
pub mod facet;
pub mod import;
pub mod lights;
pub mod package;
mod sound;
pub mod splat;

pub use import::{ImportOptions, ImportReport, import};
pub use package::{OxpakPackager, pack_project};
