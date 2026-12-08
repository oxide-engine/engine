//! `oxide_tarsia`: compilatore, VM capability-based e motore IDE per il
//! linguaggio di gameplay Tarsia (`.ox`).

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
pub mod span;
pub mod types;
pub mod vm;

#[cfg(feature = "bevy")]
pub mod bevy_runtime;

pub use oxide_tarsia_macros::tarsia_fn;
