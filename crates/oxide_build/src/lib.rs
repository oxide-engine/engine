//! Build degli asset: import (sorgenti → processati) e, più avanti, packaging.
//!
//! Non dipende da Bevy: produce file che i loader di Bevy leggono già (glTF e
//! KTX2), così il runtime non ha bisogno di loader nostri.

pub mod import;

pub use import::{ImportOptions, ImportReport, import};
