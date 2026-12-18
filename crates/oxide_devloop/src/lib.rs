//! The development loop of Oxide games, without Bevy.
//!
//! - [`cargo`]: build with `cargo build --message-format=json`;
//! - [`diagnostics`]: structured errors and warnings (file, line, column, level);
//! - [`session`]: hot-restart (snapshot via BRP → restart → restore);
//! - [`watch`]: watching the sources;
//! - [`template`]: project templates (`templates/<id>/`) and new games;
//! - [`engine`]: the copy of the engine used by a game;
//! - [`blender`]: the OxideEngine Link add-on for Blender;
//! - [`skills`]: skills for AI agents, copied into projects.
//!
//! It is used by the `oxide-dev` binary and, after the merge, by the editor and the CLI.

pub mod blender;
pub mod brp;
pub mod cargo;
pub mod diagnostics;
pub mod engine;
pub mod process;
pub mod session;
pub mod skills;
pub mod template;
pub mod watch;

pub use cargo::{BuildOptions, BuildOutcome, Project};
pub use diagnostics::{Diagnostic, Level, SourceLocation};
pub use session::{CycleOutcome, CycleTimings, DevEvent, DevSession, SessionOptions};
