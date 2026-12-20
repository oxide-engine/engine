//! The core of the graph materials, without Bevy: used by the game (to
//! compile the `.oxmat` files on load), the importer and the editor.
//!
//! - [`types`]: pin types, values, implicit conversions;
//! - [`graph`]: the model and the RON format (`.oxmat`, `.oxmatfn`), with
//!   version and migration;
//! - [`nodes`]: the node library;
//! - [`codegen`]: validation and WGSL generation;
//! - [`wesl`]: the WESL module for Bevy's passes;
//! - [`instance`]: material instances (`.oxmatinst`);
//! - [`usage`]: the textures used by a graph, for the import;
//! - [`examples`]: the template's example materials.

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
    MaterialSettings, Node, NodeId, Parameter, PinRef, ShadingModel, WeatherResponse,
};
pub use instance::{InstanceError, MaterialInstance, ResolvedMaterial};
pub use nodes::{NodeDef, PinDef, PinDefault, PinKind, PropDef, PropKind};
pub use types::{Conversion, PinType, RampStop, Value, conversion, convert_expr};
