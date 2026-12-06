//! Il modello di un grafo di materiale e il suo formato su disco (`.oxmat`,
//! `.oxmatfn`: RON).

use super::types::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Versione del formato scritta nei file. Si alza quando un file vecchio non
/// si può più leggere così com'è: [`migrate`] porta i file vecchi a questa.
pub const FORMAT_VERSION: u32 = 1;

/// Estensione dei materiali a grafo.
pub const MATERIAL_EXTENSION: &str = "oxmat";
/// Estensione delle funzioni di materiale (sotto-grafi riusabili).
pub const FUNCTION_EXTENSION: &str = "oxmatfn";
/// Estensione delle istanze di materiale.
pub const INSTANCE_EXTENSION: &str = "oxmatinst";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Che cosa descrive il grafo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GraphKind {
    /// Un materiale: ha un nodo Material Output.
    #[default]
    Material,
    /// Una funzione di materiale: ha nodi Function Input e Function Output.
    Function,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Opaque,
    /// Opaco, con i pixel sotto la soglia di Opacity Mask scartati.
    Masked,
    Translucent,
    Additive,
}

impl BlendMode {
    pub const ALL: [BlendMode; 4] = [Self::Opaque, Self::Masked, Self::Translucent, Self::Additive];

    pub fn label(self) -> &'static str {
        match self {
            Self::Opaque => "Opaque",
            Self::Masked => "Masked",
            Self::Translucent => "Translucent",
            Self::Additive => "Additive",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShadingModel {
    #[default]
    Lit,
    /// Senza luce: si vede Emissive (più Base Color).
    Unlit,
}

impl ShadingModel {
    pub const ALL: [ShadingModel; 2] = [Self::Lit, Self::Unlit];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lit => "Lit",
            Self::Unlit => "Unlit",
        }
    }
}

/// Le impostazioni del materiale (le proprietà del nodo Material Output).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialSettings {
    pub blend: BlendMode,
    pub shading: ShadingModel,
    pub two_sided: bool,
    /// Soglia di Opacity Mask (solo `Masked`).
    pub opacity_mask_threshold: f32,
    /// Di quanto, in metri, il World Position Offset può spostare i vertici:
    /// la virtual geometry allarga di tanto i limiti dei cluster nel culling.
    pub max_wpo_displacement: f32,
}

impl Default for MaterialSettings {
    fn default() -> Self {
        Self {
            blend: BlendMode::Opaque,
            shading: ShadingModel::Lit,
            two_sided: false,
            opacity_mask_threshold: 0.333,
            max_wpo_displacement: 0.5,
        }
    }
}

/// Un nodo. `kind` è il nome del tipo nella libreria ([`super::nodes`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: String,
    /// Posizione nel canvas dell'editor.
    #[serde(default)]
    pub pos: [f32; 2],
    /// Proprietà del nodo (nome del parametro, maschera, modalità…).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, Value>,
    /// Valori dei pin d'ingresso non collegati, quando diversi dal default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, Value>,
    /// Nota dell'autore, mostrata sopra il nodo.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Node {
    pub fn new(id: NodeId, kind: &str, pos: [f32; 2]) -> Self {
        Self { id, kind: kind.to_owned(), pos, props: BTreeMap::new(), inputs: BTreeMap::new(), note: String::new() }
    }

    pub fn prop_text(&self, name: &str) -> Option<&str> {
        self.props.get(name).and_then(Value::as_text)
    }

    pub fn prop_f32(&self, name: &str) -> Option<f32> {
        self.props.get(name).and_then(Value::as_f32)
    }

    pub fn prop_bool(&self, name: &str) -> Option<bool> {
        self.props.get(name).and_then(Value::as_bool)
    }
}

/// Un capo di un collegamento: nodo e nome del pin.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PinRef {
    pub node: NodeId,
    pub pin: String,
}

impl PinRef {
    pub fn new(node: NodeId, pin: &str) -> Self {
        Self { node, pin: pin.to_owned() }
    }
}

/// Un collegamento da un pin d'uscita (`from`) a un pin d'ingresso (`to`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Link {
    pub from: PinRef,
    pub to: PinRef,
}

/// Un riquadro di commento: raggruppa i nodi che contiene (trascinando il
/// riquadro si muovono con lui).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: NodeId,
    pub title: String,
    pub pos: [f32; 2],
    pub size: [f32; 2],
    /// RGB lineare del riquadro.
    #[serde(default = "default_comment_color")]
    pub color: [f32; 3],
}

fn default_comment_color() -> [f32; 3] {
    [0.25, 0.35, 0.5]
}

/// Un grafo di materiale o di funzione.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialGraph {
    pub version: u32,
    #[serde(default)]
    pub kind: GraphKind,
    #[serde(default)]
    pub settings: MaterialSettings,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
    /// Descrizione (per le funzioni: mostrata nel menu dei nodi).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Prossimo id libero per nodi e commenti.
    #[serde(default)]
    pub next_id: u64,
}

impl Default for MaterialGraph {
    fn default() -> Self {
        Self::new_material()
    }
}

/// Un parametro esposto: lo dichiarano i nodi parametro, e più nodi con lo
/// stesso nome sono lo stesso parametro.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub group: String,
    pub default: Value,
    /// Limiti dello slider (solo scalari).
    pub min: Option<f32>,
    pub max: Option<f32>,
    /// `true` per gli switch statici: cambiarli ricompila lo shader.
    pub is_static: bool,
    /// Il primo nodo che lo dichiara.
    pub node: NodeId,
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("not a valid material graph: {0}")]
    Parse(String),
    #[error("the file was written by a newer version of the editor (format {found}, supported up to {supported})")]
    TooNew { found: u32, supported: u32 },
}

impl MaterialGraph {
    /// Un materiale vuoto: solo il nodo Material Output.
    pub fn new_material() -> Self {
        let mut graph = Self {
            version: FORMAT_VERSION,
            kind: GraphKind::Material,
            settings: MaterialSettings::default(),
            nodes: Vec::new(),
            links: Vec::new(),
            comments: Vec::new(),
            description: String::new(),
            next_id: 1,
        };
        graph.add_node(super::nodes::MATERIAL_OUTPUT, [0.0, 0.0]);
        graph
    }

    /// Una funzione vuota: un ingresso e un'uscita collegati.
    pub fn new_function() -> Self {
        let mut graph = Self { kind: GraphKind::Function, nodes: Vec::new(), next_id: 1, ..Self::new_material() };
        let input = graph.add_node(super::nodes::FUNCTION_INPUT, [-300.0, 0.0]);
        let output = graph.add_node(super::nodes::FUNCTION_OUTPUT, [100.0, 0.0]);
        graph.connect(PinRef::new(input, "out"), PinRef::new(output, "value"));
        graph
    }

    pub fn alloc_id(&mut self) -> NodeId {
        let floor = self.nodes.iter().map(|n| n.id.0).chain(self.comments.iter().map(|c| c.id.0)).max().map_or(1, |max| max + 1);
        let id = self.next_id.max(floor);
        self.next_id = id + 1;
        NodeId(id)
    }

    pub fn add_node(&mut self, kind: &str, pos: [f32; 2]) -> NodeId {
        let id = self.alloc_id();
        let mut node = Node::new(id, kind, pos);
        if let Some(def) = super::nodes::find(kind) {
            for prop in &def.props {
                node.props.insert(prop.name.to_owned(), prop.default.clone());
            }
        }
        self.nodes.push(node);
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Toglie un nodo con i suoi collegamenti.
    pub fn remove_node(&mut self, id: NodeId) {
        self.nodes.retain(|n| n.id != id);
        self.links.retain(|l| l.from.node != id && l.to.node != id);
    }

    /// Collega `from` (uscita) a `to` (ingresso): un ingresso ha un solo
    /// collegamento, quello che c'era si sostituisce.
    pub fn connect(&mut self, from: PinRef, to: PinRef) {
        self.links.retain(|l| l.to != to);
        self.links.push(Link { from, to });
    }

    /// Collega l'uscita `from_pin` di `from` all'ingresso `to_pin` di `to`.
    pub fn link(&mut self, from: NodeId, from_pin: &str, to: NodeId, to_pin: &str) {
        self.connect(PinRef::new(from, from_pin), PinRef::new(to, to_pin));
    }

    /// Imposta una proprietà di un nodo.
    pub fn set_prop(&mut self, node: NodeId, name: &str, value: Value) {
        if let Some(node) = self.node_mut(node) {
            node.props.insert(name.to_owned(), value);
        }
    }

    /// Imposta il valore di un ingresso non collegato.
    pub fn set_input(&mut self, node: NodeId, pin: &str, value: Value) {
        if let Some(node) = self.node_mut(node) {
            node.inputs.insert(pin.to_owned(), value);
        }
    }

    pub fn disconnect_input(&mut self, to: &PinRef) {
        self.links.retain(|l| &l.to != to);
    }

    /// Da dove arriva un pin d'ingresso.
    pub fn source_of(&self, node: NodeId, pin: &str) -> Option<&PinRef> {
        self.links.iter().find(|l| l.to.node == node && l.to.pin == pin).map(|l| &l.from)
    }

    /// Il nodo Material Output (il primo, se per errore ce n'è più d'uno).
    pub fn output_node(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.kind == super::nodes::MATERIAL_OUTPUT)
    }

    /// I parametri esposti, nell'ordine dei nodi (per gruppo e poi nome
    /// nell'editor). Con più nodi dallo stesso nome vale il primo.
    pub fn parameters(&self) -> Vec<Parameter> {
        let mut parameters: Vec<Parameter> = Vec::new();
        for node in &self.nodes {
            let Some(def) = super::nodes::find(&node.kind) else { continue };
            let Some(param_ty) = def.parameter else { continue };
            let name = node.prop_text("name").unwrap_or_default().trim().to_owned();
            if name.is_empty() || parameters.iter().any(|p| p.name == name) {
                continue;
            }
            let default = node
                .props
                .get("default")
                .and_then(|v| v.coerce(param_ty))
                .unwrap_or_else(|| Value::default_for(param_ty));
            parameters.push(Parameter {
                name,
                group: node.prop_text("group").unwrap_or_default().trim().to_owned(),
                default,
                min: node.prop_f32("min"),
                max: node.prop_f32("max"),
                is_static: def.static_parameter,
                node: node.id,
            });
        }
        parameters
    }

    /// Legge un grafo dal testo RON, portandolo alla versione corrente.
    pub fn from_ron(text: &str) -> Result<Self, FormatError> {
        let mut graph: MaterialGraph = ron::from_str(text).map_err(|e| FormatError::Parse(e.to_string()))?;
        if graph.version > FORMAT_VERSION {
            return Err(FormatError::TooNew { found: graph.version, supported: FORMAT_VERSION });
        }
        migrate(&mut graph);
        Ok(graph)
    }

    /// Il testo RON da scrivere su disco.
    pub fn to_ron(&self) -> String {
        // A capo LF fissi: altrimenti su Windows ron scrive CRLF e i file cambiano con la piattaforma.
        let config = ron::ser::PrettyConfig::new().depth_limit(6).struct_names(false).compact_arrays(true).new_line("\n".to_owned());
        ron::ser::to_string_pretty(self, config).expect("un grafo si serializza sempre")
    }

    /// Hash del contenuto che conta per lo shader: nodi, proprietà,
    /// collegamenti e impostazioni, non posizioni, note e commenti. Lo usa la
    /// cache degli shader compilati.
    pub fn semantic_hash(&self) -> u64 {
        let mut clean = self.clone();
        clean.comments.clear();
        clean.description.clear();
        clean.next_id = 0;
        for node in &mut clean.nodes {
            node.pos = [0.0; 2];
            node.note.clear();
        }
        clean.nodes.sort_by_key(|n| n.id);
        clean.links.sort_by(|a, b| (&a.to, &a.from).cmp(&(&b.to, &b.from)));
        fnv1a(ron::to_string(&clean).unwrap_or_default().as_bytes())
    }
}

/// FNV-1a a 64 bit: stabile fra piattaforme e versioni (l'hash di `std` no).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Una rinomina di un tipo di nodo: `(ultima versione col nome vecchio, vecchio, nuovo)`.
pub type KindRename = (u32, &'static str, &'static str);
/// Una rinomina di un pin: `(ultima versione col nome vecchio, nodo, vecchio, nuovo)`.
pub type PinRename = (u32, &'static str, &'static str, &'static str);

/// I nodi che hanno cambiato nome. Vuota finché il formato è alla versione 1:
/// quando un nodo si rinomina si alza [`FORMAT_VERSION`] e si aggiunge qui.
const RENAMED_KINDS: &[KindRename] = &[];

/// I pin che hanno cambiato nome (come [`RENAMED_KINDS`]).
const RENAMED_PINS: &[PinRename] = &[];

/// Porta un grafo letto da un file vecchio alla versione corrente.
pub fn migrate(graph: &mut MaterialGraph) {
    migrate_with(graph, FORMAT_VERSION, RENAMED_KINDS, RENAMED_PINS);
}

/// [`migrate`] con le tabelle date (i test ci provano il meccanismo).
pub fn migrate_with(graph: &mut MaterialGraph, target: u32, kinds_table: &[KindRename], pins_table: &[PinRename]) {
    let from = graph.version;
    if from >= target {
        return;
    }
    for node in &mut graph.nodes {
        for (last, old, new) in kinds_table {
            if from <= *last && node.kind == *old {
                node.kind = (*new).to_owned();
            }
        }
    }
    let kinds: BTreeMap<NodeId, String> = graph.nodes.iter().map(|n| (n.id, n.kind.clone())).collect();
    let rename = |node: NodeId, pin: &mut String| {
        let Some(kind) = kinds.get(&node) else { return };
        for (last, of, old, new) in pins_table {
            if from <= *last && kind == of && pin == old {
                *pin = (*new).to_owned();
            }
        }
    };
    for link in &mut graph.links {
        rename(link.from.node, &mut link.from.pin);
        rename(link.to.node, &mut link.to.pin);
    }
    for node in &mut graph.nodes {
        let id = node.id;
        let inputs = std::mem::take(&mut node.inputs);
        node.inputs = inputs
            .into_iter()
            .map(|(mut pin, value)| {
                rename(id, &mut pin);
                (pin, value)
            })
            .collect();
    }
    // Un file scritto a mano può non avere `next_id`: si ricalcola.
    graph.next_id = 0;
    let next = graph.alloc_id();
    graph.next_id = next.0;
    graph.version = target;
}
