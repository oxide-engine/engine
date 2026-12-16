//! Material instances (`.oxmatinst`): a parent (an `.oxmat` or another
//! instance) plus the values of the parameters that change, like Unreal's Material Instances.
//! The instance uses the parent's shader: only the uniform and
//! the textures change. Static switches are an exception, as they choose the code: with
//! values different from the parent the instance has a variant of its own of the shader.

use super::codegen::{Compiled, MAX_PARAMS, MAX_TEXTURES};
use super::graph::{FORMAT_VERSION, INSTANCE_EXTENSION, MaterialGraph};
use super::types::{PinType, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialInstance {
    pub version: u32,
    /// Path in the Content of the parent: an `.oxmat` or another `.oxmatinst`.
    pub parent: String,
    /// The parameters the instance changes, by name.
    #[serde(default)]
    pub overrides: BTreeMap<String, Value>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstanceError {
    #[error("not a valid material instance: {0}")]
    Parse(String),
    #[error("the file was written by a newer version of the editor (format {found}, supported up to {supported})")]
    TooNew { found: u32, supported: u32 },
    #[error("the instance has no parent material")]
    NoParent,
    #[error("parent '{0}' not found")]
    MissingParent(String),
    #[error("the parents form a loop: {0}")]
    Loop(String),
}

/// A material resolved down to the graph.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMaterial {
    /// The `.oxmat` at the top of the chain.
    pub graph: String,
    /// The overrides of the whole chain: the nearest instance wins.
    pub overrides: BTreeMap<String, Value>,
    /// The chain of files, from the requested material to the graph.
    pub chain: Vec<String>,
}

impl MaterialInstance {
    pub fn new(parent: &str) -> Self {
        Self { version: FORMAT_VERSION, parent: parent.to_owned(), overrides: BTreeMap::new() }
    }

    pub fn from_ron(text: &str) -> Result<Self, InstanceError> {
        let instance: MaterialInstance = ron::from_str(text).map_err(|e| InstanceError::Parse(e.to_string()))?;
        if instance.version > FORMAT_VERSION {
            return Err(InstanceError::TooNew { found: instance.version, supported: FORMAT_VERSION });
        }
        Ok(instance)
    }

    pub fn to_ron(&self) -> String {
        let config = ron::ser::PrettyConfig::new().struct_names(false).compact_arrays(true).new_line("\n".to_owned());
        ron::ser::to_string_pretty(self, config).expect("an instance always serializes")
    }
}

/// `true` if the path is an instance (and not a graph).
pub fn is_instance_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(INSTANCE_EXTENSION))
}

/// Goes up the chain of parents from `path` to the graph. `load` reads
/// an instance from the Content.
pub fn resolve(path: &str, load: &dyn Fn(&str) -> Option<MaterialInstance>) -> Result<ResolvedMaterial, InstanceError> {
    let mut chain = vec![normalize(path)];
    let mut overrides = BTreeMap::new();
    loop {
        let current = chain.last().expect("never empty").clone();
        if !is_instance_path(&current) {
            return Ok(ResolvedMaterial { graph: current, overrides, chain });
        }
        let instance = load(&current).ok_or_else(|| InstanceError::MissingParent(current.clone()))?;
        for (name, value) in instance.overrides {
            // The instance nearest to the requester has already put its value.
            overrides.entry(name).or_insert(value);
        }
        let parent = normalize(&instance.parent);
        if parent.is_empty() {
            return Err(InstanceError::NoParent);
        }
        if chain.contains(&parent) {
            chain.push(parent);
            return Err(InstanceError::Loop(chain.join(" → ")));
        }
        chain.push(parent);
    }
}

fn normalize(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_owned()
}

/// The static switches that the overrides change (to compile the variant).
pub fn static_overrides(graph: &MaterialGraph, overrides: &BTreeMap<String, Value>) -> BTreeMap<String, bool> {
    graph
        .parameters()
        .into_iter()
        .filter(|p| p.is_static)
        .filter_map(|p| overrides.get(&p.name).and_then(Value::as_bool).map(|value| (p.name, value)))
        .collect()
}

/// The values of the material uniform: the shader defaults with the
/// overrides on top. An override of the wrong type is ignored.
pub fn uniform_values(compiled: &Compiled, overrides: &BTreeMap<String, Value>) -> [[f32; 4]; MAX_PARAMS] {
    let mut values = [[0.0; 4]; MAX_PARAMS];
    for slot in &compiled.params {
        let value = overrides.get(&slot.name).and_then(|v| v.coerce(slot.ty)).unwrap_or_else(|| slot.default.clone());
        if let (Some(v), Some(target)) = (value.as_vec4(), values.get_mut(slot.slot)) {
            *target = v;
        }
    }
    values
}

/// The texture paths of the material, per slot (empty = white).
pub fn texture_paths(compiled: &Compiled, overrides: &BTreeMap<String, Value>) -> [String; MAX_TEXTURES] {
    let mut paths: [String; MAX_TEXTURES] = Default::default();
    for slot in &compiled.textures {
        let overridden = slot.param.as_ref().and_then(|name| overrides.get(name)).and_then(|v| match v {
            Value::Texture(path) | Value::Text(path) => Some(path.clone()),
            _ => None,
        });
        if let Some(target) = paths.get_mut(slot.slot) {
            *target = overridden.unwrap_or_else(|| slot.path.clone());
        }
    }
    paths
}

/// The value of a parameter after the overrides, in the parameter's type.
pub fn parameter_value(default: &Value, overrides: &BTreeMap<String, Value>, name: &str) -> Value {
    let ty = default.pin_type().unwrap_or(PinType::Float);
    overrides.get(name).and_then(|v| v.coerce(ty)).unwrap_or_else(|| default.clone())
}
