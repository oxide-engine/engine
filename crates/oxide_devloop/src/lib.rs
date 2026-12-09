//! Il ciclo di sviluppo dei giochi Oxide, senza Bevy.
//!
//! - [`cargo`]: build con `cargo build --message-format=json`;
//! - [`diagnostics`]: errori e warning strutturati (file, riga, colonna, livello);
//! - [`session`]: hot-restart (snapshot via BRP → riavvio → ripristino);
//! - [`watch`]: osservazione dei sorgenti;
//! - [`template`]: project templates (`templates/<id>/`) and new games;
//! - [`engine`]: la copia dell'engine usata da un gioco.
//!
//! Lo usano il binario `oxide-dev` e, dopo il merge, l'editor e la CLI.

pub mod brp;
pub mod cargo;
pub mod diagnostics;
pub mod engine;
pub mod process;
pub mod session;
pub mod template;
pub mod watch;

pub use cargo::{BuildOptions, BuildOutcome, Project};
pub use diagnostics::{Diagnostic, Level, SourceLocation};
pub use session::{CycleOutcome, CycleTimings, DevEvent, DevSession, SessionOptions};
