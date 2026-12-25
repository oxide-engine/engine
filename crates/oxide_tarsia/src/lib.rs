//! `oxide_tarsia`: compiler, capability-based VM and IDE engine for the
//! Tarsia gameplay language (`.ox`).

pub mod actors;
pub mod ast;
pub mod bytecode;
pub mod checker;
pub mod diagnostic;
pub mod ide;
pub mod lexer;
pub mod live;
pub mod parser;
pub mod patch_graph;
pub mod project;
pub mod rust_fns;
pub mod span;
pub mod types;
pub mod vm;

#[cfg(feature = "bevy")]
pub mod bevy_runtime;

pub use oxide_tarsia_macros::tarsia_fn;
