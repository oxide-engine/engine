//! Il nucleo dei materiali a grafo, senza Bevy: lo usano il gioco (per
//! compilare gli `.oxmat` al caricamento), l'import e l'editor.
//!
//! - [`types`]: tipi dei pin, valori, conversioni implicite;
//! - [`graph`]: il modello e il formato RON (`.oxmat`, `.oxmatfn`), con
//!   versione e migrazione;
//! - [`nodes`]: la libreria dei nodi;
//! - [`codegen`]: validazione e generazione del WGSL;
//! - [`wesl`]: il modulo WESL per le passate di Bevy;
//! - [`instance`]: le istanze di materiale (`.oxmatinst`);
//! - [`usage`]: le texture usate da un grafo, per l'import;
//! - [`examples`]: i materiali d'esempio del template.

pub mod codegen;
pub mod examples;
pub mod graph;
pub mod instance;
pub mod nodes;
pub mod types;
pub mod usage;
pub mod wesl;
pub mod wgsl_lib;

#[cfg(test)]
mod tests;

pub use codegen::{
    CompileOptions, Compiled, Diagnostic, FunctionLibrary, MAX_PARAMS, MAX_TEXTURES, NoFunctions, NodePins, ParamSlot, Severity, TextureSlot,
    Validation, compile, function_pins, node_pins, validate,
};
pub use graph::{
    BlendMode, Comment, FORMAT_VERSION, FUNCTION_EXTENSION, FormatError, GraphKind, INSTANCE_EXTENSION, Link, MATERIAL_EXTENSION, MaterialGraph,
    MaterialSettings, Node, NodeId, Parameter, PinRef, ShadingModel,
};
pub use instance::{InstanceError, MaterialInstance, ResolvedMaterial};
pub use nodes::{NodeDef, PinDef, PinDefault, PinKind, PropDef, PropKind};
pub use types::{Conversion, PinType, Value, conversion, convert_expr};
