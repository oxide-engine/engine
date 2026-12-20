//! The model of a material graph and its on-disk format (`.oxmat`,
//! `.oxmatfn`: RON).

use super::types::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Format version written in the files. Old files are not migrated: when the
/// format changes, the files in the repository change with it.
pub const FORMAT_VERSION: u32 = 1;

/// Extension of the graph materials.
pub const MATERIAL_EXTENSION: &str = "oxmat";
/// Extension of the material functions (reusable sub-graphs).
pub const FUNCTION_EXTENSION: &str = "oxmatfn";
/// Extension of the material instances.
pub const INSTANCE_EXTENSION: &str = "oxmatinst";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub u64);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What the graph describes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GraphKind {
    /// A material: it has a Material Output node.
    #[default]
    Material,
    /// A material function: it has Function Input and Function Output nodes.
    Function,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Opaque,
    /// Opaque, with the pixels below the Opacity Mask threshold discarded.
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
    /// Unlit: Emissive is seen (plus Base Color).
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

/// What the weather does to the surfaces of the material.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WeatherResponse {
    /// The rain wets it and the snow covers it, as any other surface.
    #[default]
    Automatic,
    /// Dry and clean whatever the weather: a screen, a hologram, lava.
    Ignored,
    /// The graph does it, with the Weather nodes.
    Custom,
}

impl WeatherResponse {
    pub const ALL: [WeatherResponse; 3] = [Self::Automatic, Self::Ignored, Self::Custom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Automatic",
            Self::Ignored => "None",
            Self::Custom => "Custom",
        }
    }

    /// The surface pass of the weather leaves the material alone.
    pub fn handled(self) -> bool {
        self != Self::Automatic
    }
}

/// The material settings (the properties of the Material Output node).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialSettings {
    pub blend: BlendMode,
    pub shading: ShadingModel,
    pub two_sided: bool,
    /// Rain, snow and dust on the surface (opaque and masked materials).
    pub weather: WeatherResponse,
    /// Opacity Mask threshold (`Masked` only).
    pub opacity_mask_threshold: f32,
    /// By how much, in metres, the World Position Offset can move the vertices:
    /// the virtual geometry widens the cluster bounds by that much in culling.
    pub max_wpo_displacement: f32,
    /// Displacement: how far, in metres, a height of 1 moves the surface along
    /// its normal (negative heights go inwards).
    pub displacement_magnitude: f32,
    /// Displacement: the height (0..1) that stays where the mesh is. 0 raises
    /// everything out of the surface, 1 digs everything in.
    pub displacement_center: f32,
    /// Displacement: meshes drawn without Facet are subdivided until no edge is
    /// longer than this, in metres of the mesh, so the height has vertices to
    /// move. 0 keeps the mesh as it is.
    pub tessellation_edge: f32,
    /// Index of refraction (1.0 air, 1.33 water, 1.5 glass, 2.42 diamond), used
    /// by specular transmission (glass, lenses) and dielectric Fresnel.
    pub ior: f32,
    /// Optical thickness (metres) for refracting glass and lenses.
    pub thickness: f32,
}

impl MaterialSettings {
    /// How far Displacement can move a vertex from the mesh, in metres.
    pub fn displacement_reach(&self) -> f32 {
        let center = self.displacement_center.clamp(0.0, 1.0);
        self.displacement_magnitude.abs() * center.max(1.0 - center)
    }
}

impl Default for MaterialSettings {
    fn default() -> Self {
        Self {
            blend: BlendMode::Opaque,
            shading: ShadingModel::Lit,
            two_sided: false,
            weather: WeatherResponse::Automatic,
            opacity_mask_threshold: 0.333,
            max_wpo_displacement: 0.5,
            displacement_magnitude: 0.1,
            displacement_center: 0.5,
            tessellation_edge: 0.05,
            ior: 1.5,
            thickness: 0.15,
        }
    }
}

/// A node. `kind` is the name of the type in the library ([`super::nodes`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: String,
    /// Position in the editor canvas.
    #[serde(default)]
    pub pos: [f32; 2],
    /// Properties of the node (parameter name, mask, modes…).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, Value>,
    /// Values of the unconnected input pins, when different from the default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, Value>,
    /// Author's note, shown above the node.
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

/// An end of a link: node and pin name.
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

/// A link from an output pin (`from`) to an input pin (`to`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Link {
    pub from: PinRef,
    pub to: PinRef,
}

/// A comment box: it groups the nodes it contains (dragging the
/// box moves them with it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: NodeId,
    pub title: String,
    pub pos: [f32; 2],
    pub size: [f32; 2],
    /// Linear RGB of the box.
    #[serde(default = "default_comment_color")]
    pub color: [f32; 3],
}

fn default_comment_color() -> [f32; 3] {
    [0.25, 0.35, 0.5]
}

/// A material or function graph.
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
    /// Description (for functions: shown in the node menu).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Next free id for nodes and comments.
    #[serde(default)]
    pub next_id: u64,
}

impl Default for MaterialGraph {
    fn default() -> Self {
        Self::new_material()
    }
}

/// An exposed parameter: declared by the parameter nodes, and several nodes with the
/// same name are the same parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub group: String,
    pub default: Value,
    /// Slider limits (scalars only).
    pub min: Option<f32>,
    pub max: Option<f32>,
    /// `true` for static switches: changing them recompiles the shader.
    pub is_static: bool,
    /// The first node that declares it.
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
    /// An empty material: only the Material Output node.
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

    /// An empty function: an input and an output connected.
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

    /// Removes a node with its links.
    pub fn remove_node(&mut self, id: NodeId) {
        self.nodes.retain(|n| n.id != id);
        self.links.retain(|l| l.from.node != id && l.to.node != id);
    }

    /// Links `from` (output) to `to` (input): an input has only one
    /// link, the one that was there is replaced.
    pub fn connect(&mut self, from: PinRef, to: PinRef) {
        self.links.retain(|l| l.to != to);
        self.links.push(Link { from, to });
    }

    /// Links output `from_pin` of `from` to input `to_pin` of `to`.
    pub fn link(&mut self, from: NodeId, from_pin: &str, to: NodeId, to_pin: &str) {
        self.connect(PinRef::new(from, from_pin), PinRef::new(to, to_pin));
    }

    /// Sets a property of a node.
    pub fn set_prop(&mut self, node: NodeId, name: &str, value: Value) {
        if let Some(node) = self.node_mut(node) {
            node.props.insert(name.to_owned(), value);
        }
    }

    /// Sets the value of an unconnected input.
    pub fn set_input(&mut self, node: NodeId, pin: &str, value: Value) {
        if let Some(node) = self.node_mut(node) {
            node.inputs.insert(pin.to_owned(), value);
        }
    }

    pub fn disconnect_input(&mut self, to: &PinRef) {
        self.links.retain(|l| &l.to != to);
    }

    /// Where an input pin gets its value from.
    pub fn source_of(&self, node: NodeId, pin: &str) -> Option<&PinRef> {
        self.links.iter().find(|l| l.to.node == node && l.to.pin == pin).map(|l| &l.from)
    }

    /// The Material Output node (the first, if by mistake there is more than one).
    pub fn output_node(&self) -> Option<&Node> {
        self.nodes.iter().find(|n| n.kind == super::nodes::MATERIAL_OUTPUT)
    }

    /// The exposed parameters, in the order of the nodes (by group and then name
    /// in the editor). With several nodes of the same name the first one applies.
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

    /// Reads a graph from RON text.
    pub fn from_ron(text: &str) -> Result<Self, FormatError> {
        // A hand-written file may lack `next_id`: `alloc_id` never goes below
        // the ids in use.
        let graph: MaterialGraph = ron::from_str(text).map_err(|e| FormatError::Parse(e.to_string()))?;
        if graph.version > FORMAT_VERSION {
            return Err(FormatError::TooNew { found: graph.version, supported: FORMAT_VERSION });
        }
        Ok(graph)
    }

    /// The RON text to write to disk.
    pub fn to_ron(&self) -> String {
        // Fixed LF line endings: otherwise on Windows ron writes CRLF and the files change with the platform.
        let config = ron::ser::PrettyConfig::new().depth_limit(6).struct_names(false).compact_arrays(true).new_line("\n".to_owned());
        ron::ser::to_string_pretty(self, config).expect("a graph always serializes")
    }

    /// Hash of the content that matters for the shader: nodes, properties,
    /// links and settings, not positions, notes and comments. The cache of
    /// compiled shaders uses it.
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

/// 64-bit FNV-1a: stable across platforms and versions (`std`'s hash is not).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

