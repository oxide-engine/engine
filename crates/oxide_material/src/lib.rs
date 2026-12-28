//! The graph materials: the model, the nodes, the checks and the shaders they
//! become. No Bevy, no GPUI and no C or C++ libraries: the game uses it to compile the
//! `.oxmat` files when it loads them, the importer, the CLI and the editor to read and
//! edit them, and the Materia Editor in the browser (`docs/material-graph.md`).
//!
//! - [`types`]: pin types, values, implicit conversions;
//! - [`graph`]: the model and the RON format (`.oxmat`, `.oxmatfn`);
//! - [`nodes`]: the node library;
//! - [`codegen`]: validation and WGSL generation;
//! - [`wesl`]: the WESL module for Bevy's passes;
//! - [`instance`]: material instances (`.oxmatinst`);
//! - [`usage`]: the textures used by a graph, for the import;
//! - [`weather`]: what the weather does to a surface, as WGSL;
//! - [`examples`]: the template's example materials.

pub mod codegen;
pub mod cost;
pub mod examples;
pub mod graph;
pub mod instance;
pub mod nodes;
pub mod types;
pub mod usage;
pub mod weather;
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
    MaterialSettings, Node, NodeId, Parameter, PinRef, ShadingModel, WeatherResponse,
};
pub use instance::{InstanceError, MaterialInstance, ResolvedMaterial};
pub use nodes::{NodeDef, PinDef, PinDefault, PinKind, PropDef, PropKind};
pub use types::{Conversion, PinType, RampStop, Value, conversion, convert_expr};
