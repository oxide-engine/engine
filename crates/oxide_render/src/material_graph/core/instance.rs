//! Istanze di materiale (`.oxmatinst`): un genitore (un `.oxmat` o un'altra
//! istanza) più i valori dei parametri che cambiano, come i Material Instance
//! di Unreal. L'istanza usa lo shader del genitore: cambiano solo l'uniform e
//! le texture. Fanno eccezione gli switch statici, che scelgono il codice: con
//! valori diversi dal genitore l'istanza ha una variante sua dello shader.

use super::codegen::{Compiled, MAX_PARAMS, MAX_TEXTURES};
use super::graph::{FORMAT_VERSION, INSTANCE_EXTENSION, MaterialGraph};
use super::types::{PinType, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialInstance {
    pub version: u32,
    /// Percorso nel Content del genitore: un `.oxmat` o un altro `.oxmatinst`.
    pub parent: String,
    /// I parametri che l'istanza cambia, per nome.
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

/// Un materiale risolto fino al grafo.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMaterial {
    /// Il `.oxmat` in cima alla catena.
    pub graph: String,
    /// Gli override di tutta la catena: vince l'istanza più vicina.
    pub overrides: BTreeMap<String, Value>,
    /// La catena dei file, dal materiale chiesto al grafo.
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

/// `true` se il percorso è un'istanza (e non un grafo).
pub fn is_instance_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(INSTANCE_EXTENSION))
}

/// Risale la catena dei genitori da `path` fino al grafo. `load` legge
/// un'istanza dal Content.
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
            // L'istanza più vicina a chi chiede ha già messo il suo valore.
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

/// Gli switch statici che gli override cambiano (per compilare la variante).
pub fn static_overrides(graph: &MaterialGraph, overrides: &BTreeMap<String, Value>) -> BTreeMap<String, bool> {
    graph
        .parameters()
        .into_iter()
        .filter(|p| p.is_static)
        .filter_map(|p| overrides.get(&p.name).and_then(Value::as_bool).map(|value| (p.name, value)))
        .collect()
}

/// I valori dell'uniform del materiale: i default dello shader con gli
/// override sopra. Un override del tipo sbagliato si ignora.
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

/// I percorsi delle texture del materiale, per slot (vuoto = bianca).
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

/// Il valore di un parametro dopo gli override, nel tipo del parametro.
pub fn parameter_value(default: &Value, overrides: &BTreeMap<String, Value>, name: &str) -> Value {
    let ty = default.pin_type().unwrap_or(PinType::Float);
    overrides.get(name).and_then(|v| v.coerce(ty)).unwrap_or_else(|| default.clone())
}
