//! From the graph to WGSL.
//!
//! The evaluation starts from the Material Output pins and goes up the links:
//! a node is emitted only if someone asks for one of its outputs (dead code
//! does not enter the shader) and only once per stage. Each output becomes
//! a `let`; material functions are expanded in place.
//!
//! The result ([`Compiled`]) has two forms of the same code:
//! - `body`: pure WGSL (structs, bindings, helpers and the three functions
//!   `oxmat_surface`, `oxmat_opacity`, `oxmat_wpo`), which naga validates on its own;
//! - `wesl`: the module for Bevy, that is `body` plus the entry points that
//!   hook it into the passes of `StandardMaterial` ([`crate::wesl`]).
//!
//! The validation ([`validate`]) uses the same emitter on all the nodes,
//! even those not connected to the output, and collects the errors per node.

use crate::graph::{BlendMode, GraphKind, MaterialGraph, MaterialSettings, Node, NodeId, PinRef, ShadingModel, WeatherResponse, fnv1a};
use crate::nodes::{self, NodeDef, PinDef, PinDefault, PinKind};
use crate::types::{PinType, Value, convert_expr};
use crate::wgsl_lib;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// At most this many numeric parameters (one `vec4` slot each in the uniform).
pub const MAX_PARAMS: usize = 128;
/// At most this many textures per material.
pub const MAX_TEXTURES: usize = 8;

/// The Texture output of a procedural texture is not a texture binding: it names
/// the node, and whoever samples it computes the pattern at its own UVs.
const PROCEDURAL_MARKER: &str = "@procedural:";

pub fn procedural_marker(node: NodeId) -> String {
    format!("{PROCEDURAL_MARKER}{node}")
}

/// The node a procedural Texture output comes from.
pub fn procedural_node(expr: &str) -> Option<NodeId> {
    expr.strip_prefix(PROCEDURAL_MARKER).and_then(|id| id.parse().ok()).map(NodeId)
}

/// An error already written among the diagnostics: whoever receives it does not repeat it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reported;
pub type R<T> = Result<T, Reported>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Fragment,
    /// World Position Offset: no derivatives or screen data.
    Vertex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// A problem of the graph, on the node (and pin) that causes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub node: Option<NodeId>,
    pub pin: Option<String>,
    pub severity: Severity,
    pub message: String,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.node {
            Some(node) => write!(f, "node {node}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

/// Where the material functions (`.oxmatfn`) called by the graph come from.
pub trait FunctionLibrary {
    /// The graph of the function at `path` of the Content.
    fn function(&self, path: &str) -> Option<MaterialGraph>;
}

/// No function available.
pub struct NoFunctions;

impl FunctionLibrary for NoFunctions {
    fn function(&self, _: &str) -> Option<MaterialGraph> {
        None
    }
}

impl FunctionLibrary for BTreeMap<String, MaterialGraph> {
    fn function(&self, path: &str) -> Option<MaterialGraph> {
        self.get(path).cloned()
    }
}

impl<F: Fn(&str) -> Option<MaterialGraph>> FunctionLibrary for F {
    fn function(&self, path: &str) -> Option<MaterialGraph> {
        self(path)
    }
}

/// The output of a node: pin, WGSL expression, type.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub pin: String,
    pub expr: String,
    pub ty: PinType,
}

/// A numeric parameter in the material uniform (`oxmat.v[slot]`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSlot {
    pub name: String,
    pub ty: PinType,
    pub default: Value,
    pub slot: usize,
}

/// A material texture (`oxmat_tex{slot}`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextureSlot {
    /// The name of the parameter, if the texture is exposed.
    pub param: Option<String>,
    /// Path in the Content (empty = white).
    pub path: String,
    pub slot: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    /// Values of the static switches (from the instances); the others use the default.
    pub static_overrides: BTreeMap<String, bool>,
    /// Node thumbnails: the outputs to show as the color of an unlit material.
    /// One shader for all of them: which one is told by the [`CELL_PARAM`] parameter.
    pub previews: Vec<PinRef>,
    /// For the editor: the values written in the graph (constants, unconnected
    /// inputs) go into the uniform instead of the code. Dragging a
    /// color changes only the uniform: the shader stays the same. The distributed
    /// game keeps them in the code, where the compiler simplifies them.
    pub live_values: bool,
}

/// The internal parameters (live values) have a name that starts like this: they
/// are not exposed and do not appear among those of the material.
pub const INTERNAL_PREFIX: char = '@';
/// The internal parameter that chooses which of the [`CompileOptions::previews`] to show.
pub const CELL_PARAM: &str = "@cell";
/// How many uniform slots at most the live values can take, together
/// with the parameters: the others stay for whoever comes after.
const LIVE_SLOTS: usize = 120;

/// A shader generated from a graph.
#[derive(Clone, Debug)]
pub struct Compiled {
    /// The WESL module for Bevy.
    pub wesl: String,
    /// The pure WGSL (without Bevy's entry points).
    pub body: String,
    pub params: Vec<ParamSlot>,
    pub textures: Vec<TextureSlot>,
    /// The static switches met and the value used.
    pub static_switches: BTreeMap<String, bool>,
    pub settings: MaterialSettings,
    /// The graph moves the vertices (World Position Offset or Displacement):
    /// the graph's vertex shader is needed.
    pub uses_wpo: bool,
    /// World Position Offset is connected.
    pub uses_offset: bool,
    /// Displacement is connected: the vertices move along the normal and the
    /// fragment bends the normal to follow the height.
    pub uses_displacement: bool,
    /// Normal is connected.
    pub uses_normal: bool,
    /// Transmission is connected or non-zero (enables glass/lens refraction).
    pub uses_transmission: bool,
    /// Subsurface is connected or non-zero (enables two-sided foliage light transmission).
    pub uses_subsurface: bool,
    /// The graph reads the weather (its nodes of the Weather category).
    pub uses_weather: bool,
    /// The graph reads the virtual texture of the ground.
    pub uses_ground: bool,
    /// There is a Runtime Virtual Texture Output: `oxmat_page_surface` is what the material
    /// writes in the ground.
    pub page_output: bool,
    /// Hash of the WESL: two graphs with the same hash use the same pipeline.
    pub hash: u64,
    pub warnings: Vec<Diagnostic>,
    /// The type of each evaluated output (for the editor).
    pub pin_types: BTreeMap<(NodeId, String), PinType>,
}

impl Compiled {
    /// A complete WGSL module for naga: `body` plus test entry points that
    /// call the three functions of the graph. Bevy does not need it: it serves the tests and
    /// finding errors without a game open.
    pub fn validation_wgsl(&self) -> String {
        format!(
            "{}\n\
             @fragment\n\
             fn oxmat_check_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{\n\
             \x20   var in: OxIn;\n\
             \x20   in.frag_coord = position;\n\
             \x20   in.world_normal = vec3<f32>(0.0, 0.0, 1.0);\n\
             \x20   let surface = {page}(in);\n\
             \x20   return vec4<f32>(surface.base_color + surface.emissive + surface.normal, surface.opacity * oxmat_opacity(in));\n\
             }}\n\n\
             @vertex\n\
             fn oxmat_check_vertex(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {{\n\
             \x20   var in: OxIn;\n\
             \x20   in.world_position = position;\n\
             \x20   in.world_normal = vec3<f32>(0.0, 0.0, 1.0);\n\
             \x20   return vec4<f32>(position + oxmat_wpo(in), 1.0);\n\
             }}\n",
            self.body.replace("@group(OXMAT_GROUP)", "@group(3)"),
            page = self.page_function()
        )
    }
}

impl Compiled {
    /// The slots whose texture can be a virtual one.
    pub fn tiled_slots(&self) -> [bool; MAX_TEXTURES] {
        std::array::from_fn(|slot| wgsl_lib::reads_tiles(&self.body, slot))
    }

    /// The WESL module for Bevy when some of the textures are virtual.
    pub fn wesl_with_tiles(&self) -> String {
        crate::wesl::module(&self.body, &self.settings, self.uses_wpo, self.uses_ground, self.uses_transmission, true)
    }

    /// The function that says what the material writes in the virtual texture of the ground.
    pub fn page_function(&self) -> &'static str {
        if self.page_output { "oxmat_page_surface" } else { "oxmat_surface" }
    }

    /// Whether a point always looks the same, whoever looks at it and whenever, and gives off
    /// no light: only then its look can be drawn once and kept (the runtime virtual texture).
    pub fn is_still(&self) -> bool {
        !["in.time", "in.view_dir", "in.camera_position", "in.pixel_depth", "in.scene_depth", "in.screen_uv", "in.frag_coord"]
            .iter()
            .any(|input| self.body.contains(input))
            && self.body.contains("    surface.emissive = vec3<f32>(0.0);\n")
    }

    /// The functions of the graph as layers of a material that mixes several
    /// (the terrain): each name takes the prefix `prefix`, the parameters are
    /// read from `params` (an expression of type `OxParams`), the textures from the
    /// variables `textures` (one per slot). [`layer_types`] must be included once.
    pub fn layer_wgsl(&self, prefix: &str, params: &str, textures: &[String]) -> String {
        let body = self.body.strip_prefix(BODY_HEADER).unwrap_or(&self.body);
        // The weather is the same for every layer: [`layer_weather`] has it once.
        let weather = wgsl_lib::find("weather").map_or("", |helper| helper.source.trim_matches('\n'));
        let body = if self.uses_weather { body.replacen(weather, "", 1) } else { body.to_owned() };
        let mut out = String::with_capacity(body.len() + body.len() / 8);
        let mut rest = body.as_str();
        while let Some(at) = rest.find("oxmat") {
            let boundary = !rest[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            out.push_str(&rest[..at]);
            let end = rest[at..].find(|c: char| !c.is_ascii_alphanumeric() && c != '_').map_or(rest.len(), |n| at + n);
            let name = &rest[at..end];
            let texture = name.strip_prefix("oxmat_tex").and_then(|n| n.parse::<usize>().ok()).and_then(|n| textures.get(n));
            match (boundary, texture) {
                (true, Some(texture)) => out.push_str(texture),
                (true, None) if name == "oxmat" => out.push_str(params),
                (true, None) if name.starts_with("oxmat_sampler_") => out.push_str(name),
                (true, None) => {
                    out.push_str(prefix);
                    out.push_str(name);
                }
                (false, _) => out.push_str(name),
            }
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }
}

/// The types used by [`Compiled::layer_wgsl`], without the bindings.
pub fn layer_types() -> &'static str {
    BODY_HEADER.split("@group").next().unwrap_or_default()
}

/// The weather for layers with Weather nodes, to include once next to
/// [`layer_types`]: always dry and calm, because what mixes the layers (the terrain)
/// takes the weather as a whole from the surface pass. `texture` is any 2D texture
/// of the module (the code names one, and never reads it).
pub fn layer_weather(texture: &str) -> String {
    format!(
        "{}\nvar<private> oxw_data: OxwData;\nvar<private> oxw_map: OxwMap;\n\n{}\n",
        crate::weather::TYPES,
        crate::weather::FUNCTIONS.replace("oxw_map_depth", texture)
    )
}

/// The result of the validation: the problems and the type of the output pins.
#[derive(Clone, Debug, Default)]
pub struct Validation {
    pub diagnostics: Vec<Diagnostic>,
    pub pin_types: BTreeMap<(NodeId, String), PinType>,
}

impl Validation {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity == Severity::Error)
    }

    pub fn errors_of(&self, node: NodeId) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter().filter(move |d| d.node == Some(node))
    }
}

/// The pins of a node as the editor sees them. Those of a function call
/// come from the function's graph.
#[derive(Clone, Debug, Default)]
pub struct NodePins {
    pub inputs: Vec<PinDef>,
    /// Name, label and declared type of the outputs.
    pub outputs: Vec<(String, String, PinKind)>,
}

pub fn node_pins(node: &Node, lib: &dyn FunctionLibrary) -> NodePins {
    match node.kind.as_str() {
        nodes::FUNCTION_CALL => {
            let Some(function) = node.prop_text("function").filter(|p| !p.trim().is_empty()).and_then(|p| lib.function(p)) else {
                return NodePins::default();
            };
            function_pins(&function)
        }
        nodes::FUNCTION_INPUT => {
            let ty = nodes::input_type_of(node.prop_text("type").unwrap_or("Float"));
            NodePins { inputs: Vec::new(), outputs: vec![("out".to_owned(), "Out".to_owned(), PinKind::Fixed(ty))] }
        }
        kind => match nodes::find(kind) {
            Some(def) => NodePins {
                inputs: def.inputs.clone(),
                outputs: def.outputs.iter().map(|o| (o.name.clone(), o.label.clone(), o.kind)).collect(),
            },
            None => NodePins::default(),
        },
    }
}

/// The pins that a function offers to whoever calls it.
pub fn function_pins(function: &MaterialGraph) -> NodePins {
    let mut pins = NodePins::default();
    for node in &function.nodes {
        let name = node.prop_text("name").unwrap_or_default().trim().to_owned();
        if name.is_empty() {
            continue;
        }
        match node.kind.as_str() {
            nodes::FUNCTION_INPUT if !pins.inputs.iter().any(|p| p.name == name) => {
                let ty = nodes::input_type_of(node.prop_text("type").unwrap_or("Float"));
                let default = match function_input_default(node, ty) {
                    Some(value) => PinDefault::Value(value),
                    None => PinDefault::Optional,
                };
                pins.inputs.push(PinDef { label: name.clone(), name, kind: PinKind::Fixed(ty), default });
            }
            nodes::FUNCTION_OUTPUT if !pins.outputs.iter().any(|(n, _, _)| *n == name) => {
                pins.outputs.push((name.clone(), name, PinKind::Any));
            }
            _ => {}
        }
    }
    pins
}

fn function_input_default(node: &Node, ty: PinType) -> Option<Value> {
    if ty == PinType::Texture2d {
        return None;
    }
    Some(node.props.get("default").and_then(|v| v.coerce(ty)).unwrap_or_else(|| Value::default_for(ty)))
}

// ---------------------------------------------------------------------------
// Emitter

struct Shared<'o> {
    statics: &'o BTreeMap<String, bool>,
    /// Uniform slots granted to live values (0 = in the code).
    live_slots: usize,
    params: Vec<ParamSlot>,
    textures: Vec<TextureSlot>,
    static_switches: BTreeMap<String, bool>,
    helpers: BTreeSet<&'static str>,
    diagnostics: Vec<Diagnostic>,
    functions: HashMap<String, Option<Rc<MaterialGraph>>>,
}

impl Shared<'_> {
    fn push(&mut self, diagnostic: Diagnostic) {
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }
}

/// Where we are evaluating: the material graph or a called function.
struct Frame<'g> {
    graph: &'g MaterialGraph,
    /// Prefix of the `let` names (empty in the main graph).
    prefix: String,
    /// The arguments of the call (`None` in the main graph).
    args: Option<HashMap<String, (String, PinType)>>,
    /// The node of the main graph to which the errors of a function are attributed.
    blame: Option<(NodeId, String)>,
}

struct Emitter<'a, 'o> {
    lib: &'a dyn FunctionLibrary,
    stage: Stage,
    shared: &'a mut Shared<'o>,
    lines: Vec<String>,
    memo: HashMap<(String, NodeId), R<Rc<Vec<Out>>>>,
    visiting: Vec<(String, NodeId)>,
    calls: Vec<String>,
    types: BTreeMap<(NodeId, String), PinType>,
    temp: usize,
    /// A procedural texture computed for whoever samples it: its UVs.
    uv_override: Option<(NodeId, String)>,
}

/// What the emitter of a node can ask for.
pub struct NodeCtx<'c, 'a, 'o, 'g> {
    em: &'c mut Emitter<'a, 'o>,
    frame: &'c Frame<'g>,
    node: &'c Node,
    def: &'static NodeDef,
}

impl<'a, 'o> Emitter<'a, 'o> {
    fn new(lib: &'a dyn FunctionLibrary, stage: Stage, shared: &'a mut Shared<'o>) -> Self {
        Self {
            lib,
            stage,
            shared,
            lines: Vec::new(),
            memo: HashMap::new(),
            visiting: Vec::new(),
            calls: Vec::new(),
            types: BTreeMap::new(),
            temp: 0,
            uv_override: None,
        }
    }

    fn diag(&mut self, frame: &Frame<'_>, node: NodeId, pin: Option<&str>, severity: Severity, message: impl Into<String>) {
        let message = message.into();
        let diagnostic = match &frame.blame {
            Some((call, function)) => Diagnostic { node: Some(*call), pin: None, severity, message: format!("In function '{function}': {message}") },
            None => Diagnostic { node: Some(node), pin: pin.map(str::to_owned), severity, message },
        };
        self.shared.push(diagnostic);
    }

    fn error<T>(&mut self, frame: &Frame<'_>, node: NodeId, pin: Option<&str>, message: impl Into<String>) -> R<T> {
        self.diag(frame, node, pin, Severity::Error, message);
        Err(Reported)
    }

    fn convert(&mut self, frame: &Frame<'_>, node: NodeId, pin: &str, expr: &str, from: PinType, to: PinType) -> R<String> {
        match convert_expr(expr, from, to) {
            Some(expr) => Ok(expr),
            None => {
                let hint = match (from.components(), to.components()) {
                    (Some(a), Some(b)) if a < b => " (use Append to add the missing components)",
                    _ => "",
                };
                self.error(frame, node, Some(pin), format!("Cannot connect {} to {}{hint}", from.label(), to.label()))
            }
        }
    }

    /// The outputs of a node, emitting it if it is the first time.
    fn eval_node(&mut self, frame: &Frame<'_>, id: NodeId) -> R<Rc<Vec<Out>>> {
        let key = (frame.prefix.clone(), id);
        if let Some(done) = self.memo.get(&key) {
            return done.clone();
        }
        if let Some(start) = self.visiting.iter().position(|k| *k == key) {
            // A cycle: every node that is part of it reports it.
            let members: Vec<NodeId> = self.visiting[start..].iter().map(|(_, node)| *node).collect();
            for member in members {
                self.diag(frame, member, None, Severity::Error, "The node is part of a cycle: a node cannot depend on its own output");
            }
            return Err(Reported);
        }
        let Some(node) = frame.graph.node(id) else { return Err(Reported) };
        self.visiting.push(key.clone());
        let result = self.emit_node(frame, node).map(Rc::new);
        self.visiting.pop();
        self.memo.insert(key, result.clone());
        result
    }

    /// An output of a node, on behalf of the pin `consumer` that reads it.
    fn eval_output(&mut self, frame: &Frame<'_>, source: &PinRef, consumer: (NodeId, &str)) -> R<(String, PinType)> {
        if frame.graph.node(source.node).is_none() {
            return self.error(frame, consumer.0, Some(consumer.1), "The link comes from a node that no longer exists");
        }
        let outs = self.eval_node(frame, source.node)?;
        match outs.iter().find(|o| o.pin == source.pin) {
            Some(out) => Ok((out.expr.clone(), out.ty)),
            None => self.error(frame, consumer.0, Some(consumer.1), format!("The link comes from the output '{}', which no longer exists", source.pin)),
        }
    }

    fn emit_node(&mut self, frame: &Frame<'_>, node: &Node) -> R<Vec<Out>> {
        let outs = match node.kind.as_str() {
            nodes::FUNCTION_CALL => self.emit_call(frame, node)?,
            nodes::FUNCTION_INPUT => self.emit_function_input(frame, node)?,
            nodes::FUNCTION_OUTPUT => {
                // It is evaluated to find its errors; whoever calls reads the value.
                let def = nodes::find(nodes::FUNCTION_OUTPUT).expect("in the library");
                NodeCtx { em: self, frame, node, def }.input("value")?;
                Vec::new()
            }
            kind => {
                let Some(def) = nodes::find(kind) else {
                    return self.error(frame, node.id, None, format!("Unknown node type '{kind}'"));
                };
                if def.fragment_only && self.stage == Stage::Vertex {
                    return self.error(
                        frame,
                        node.id,
                        None,
                        format!("{} needs per-pixel data and cannot feed World Position Offset or Displacement", def.title),
                    );
                }
                let mut ctx = NodeCtx { em: self, frame, node, def };
                match def.custom {
                    Some(custom) => custom(&mut ctx)?,
                    None => ctx.emit_template()?,
                }
            }
        };
        // Every non-trivial output becomes a `let`: whoever uses it more than once does not recompute it.
        let mut bound = Vec::with_capacity(outs.len());
        for out in outs {
            let simple = out.expr.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            let expr = if simple || !can_bind(out.ty) {
                out.expr
            } else {
                let name = format!("n{}{}_{}", frame.prefix, node.id, sanitize(&out.pin));
                self.lines.push(format!("    let {name}: {} = {};", out.ty.wgsl(), out.expr));
                name
            };
            if frame.prefix.is_empty() {
                self.types.insert((node.id, out.pin.clone()), out.ty);
            }
            bound.push(Out { pin: out.pin, expr, ty: out.ty });
        }
        Ok(bound)
    }

    fn load_function(&mut self, path: &str) -> Option<Rc<MaterialGraph>> {
        if let Some(cached) = self.shared.functions.get(path) {
            return cached.clone();
        }
        let loaded = self.lib.function(path).map(Rc::new);
        self.shared.functions.insert(path.to_owned(), loaded.clone());
        loaded
    }

    fn emit_call(&mut self, frame: &Frame<'_>, node: &Node) -> R<Vec<Out>> {
        let path = node.prop_text("function").unwrap_or_default().trim().to_owned();
        if path.is_empty() {
            return self.error(frame, node.id, None, "Pick a material function in Details");
        }
        let Some(function) = self.load_function(&path) else {
            return self.error(frame, node.id, None, format!("Material function '{path}' not found"));
        };
        if function.kind != GraphKind::Function {
            return self.error(frame, node.id, None, format!("'{path}' is a material, not a material function"));
        }
        if self.calls.contains(&path) {
            return self.error(frame, node.id, None, format!("Material function '{path}' calls itself"));
        }
        let pins = function_pins(&function);
        // The arguments connected or written on the node; the others use the function's default.
        let mut args = HashMap::new();
        let mut failed = false;
        for pin in &pins.inputs {
            let PinKind::Fixed(ty) = pin.kind else { continue };
            let value = if let Some(source) = frame.graph.source_of(node.id, &pin.name) {
                let source = source.clone();
                self.eval_output(frame, &source, (node.id, &pin.name)).and_then(|(expr, from)| self.convert(frame, node.id, &pin.name, &expr, from, ty))
            } else if let Some(value) = node
                .inputs
                .get(&pin.name)
                .and_then(|v| v.coerce(ty))
                .or_else(|| match &pin.default {
                    PinDefault::Value(value) => Some(value.clone()),
                    _ => None,
                })
                .filter(|v| v.wgsl().is_some())
            {
                // Written or default, the value goes through a live slot in
                // the editor: writing it does not change the shader.
                let def = nodes::find(nodes::FUNCTION_CALL).expect("in the library");
                Ok(NodeCtx { em: self, frame, node, def }.value(&pin.name, &value))
            } else {
                continue;
            };
            match value {
                Ok(expr) if procedural_node(&expr).is_some() => {
                    failed = true;
                    self.diag(frame, node.id, Some(&pin.name), Severity::Error, "A procedural texture cannot go into a material function: connect its Color or Value instead");
                }
                Ok(expr) => {
                    args.insert(pin.name.clone(), (expr, ty));
                }
                Err(Reported) => failed = true,
            }
        }
        if failed {
            return Err(Reported);
        }
        let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
        let inner = Frame {
            graph: &function,
            prefix: format!("{}c{}_", frame.prefix, node.id),
            args: Some(args),
            blame: Some(frame.blame.clone().unwrap_or((node.id, name))),
        };
        self.calls.push(path.clone());
        let mut outs = Vec::new();
        let mut result = Ok(());
        for output in function.nodes.iter().filter(|n| n.kind == nodes::FUNCTION_OUTPUT) {
            let pin = output.prop_text("name").unwrap_or_default().trim().to_owned();
            if pin.is_empty() || outs.iter().any(|o: &Out| o.pin == pin) {
                continue;
            }
            let value = match function.source_of(output.id, "value") {
                Some(source) => {
                    let source = source.clone();
                    self.eval_output(&inner, &source, (output.id, "value"))
                }
                None => self.error(&inner, output.id, Some("value"), format!("The output '{pin}' is not connected")),
            };
            match value {
                Ok((expr, _)) if procedural_node(&expr).is_some() => {
                    self.diag(&inner, output.id, Some("value"), Severity::Error, "A procedural texture cannot leave a material function: output its Color or Value instead");
                    result = Err(Reported);
                }
                Ok((expr, ty)) => outs.push(Out { pin, expr, ty }),
                Err(Reported) => result = Err(Reported),
            }
        }
        self.calls.pop();
        result?;
        if outs.is_empty() {
            return self.error(frame, node.id, None, format!("Material function '{path}' has no outputs"));
        }
        Ok(outs)
    }

    fn emit_function_input(&mut self, frame: &Frame<'_>, node: &Node) -> R<Vec<Out>> {
        let name = node.prop_text("name").unwrap_or_default().trim().to_owned();
        let ty = nodes::input_type_of(node.prop_text("type").unwrap_or("Float"));
        if let Some((expr, from)) = frame.args.as_ref().and_then(|args| args.get(&name)).cloned() {
            let expr = self.convert(frame, node.id, "out", &expr, from, ty)?;
            return Ok(vec![Out { pin: "out".to_owned(), expr, ty }]);
        }
        // No argument (or the function is being looked at on its own): the default.
        let expr = match function_input_default(node, ty) {
            Some(value) => value.wgsl().unwrap_or_default(),
            None => {
                let path = node.prop_text("texture").unwrap_or_default().to_owned();
                self.texture_slot(frame, node.id, None, &path)?
            }
        };
        Ok(vec![Out { pin: "out".to_owned(), expr, ty }])
    }

    /// The Color of the procedural texture `marker` computed at `uv` (its own
    /// point when `None`), for a node in `frame` that samples it.
    fn procedural_at(&mut self, frame: &Frame<'_>, consumer: NodeId, marker: &str, uv: Option<String>) -> R<String> {
        let Some(node) = procedural_node(marker).and_then(|id| frame.graph.node(id)) else {
            return self.error(frame, consumer, Some("texture"), "The procedural texture no longer exists");
        };
        let Some((def, emit)) = nodes::find(&node.kind).and_then(|def| def.custom.map(|emit| (def, emit))) else {
            return self.error(frame, consumer, Some("texture"), "Not a procedural texture");
        };
        let Some(uv) = uv else {
            // At its own point: the outputs already emitted.
            let outs = self.eval_node(frame, node.id)?;
            return match outs.iter().find(|out| out.pin == "color") {
                Some(color) => Ok(color.expr.clone()),
                None => self.error(frame, consumer, Some("texture"), "The procedural texture has no colour"),
            };
        };
        let saved = std::mem::replace(&mut self.uv_override, Some((node.id, uv)));
        let result = emit(&mut NodeCtx { em: self, frame, node, def });
        self.uv_override = saved;
        let outs = result?;
        match outs.into_iter().find(|out| out.pin == "color") {
            Some(color) => Ok(color.expr),
            None => self.error(frame, consumer, Some("texture"), "The procedural texture has no colour"),
        }
    }

    fn texture_slot(&mut self, frame: &Frame<'_>, node: NodeId, param: Option<&str>, path: &str) -> R<String> {
        let path = path.trim().replace('\\', "/");
        let existing = self.shared.textures.iter().find(|slot| match param {
            Some(name) => slot.param.as_deref() == Some(name),
            None => slot.param.is_none() && slot.path == path,
        });
        if let Some(slot) = existing {
            return Ok(format!("oxmat_tex{}", slot.slot));
        }
        let slot = self.shared.textures.len();
        if slot >= MAX_TEXTURES {
            return self.error(frame, node, None, format!("Too many textures: a material can use at most {MAX_TEXTURES}"));
        }
        self.shared.textures.push(TextureSlot { param: param.map(str::to_owned), path, slot });
        Ok(format!("oxmat_tex{slot}"))
    }
}

/// `true` for the types that can be in a `let` (not textures and samplers).
fn can_bind(ty: PinType) -> bool {
    !matches!(ty, PinType::Texture2d | PinType::Sampler)
}

/// The expression that reads a uniform slot in the given type.
fn slot_expr(slot: usize, ty: PinType) -> String {
    match ty {
        PinType::Float => format!("oxmat.v[{slot}].x"),
        PinType::Vec2 => format!("oxmat.v[{slot}].xy"),
        PinType::Vec3 => format!("oxmat.v[{slot}].xyz"),
        PinType::Bool => format!("(oxmat.v[{slot}].x > 0.5)"),
        _ => format!("oxmat.v[{slot}]"),
    }
}

fn sanitize(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

impl<'c, 'a, 'o, 'g> NodeCtx<'c, 'a, 'o, 'g> {
    pub fn node(&self) -> &Node {
        self.node
    }

    pub fn def(&self) -> &'static NodeDef {
        self.def
    }

    pub fn stage(&self) -> Stage {
        self.em.stage
    }

    pub fn error<T>(&mut self, message: impl Into<String>) -> R<T> {
        self.em.error(self.frame, self.node.id, None, message)
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.em.diag(self.frame, self.node.id, None, Severity::Warning, message);
    }

    /// The value of a property (the definition's default if missing).
    pub fn prop(&self, name: &str) -> Value {
        self.node
            .props
            .get(name)
            .cloned()
            .or_else(|| self.def.props.iter().find(|p| p.name == name).map(|p| p.default.clone()))
            .unwrap_or(Value::Float(0.0))
    }

    pub fn prop_text(&self, name: &str) -> String {
        self.prop(name).as_text().unwrap_or_default().to_owned()
    }

    pub fn has_input(&self, pin: &str) -> bool {
        self.def.inputs.iter().any(|p| p.name == pin)
    }

    pub fn is_connected(&self, pin: &str) -> bool {
        self.frame.graph.source_of(self.node.id, pin).is_some()
    }

    /// The Color of a procedural texture plugged into this node's Texture pin,
    /// computed at `uv` (at its own point when `None`).
    pub fn procedural_at(&mut self, marker: &str, uv: Option<String>) -> R<String> {
        self.em.procedural_at(self.frame, self.node.id, marker, uv)
    }

    /// Includes a support function in the generated code.
    pub fn helper(&mut self, name: &'static str) {
        self.em.shared.helpers.insert(name);
    }

    /// The expression of the tangent basis (matrix T, B, N in columns).
    pub fn tbn(&mut self) -> &'static str {
        self.helper(match self.em.stage {
            Stage::Fragment => "tbn_fs",
            Stage::Vertex => "tbn_vs",
        });
        "oxmat_tbn(in)"
    }

    /// A fresh name for the variables of this node (`tag` keeps it readable).
    pub fn unique(&mut self, tag: &str) -> String {
        self.em.temp += 1;
        format!("t{}{}_{}{tag}", self.frame.prefix, self.node.id, self.em.temp)
    }

    /// Adds a statement to the function being generated (indented by the caller).
    pub fn line(&mut self, line: impl Into<String>) {
        self.em.lines.push(line.into());
    }

    /// How many statements the function has: [`Self::take_lines`] takes those added after.
    pub fn mark(&self) -> usize {
        self.em.lines.len()
    }

    /// Takes back the statements added after `mark`, to put them elsewhere (in a loop).
    pub fn take_lines(&mut self, mark: usize) -> Vec<String> {
        self.em.lines.split_off(mark.min(self.em.lines.len()))
    }

    /// Puts an expression in a `let` and returns its name.
    pub fn bind(&mut self, ty: PinType, expr: &str) -> String {
        self.em.temp += 1;
        let name = format!("t{}{}_{}", self.frame.prefix, self.node.id, self.em.temp);
        self.em.lines.push(format!("    let {name}: {} = {expr};", ty.wgsl()));
        name
    }

    /// A value written in the graph: a literal, or (in the editor) a uniform
    /// slot, so changing it does not change the shader. `what` tells apart the
    /// values of the same node.
    pub fn value(&mut self, what: &str, value: &Value) -> String {
        let literal = value.wgsl().unwrap_or_default();
        let Some(ty) = value.pin_type().filter(|ty| ty.is_numeric()) else { return literal };
        // Inside a material function the values stay in the code.
        if self.em.shared.live_slots == 0 || !self.frame.prefix.is_empty() {
            return literal;
        }
        let name = format!("{INTERNAL_PREFIX}{}.{what}", self.node.id);
        let slot = match self.em.shared.params.iter().find(|slot| slot.name == name) {
            Some(slot) => slot.slot,
            None => {
                let internal = self.em.shared.params.iter().filter(|slot| slot.name.starts_with(INTERNAL_PREFIX)).count();
                let slot = self.em.shared.params.len();
                if internal >= self.em.shared.live_slots || slot >= MAX_PARAMS {
                    return literal;
                }
                self.em.shared.params.push(ParamSlot { name, ty, default: value.clone(), slot });
                slot
            }
        };
        slot_expr(slot, ty)
    }

    /// An input as it is: expression and type of what is connected, or the default.
    pub fn input(&mut self, pin: &str) -> R<(String, PinType)> {
        if pin == "uv"
            && let Some((node, uv)) = &self.em.uv_override
            && *node == self.node.id
        {
            return Ok((uv.clone(), PinType::Vec2));
        }
        if let Some(source) = self.frame.graph.source_of(self.node.id, pin) {
            let source = source.clone();
            return self.em.eval_output(self.frame, &source, (self.node.id, pin));
        }
        let Some(def) = self.def.inputs.iter().find(|p| p.name == pin) else {
            return self.em.error(self.frame, self.node.id, Some(pin), format!("The node has no input '{pin}'"));
        };
        if let Some(value) = self.node.inputs.get(pin).cloned()
            && value.wgsl().is_some()
            && let Some(ty) = value.pin_type()
        {
            return Ok((self.value(pin, &value), ty));
        }
        match &def.default {
            // Through `value` as the written ones: writing a value over the
            // default then changes a uniform, not the shader.
            PinDefault::Value(value) => match (value.wgsl(), value.pin_type()) {
                (Some(_), Some(ty)) => Ok((self.value(pin, &value.clone()), ty)),
                _ => self.em.error(self.frame, self.node.id, Some(pin), format!("Input '{}' has no usable default", def.label)),
            },
            PinDefault::Uv0 => Ok(("in.uv0".to_owned(), PinType::Vec2)),
            PinDefault::WorldPosition => Ok(("in.world_position".to_owned(), PinType::Vec3)),
            PinDefault::WorldNormal => Ok(("in.world_normal".to_owned(), PinType::Vec3)),
            PinDefault::Time => Ok(("in.time".to_owned(), PinType::Float)),
            PinDefault::Required | PinDefault::Optional => {
                self.em.error(self.frame, self.node.id, Some(pin), format!("Input '{}' must be connected", def.label))
            }
        }
    }

    /// An input converted to type `ty`.
    pub fn input_as(&mut self, pin: &str, ty: PinType) -> R<String> {
        let (expr, from) = self.input(pin)?;
        self.em.convert(self.frame, self.node.id, pin, &expr, from, ty)
    }

    /// A numeric input in its type (bools become scalars).
    pub fn input_numeric(&mut self, pin: &str) -> R<(String, PinType)> {
        let (expr, ty) = self.input(pin)?;
        match ty {
            PinType::Bool => Ok((self.em.convert(self.frame, self.node.id, pin, &expr, ty, PinType::Float)?, PinType::Float)),
            ty if ty.is_numeric() => Ok((expr, ty)),
            ty => self.em.error(self.frame, self.node.id, Some(pin), format!("Cannot connect {} to a numeric input", ty.label())),
        }
    }

    /// The listed dynamic inputs, all brought to the widest of their types.
    pub fn dynamic(&mut self, pins: &[&str]) -> R<(PinType, Vec<String>)> {
        let mut raw = Vec::with_capacity(pins.len());
        let mut failed = false;
        for pin in pins {
            match self.input_numeric(pin) {
                Ok(value) => raw.push(value),
                Err(Reported) => failed = true,
            }
        }
        if failed {
            return Err(Reported);
        }
        let ty = raw.iter().fold(PinType::Float, |widest, (_, ty)| PinType::widest(widest, *ty));
        let mut converted = Vec::with_capacity(raw.len());
        for (pin, (expr, from)) in pins.iter().zip(raw) {
            converted.push(self.em.convert(self.frame, self.node.id, pin, &expr, from, ty)?);
        }
        Ok((ty, converted))
    }

    /// A template node: the fixed inputs in their type, the dynamic ones at the
    /// widest, then the output expressions with the names substituted.
    fn emit_template(&mut self) -> R<Vec<Out>> {
        let def = self.def;
        for helper in def.helpers {
            self.helper(helper);
        }
        let dynamic: Vec<&str> = def.inputs.iter().filter(|p| p.kind == PinKind::Dynamic).map(|p| p.name.as_str()).collect();
        let mut failed = false;
        let mut values: Vec<(String, String)> = Vec::new();
        let mut ty = PinType::Float;
        match self.dynamic(&dynamic) {
            Ok((dynamic_ty, exprs)) => {
                ty = dynamic_ty;
                values.extend(dynamic.iter().map(|name| (*name).to_owned()).zip(exprs));
            }
            Err(Reported) => failed = true,
        }
        for pin in &def.inputs {
            let PinKind::Fixed(fixed) = pin.kind else { continue };
            match self.input_as(&pin.name, fixed) {
                Ok(expr) => values.push((pin.name.clone(), expr)),
                Err(Reported) => failed = true,
            }
        }
        if failed {
            return Err(Reported);
        }
        // An input used more than once in the expression is computed only once.
        Ok(def
            .outputs
            .iter()
            .map(|output| {
                let mut expr = output.expr.replace("{T}", ty.wgsl());
                for (name, value) in &values {
                    expr = expr.replace(&format!("{{{name}}}"), value);
                }
                let out_ty = match output.kind {
                    PinKind::Fixed(fixed) => fixed,
                    PinKind::Dynamic | PinKind::Any => ty,
                };
                Out { pin: output.name.clone(), expr, ty: out_ty }
            })
            .collect())
    }

    /// The expression of an exposed numeric parameter.
    pub fn param(&mut self, name: &str, ty: PinType, default: Value) -> R<String> {
        let name = name.trim();
        if name.is_empty() {
            return self.error("The parameter needs a name");
        }
        let default = default.coerce(ty).unwrap_or_else(|| Value::default_for(ty));
        let existing = self.em.shared.params.iter().find(|slot| slot.name == name).cloned();
        let slot = match existing {
            Some(slot) if slot.ty != ty => {
                return self.error(format!(
                    "Parameter '{name}' is already a {} elsewhere in the graph: give this one another name",
                    slot.ty.label()
                ));
            }
            Some(slot) => slot.slot,
            None => {
                if self.em.shared.textures.iter().any(|t| t.param.as_deref() == Some(name)) {
                    return self.error(format!("Parameter '{name}' is already a texture parameter: give this one another name"));
                }
                let slot = self.em.shared.params.len();
                if slot >= MAX_PARAMS {
                    return self.error(format!("Too many parameters: a material can expose at most {MAX_PARAMS}"));
                }
                self.em.shared.params.push(ParamSlot { name: name.to_owned(), ty, default, slot });
                slot
            }
        };
        Ok(slot_expr(slot, ty))
    }

    /// The value of a static switch: the instance's or the default.
    pub fn static_switch(&mut self, name: &str, default: bool) -> R<bool> {
        let name = name.trim();
        if name.is_empty() {
            return self.error("The parameter needs a name");
        }
        let value = self.em.shared.statics.get(name).copied().unwrap_or(default);
        self.em.shared.static_switches.insert(name.to_owned(), value);
        Ok(value)
    }

    /// The variable of a texture: an exposed parameter (`param`) or a fixed asset.
    pub fn texture(&mut self, param: Option<&str>, path: &str) -> R<String> {
        if let Some(name) = param {
            let name = name.trim();
            if name.is_empty() {
                return self.error("The parameter needs a name");
            }
            if self.em.shared.params.iter().any(|slot| slot.name == name) {
                return self.error(format!("Parameter '{name}' is already a numeric parameter: give this one another name"));
            }
            return self.em.texture_slot(self.frame, self.node.id, Some(name), path);
        }
        self.em.texture_slot(self.frame, self.node.id, None, path)
    }
}

// ---------------------------------------------------------------------------
// Compilation

const BODY_HEADER: &str = r#"// Surface data for the graph functions: the entry point fills it in.
struct OxIn {
    world_position: vec3<f32>,
    world_normal: vec3<f32>,
    world_tangent: vec4<f32>,
    uv0: vec2<f32>,
    uv1: vec2<f32>,
    vertex_color: vec4<f32>,
    frag_coord: vec4<f32>,
    screen_uv: vec2<f32>,
    camera_position: vec3<f32>,
    view_dir: vec3<f32>,
    pixel_depth: f32,
    scene_depth: f32,
    object_position: vec3<f32>,
    local_position: vec3<f32>,
    time: f32,
    // How much sharper (negative) the view wants its textures.
    mip_bias: f32,
    // How much of the Displacement is left at this distance from the camera, 0 to 1.
    relief: f32,
    world_from_local: mat4x4<f32>,
    view_from_world: mat4x4<f32>,
}

struct OxSurface {
    base_color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    specular: f32,
    emissive: vec3<f32>,
    // World-space normal, already normalized.
    normal: vec3<f32>,
    ambient_occlusion: f32,
    opacity: f32,
    opacity_mask: f32,
    transmission: f32,
    ior: f32,
    // Metres; 0: from the size of the mesh.
    thickness: f32,
    // Two-sided foliage light transmission (0 = off, up to 1).
    subsurface: f32,
}

struct OxParams {
    v: array<vec4<f32>, 128>,
}

@group(OXMAT_GROUP) @binding(110) var<uniform> oxmat: OxParams;
@group(OXMAT_GROUP) @binding(111) var oxmat_tex0: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(112) var oxmat_tex1: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(113) var oxmat_tex2: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(114) var oxmat_tex3: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(115) var oxmat_tex4: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(116) var oxmat_tex5: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(117) var oxmat_tex6: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(118) var oxmat_tex7: texture_2d<f32>;
@group(OXMAT_GROUP) @binding(120) var oxmat_sampler_repeat: sampler;
@group(OXMAT_GROUP) @binding(122) var oxmat_sampler_clamp: sampler;
"#;

/// Inputs of Material Output that the settings of the material cancel, or that
/// hide one another: the picture does not say why nothing happens.
fn inputs_without_effect(graph: &MaterialGraph, output: &Node) -> Vec<(&'static str, &'static str)> {
    let connected = |pin: &str| graph.source_of(output.id, pin).is_some();
    let value = |pin: &str| output.inputs.get(pin).and_then(Value::as_f32);
    let blend = graph.settings.blend;
    let mut found = Vec::new();
    let see_through = matches!(blend, BlendMode::Translucent | BlendMode::Additive);
    if !see_through && (connected("opacity") || value("opacity").is_some_and(|value| value < 1.0)) {
        found.push(("opacity", "Opacity does nothing here: set Blend Mode to Translucent or Additive, or use Transmission for glass"));
    }
    if blend != BlendMode::Masked && (connected("opacity_mask") || value("opacity_mask").is_some_and(|value| value < 1.0)) {
        found.push(("opacity_mask", "Opacity Mask does nothing here: set Blend Mode to Masked"));
    }
    // Only what is known without running the graph: a connected roughness can be anything.
    let transmits = connected("transmission") || value("transmission").is_some_and(|value| value > 0.0);
    if transmits && !connected("roughness") && value("roughness").unwrap_or(0.5) > 0.3 {
        found.push(("roughness", "With this Roughness what is behind the glass is too blurred to see: below 0.1 for clear glass, up to 0.3 for frosted"));
    }
    found
}

/// Compiles a material graph. With errors it returns the diagnostics
/// (errors and warnings), each on the node that causes it.
pub fn compile(graph: &MaterialGraph, lib: &dyn FunctionLibrary, options: &CompileOptions) -> Result<Compiled, Vec<Diagnostic>> {
    let mut shared = Shared {
        statics: &options.static_overrides,
        // The exposed parameters of the graph take precedence over the live values.
        live_slots: if options.live_values { LIVE_SLOTS.saturating_sub(graph.parameters().len()) } else { 0 },
        params: Vec::new(),
        textures: Vec::new(),
        static_switches: BTreeMap::new(),
        helpers: BTreeSet::new(),
        diagnostics: Vec::new(),
        functions: HashMap::new(),
    };
    let frame = Frame { graph, prefix: String::new(), args: None, blame: None };
    let output = graph.output_node();
    let mut settings = graph.settings.clone();
    let mut pin_types = BTreeMap::new();
    let mut failed = false;

    if output.is_none() && options.previews.is_empty() {
        shared.push(Diagnostic { node: None, pin: None, severity: Severity::Error, message: "The graph has no Material Output node".to_owned() });
        failed = true;
    }
    if graph.nodes.iter().filter(|n| n.kind == nodes::MATERIAL_OUTPUT).count() > 1 {
        for node in graph.nodes.iter().filter(|n| n.kind == nodes::MATERIAL_OUTPUT).skip(1) {
            shared.push(Diagnostic {
                node: Some(node.id),
                pin: None,
                severity: Severity::Error,
                message: "A material has a single Material Output: delete this one".to_owned(),
            });
        }
        failed = true;
    }
    let output_def = nodes::find(nodes::MATERIAL_OUTPUT).expect("in the library");
    // In the editor the PBR pins always read their (live) value, so writing
    // one the first time does not change the shader. Normal, World
    // Position Offset and Displacement change the code around them: they stay
    // out until used, and so does Base Color of an unlit material, which hides Emissive.
    let live_pin = |pin: &str| {
        options.live_values
            && !matches!(pin, "normal" | "world_position_offset" | "displacement")
            && !(pin == "base_color" && graph.settings.shading == ShadingModel::Unlit)
    };
    let connected =
        |pin: &str| output.is_some_and(|o| live_pin(pin) || graph.source_of(o.id, pin).is_some() || o.inputs.contains_key(pin));

    // ----- surface (fragment)
    let mut surface_lines = Vec::new();
    let mut surface = BTreeMap::new();
    let mut uses_normal = false;
    if !options.previews.is_empty() {
        let slot = shared.params.len();
        shared.params.push(ParamSlot { name: CELL_PARAM.to_owned(), ty: PinType::Float, default: Value::Float(0.), slot });
    }
    {
        let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
        if !options.previews.is_empty() {
            settings = MaterialSettings { blend: BlendMode::Opaque, shading: ShadingModel::Unlit, two_sided: true, ..settings };
            em.lines.push("    var oxmat_cell = vec3<f32>(0.0);".to_owned());
            for (cell, pin) in options.previews.iter().enumerate() {
                let before = em.shared.diagnostics.len();
                let Ok((expr, ty)) = em.eval_output(&frame, pin, (pin.node, &pin.pin)) else {
                    // A node with an error has a black thumbnail: the others are visible.
                    em.shared.diagnostics.truncate(before);
                    continue;
                };
                let color = match ty {
                    PinType::Float => format!("vec3<f32>({expr})"),
                    PinType::Bool => format!("vec3<f32>(select(0.0, 1.0, {expr}))"),
                    PinType::Vec2 => format!("vec3<f32>({expr}, 0.0)"),
                    PinType::Vec3 => expr,
                    PinType::Vec4 | PinType::Color => format!("({expr}).rgb"),
                    PinType::Texture2d if procedural_node(&expr).is_some() => match em.procedural_at(&frame, pin.node, &expr, None) {
                        Ok(color) => format!("({color}).rgb"),
                        Err(Reported) => {
                            em.shared.diagnostics.truncate(before);
                            continue;
                        }
                    },
                    PinType::Texture2d => format!("textureSampleBias({expr}, oxmat_sampler_repeat, in.uv0, in.mip_bias).rgb"),
                    PinType::Sampler => "vec3<f32>(0.0)".to_owned(),
                };
                em.lines.push(format!("    if u32(oxmat.v[0].x + 0.5) == {cell}u {{ oxmat_cell = {color}; }}"));
            }
            surface.insert("emissive", "oxmat_cell".to_owned());
            surface.insert("base_color", "vec3<f32>(0.0)".to_owned());
        } else if let Some(output) = output {
            let mut ctx = NodeCtx { em: &mut em, frame: &frame, node: output, def: output_def };
            for pin in &output_def.inputs {
                let PinKind::Fixed(ty) = pin.kind else { continue };
                if nodes::VERTEX_PINS.contains(&pin.name.as_str()) || !connected(&pin.name) {
                    continue;
                }
                match ctx.input_as(&pin.name, ty) {
                    Ok(expr) => {
                        surface.insert(pin.name.as_str(), expr);
                    }
                    Err(Reported) => failed = true,
                }
            }
            if let Some(normal) = surface.get("normal").cloned() {
                uses_normal = true;
                let tbn = ctx.tbn();
                surface.insert("normal", format!("normalize({tbn} * {normal})"));
            }
        }
        surface_lines.append(&mut em.lines);
        pin_types.append(&mut em.types);
    }
    // Without light and without Base Color connected only Emissive is seen.
    if settings.shading == ShadingModel::Unlit && !surface.contains_key("base_color") {
        surface.insert("base_color", "vec3<f32>(0.0)".to_owned());
    }

    // ----- what goes in the virtual texture of the ground
    let mut page_lines = Vec::new();
    let mut page = BTreeMap::new();
    let mut page_nodes = graph.nodes.iter().filter(|n| n.kind == nodes::VIRTUAL_TEXTURE_OUTPUT);
    let page_node = page_nodes.next().filter(|_| options.previews.is_empty());
    for node in page_nodes {
        shared.push(Diagnostic {
            node: Some(node.id),
            pin: None,
            severity: Severity::Error,
            message: "A material has a single Runtime Virtual Texture Output: delete this one".to_owned(),
        });
        failed = true;
    }
    if let Some(node) = page_node {
        let def = nodes::find(nodes::VIRTUAL_TEXTURE_OUTPUT).expect("in the library");
        let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
        let mut ctx = NodeCtx { em: &mut em, frame: &frame, node, def };
        for pin in &def.inputs {
            let PinKind::Fixed(ty) = pin.kind else { continue };
            match ctx.input_as(&pin.name, ty) {
                Ok(expr) => {
                    page.insert(pin.name.as_str(), expr);
                }
                Err(Reported) => failed = true,
            }
        }
        if let Some(normal) = page.get("normal").cloned() {
            let tbn = ctx.tbn();
            page.insert("normal", format!("normalize({tbn} * {normal})"));
        }
        page_lines.append(&mut em.lines);
        for (key, ty) in std::mem::take(&mut em.types) {
            pin_types.entry(key).or_insert(ty);
        }
    }

    // ----- opacity only (depth prepass and shadows)
    let mut opacity_lines = Vec::new();
    let mut opacity_expr = "1.0".to_owned();
    if options.previews.is_empty()
        && let Some(output) = output
    {
        let pin = match settings.blend {
            BlendMode::Masked => Some("opacity_mask"),
            BlendMode::Translucent | BlendMode::Additive => Some("opacity"),
            BlendMode::Opaque => None,
        };
        if let Some(pin) = pin.filter(|pin| connected(pin)) {
            let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
            let mut ctx = NodeCtx { em: &mut em, frame: &frame, node: output, def: output_def };
            match ctx.input_as(pin, PinType::Float) {
                Ok(expr) => opacity_expr = expr,
                Err(Reported) => failed = true,
            }
            opacity_lines.append(&mut em.lines);
        }
    }

    // ----- World Position Offset and Displacement (vertex)
    let mut wpo_lines = Vec::new();
    let mut wpo_expr = "vec3<f32>(0.0)".to_owned();
    let uses_offset = options.previews.is_empty() && connected("world_position_offset");
    let uses_displacement = options.previews.is_empty() && connected("displacement");
    let uses_wpo = uses_offset || uses_displacement;
    if uses_wpo && let Some(output) = output {
        let mut em = Emitter::new(lib, Stage::Vertex, &mut shared);
        let mut ctx = NodeCtx { em: &mut em, frame: &frame, node: output, def: output_def };
        let mut parts = Vec::new();
        if uses_offset {
            match ctx.input_as("world_position_offset", PinType::Vec3) {
                Ok(expr) => parts.push(expr),
                Err(Reported) => failed = true,
            }
        }
        if uses_displacement {
            match ctx.input_as("displacement", PinType::Float) {
                Ok(height) => {
                    let (magnitude, center) = displacement_values(&mut ctx, &settings);
                    parts.push(format!("(in.world_normal * ((saturate({height}) - {center}) * {magnitude} * in.relief))"));
                }
                Err(Reported) => failed = true,
            }
        }
        if !parts.is_empty() {
            wpo_expr = parts.join(" + ");
        }
        wpo_lines.append(&mut em.lines);
        for (key, ty) in std::mem::take(&mut em.types) {
            pin_types.entry(key).or_insert(ty);
        }
    }

    // ----- Displacement in the fragment: the height again, per pixel, to bend the normal
    let mut height_lines = Vec::new();
    let mut height_expr = "0.0".to_owned();
    let mut displacement = ("0.0".to_owned(), "0.0".to_owned());
    let mut displacement_distance = "0.0".to_owned();
    if uses_displacement && let Some(output) = output {
        let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
        let mut ctx = NodeCtx { em: &mut em, frame: &frame, node: output, def: output_def };
        match ctx.input_as("displacement", PinType::Float) {
            Ok(height) => height_expr = height,
            Err(Reported) => failed = true,
        }
        displacement = displacement_values(&mut ctx, &settings);
        displacement_distance = ctx.value("displacement_distance", &Value::Float(settings.displacement_distance.max(0.0)));
        ctx.helper("local_direction");
        height_lines.append(&mut em.lines);
    }

    if settings.weather == WeatherResponse::Automatic
        && options.previews.is_empty()
        && let Some(node) = graph.nodes.iter().find(|n| nodes::changes_with_weather(&n.kind) && graph.links.iter().any(|l| l.from.node == n.id))
    {
        shared.push(Diagnostic {
            node: Some(node.id),
            pin: None,
            severity: Severity::Warning,
            message: "The material's Weather is Automatic: rain and snow are applied again on top of this node. Set Weather to Custom".to_owned(),
        });
    }

    if failed || shared.diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(shared.diagnostics);
    }

    // ----- assembly
    let field = |name: &str, default: &str| surface.get(name).cloned().unwrap_or_else(|| default.to_owned());
    // The two versions of the tangent basis have the same name: if both are
    // needed (fragment and vertex) the vertex one takes a suffix.
    let both_tbn = shared.helpers.contains("tbn_fs") && shared.helpers.contains("tbn_vs");
    let mut helpers = wgsl_lib::collect(shared.helpers.iter().copied().filter(|name| !(both_tbn && *name == "tbn_vs")));
    if both_tbn {
        let vs = wgsl_lib::find("tbn_vs").expect("in the library").source.replace("oxmat_tbn", "oxmat_tbn_vs");
        helpers.push_str(vs.trim_matches('\n'));
        helpers.push_str("\n\n");
        for line in &mut wpo_lines {
            *line = line.replace("oxmat_tbn(in)", "oxmat_tbn_vs(in)");
        }
        wpo_expr = wpo_expr.replace("oxmat_tbn(in)", "oxmat_tbn_vs(in)");
    }

    let mut body = String::from(BODY_HEADER);
    body.push('\n');
    body.push_str(&helpers);
    if uses_displacement {
        body.push_str(&format!("// Displacement: how far it goes, in metres. 0: as far as the quality level says.\n{} {{\n    return {displacement_distance};\n}}\n\n", crate::wesl::RELIEF_DISTANCE));
        body.push_str(&displacement_functions(&height_lines, &height_expr, &displacement.0, &displacement.1));
        body.push_str("fn oxmat_surface(in: OxIn) -> OxSurface {\n    return oxmat_surface_at(oxmat_displaced(in));\n}\n\n");
        body.push_str("fn oxmat_surface_at(in: OxIn) -> OxSurface {\n");
    } else {
        body.push_str("fn oxmat_surface(in: OxIn) -> OxSurface {\n");
    }
    for line in &surface_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str("    var surface: OxSurface;\n");
    let uses_transmission = options.previews.is_empty()
        && output.is_some_and(|out| {
            graph.source_of(out.id, "transmission").is_some()
                || out.inputs.get("transmission").and_then(Value::as_f32).is_some_and(|v| v > 0.001)
        });
    let uses_subsurface = options.previews.is_empty()
        && output.is_some_and(|out| {
            graph.source_of(out.id, "subsurface").is_some()
                || out.inputs.get("subsurface").and_then(Value::as_f32).is_some_and(|v| v > 0.001)
        });
    const FIELDS: [(&str, &str); 13] = [
        ("base_color", "vec3<f32>(0.8)"),
        ("metallic", "0.0"),
        ("roughness", "0.5"),
        ("specular", "0.5"),
        ("emissive", "vec3<f32>(0.0)"),
        ("normal", "in.world_normal"),
        ("ambient_occlusion", "1.0"),
        ("opacity", "1.0"),
        ("opacity_mask", "1.0"),
        ("transmission", "0.0"),
        ("ior", "1.5"),
        ("thickness", "0.0"),
        ("subsurface", "0.0"),
    ];
    for (name, default) in FIELDS {
        body.push_str(&format!("    surface.{name} = {};\n", field(name, default)));
    }
    body.push_str("    return surface;\n}\n\n");
    if page_node.is_some() {
        body.push_str("// What goes in the virtual texture of the ground.\n");
        body.push_str("fn oxmat_page_surface(in: OxIn) -> OxSurface {\n");
        for line in &page_lines {
            body.push_str(line);
            body.push('\n');
        }
        body.push_str("    var surface: OxSurface;\n");
        for (name, default) in FIELDS {
            body.push_str(&format!("    surface.{name} = {};\n", page.get(name).map_or(default, String::as_str)));
        }
        body.push_str("    return surface;\n}\n\n");
    }
    body.push_str("// Only the opacity (or the mask): for the depth prepass and shadows.\n");
    body.push_str("fn oxmat_opacity(in: OxIn) -> f32 {\n");
    for line in &opacity_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str(&format!("    return {opacity_expr};\n}}\n\n"));
    body.push_str("// World Position Offset plus Displacement, in the vertex shader.\n");
    body.push_str("fn oxmat_wpo(in: OxIn) -> vec3<f32> {\n");
    for line in &wpo_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str(&format!("    return {wpo_expr};\n}}\n"));

    let uses_weather = shared.helpers.contains("weather");
    let uses_ground = shared.helpers.contains("ground");
    let wesl = crate::wesl::module(&body, &settings, uses_wpo, uses_ground, uses_transmission, false);
    let hash = fnv1a(wesl.as_bytes());
    Ok(Compiled {
        wesl,
        body,
        params: shared.params,
        textures: shared.textures,
        static_switches: shared.static_switches,
        settings,
        uses_wpo,
        uses_offset,
        uses_displacement,
        uses_normal,
        uses_transmission,
        uses_subsurface,
        uses_weather,
        uses_ground,
        page_output: page_node.is_some(),
        hash,
        warnings: shared.diagnostics,
        pin_types,
    })
}

/// Magnitude and Center of Displacement, as values of the Material Output: in
/// the editor they live in the uniform, so dragging them does not recompile.
fn displacement_values(ctx: &mut NodeCtx<'_, '_, '_, '_>, settings: &MaterialSettings) -> (String, String) {
    let magnitude = ctx.value("displacement_magnitude", &Value::Float(settings.displacement_magnitude));
    let center = ctx.value("displacement_center", &Value::Float(settings.displacement_center.clamp(0.0, 1.0)));
    (magnitude, center)
}

/// The fragment side of Displacement. `oxmat_height` is the Displacement pin
/// evaluated per pixel; `oxmat_displaced` gives the surface the normal of the
/// displaced mesh: the height is read at the pixel and one pixel to the right
/// and below (the 3 taps of the usual high-quality bump, so no 2×2 blocks), and
/// Mikkelsen's surface gradient tilts the mesh normal by its slope. The
/// position the fragment receives is already displaced: a height that depends
/// on the position is read where the vertex read it, back along the normal.
fn displacement_functions(lines: &[String], height: &str, magnitude: &str, center: &str) -> String {
    let mut out = String::from("// Displacement: the height per pixel.\nfn oxmat_height(in: OxIn) -> f32 {\n");
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("    return saturate({height});\n}}\n\n"));
    let positional = lines.iter().map(String::as_str).chain([height]).any(|code| code.contains("in.world_position") || code.contains("in.local_position"));
    out.push_str("// Displacement: the normal of the displaced surface.\nfn oxmat_displaced(in: OxIn) -> OxIn {\n");
    out.push_str(&format!("    let reach = {magnitude};\n    let center = {center};\n"));
    out.push_str("    let n = normalize(in.world_normal);\n    var o = in;\n");
    if positional {
        out.push_str(
            "    let back = n * ((oxmat_height(in) - center) * reach * in.relief);\n\
             \x20   o.world_position = in.world_position - back;\n\
             \x20   o.local_position = in.local_position - oxmat_local_direction(in.world_from_local, back);\n",
        );
    }
    out.push_str(
        "    let dpx = dpdx(o.world_position);\n\
         \x20   let dpy = dpdy(o.world_position);\n\
         \x20   var ox = o;\n\
         \x20   ox.world_position = o.world_position + dpx;\n\
         \x20   ox.local_position = o.local_position + dpdx(o.local_position);\n\
         \x20   ox.uv0 = o.uv0 + dpdx(o.uv0);\n\
         \x20   ox.uv1 = o.uv1 + dpdx(o.uv1);\n\
         \x20   ox.vertex_color = o.vertex_color + dpdx(o.vertex_color);\n\
         \x20   ox.screen_uv = o.screen_uv + dpdx(o.screen_uv);\n\
         \x20   ox.frag_coord = o.frag_coord + vec4<f32>(1.0, 0.0, 0.0, 0.0);\n\
         \x20   var oy = o;\n\
         \x20   oy.world_position = o.world_position + dpy;\n\
         \x20   oy.local_position = o.local_position + dpdy(o.local_position);\n\
         \x20   oy.uv0 = o.uv0 + dpdy(o.uv0);\n\
         \x20   oy.uv1 = o.uv1 + dpdy(o.uv1);\n\
         \x20   oy.vertex_color = o.vertex_color + dpdy(o.vertex_color);\n\
         \x20   oy.screen_uv = o.screen_uv + dpdy(o.screen_uv);\n\
         \x20   oy.frag_coord = o.frag_coord + vec4<f32>(0.0, 1.0, 0.0, 0.0);\n\
         \x20   let h0 = oxmat_height(o) * reach;\n\
         \x20   let hx = oxmat_height(ox) * reach - h0;\n\
         \x20   let hy = oxmat_height(oy) * reach - h0;\n\
         \x20   let r1 = cross(dpy, n);\n\
         \x20   let r2 = cross(n, dpx);\n\
         \x20   let det = dot(dpx, r1);\n\
         \x20   let tilted = abs(det) * n - sign(det) * (hx * r1 + hy * r2);\n\
         \x20   var shaded = in;\n\
         \x20   shaded.world_normal = select(n, normalize(tilted), dot(tilted, tilted) > 1e-24);\n\
         \x20   return shaded;\n}\n\n",
    );
    out
}

/// Checks the whole graph, even the nodes not connected to the output: cycles,
/// incompatible types, required pins, orphan links, conflicting
/// parameters. It applies to materials and functions.
pub fn validate(graph: &MaterialGraph, lib: &dyn FunctionLibrary) -> Validation {
    let statics = BTreeMap::new();
    let mut shared = Shared {
        statics: &statics,
        live_slots: 0,
        params: Vec::new(),
        textures: Vec::new(),
        static_switches: BTreeMap::new(),
        helpers: BTreeSet::new(),
        diagnostics: Vec::new(),
        functions: HashMap::new(),
    };
    let frame = Frame { graph, prefix: String::new(), args: None, blame: None };
    let error = |shared: &mut Shared<'_>, node: Option<NodeId>, pin: Option<&str>, message: String| {
        shared.push(Diagnostic { node, pin: pin.map(str::to_owned), severity: Severity::Error, message });
    };

    // Structure: orphan or duplicate links.
    for (index, link) in graph.links.iter().enumerate() {
        let Some(target) = graph.node(link.to.node) else {
            error(&mut shared, None, None, format!("A link goes to node {}, which does not exist", link.to.node));
            continue;
        };
        if graph.node(link.from.node).is_none() {
            error(&mut shared, Some(target.id), Some(&link.to.pin), "The link comes from a node that no longer exists".to_owned());
            continue;
        }
        if link.from.node == link.to.node {
            error(&mut shared, Some(target.id), Some(&link.to.pin), "A node cannot be connected to itself".to_owned());
        }
        if graph.links[..index].iter().any(|other| other.to == link.to) {
            error(&mut shared, Some(target.id), Some(&link.to.pin), format!("Input '{}' has more than one link", link.to.pin));
        }
        let pins = node_pins(target, lib);
        if nodes::find(&target.kind).is_some() && target.kind != nodes::FUNCTION_CALL && !pins.inputs.iter().any(|p| p.name == link.to.pin) {
            error(&mut shared, Some(target.id), Some(&link.to.pin), format!("The node has no input '{}'", link.to.pin));
        }
    }
    match graph.kind {
        GraphKind::Material => {
            let outputs: Vec<&Node> = graph.nodes.iter().filter(|n| n.kind == nodes::MATERIAL_OUTPUT).collect();
            if outputs.is_empty() {
                error(&mut shared, None, None, "The graph has no Material Output node".to_owned());
            }
            for extra in outputs.iter().skip(1) {
                error(&mut shared, Some(extra.id), None, "A material has a single Material Output: delete this one".to_owned());
            }
            for node in graph.nodes.iter().filter(|n| n.kind == nodes::FUNCTION_INPUT || n.kind == nodes::FUNCTION_OUTPUT) {
                error(&mut shared, Some(node.id), None, "Function inputs and outputs belong in a material function (.oxmatfn)".to_owned());
            }
            for output in &outputs {
                for (pin, message) in inputs_without_effect(graph, output) {
                    shared.push(Diagnostic { node: Some(output.id), pin: Some(pin.to_owned()), severity: Severity::Warning, message: message.to_owned() });
                }
            }
            // A normal map read as a color: the lighting comes out tilted.
            for output in &outputs {
                let straight = graph.source_of(output.id, "normal").and_then(|from| graph.node(from.node)).is_some_and(|from| matches!(from.kind.as_str(), "texture_sample" | "triplanar"));
                if straight {
                    shared.push(Diagnostic {
                        node: Some(output.id),
                        pin: Some("normal".to_owned()),
                        severity: Severity::Warning,
                        message: "A texture goes straight into Normal: put a Normal Map node between them, or the light comes out wrong".to_owned(),
                    });
                }
            }
        }
        GraphKind::Function => {
            if !graph.nodes.iter().any(|n| n.kind == nodes::FUNCTION_OUTPUT) {
                error(&mut shared, None, None, "The function has no Function Output node".to_owned());
            }
            for node in graph.nodes.iter().filter(|n| n.kind == nodes::MATERIAL_OUTPUT) {
                error(&mut shared, Some(node.id), None, "Material Output belongs in a material (.oxmat), not in a function".to_owned());
            }
            for kind in [nodes::FUNCTION_INPUT, nodes::FUNCTION_OUTPUT] {
                let mut seen: Vec<&str> = Vec::new();
                for node in graph.nodes.iter().filter(|n| n.kind == kind) {
                    let name = node.prop_text("name").unwrap_or_default().trim();
                    if name.is_empty() {
                        error(&mut shared, Some(node.id), None, "Give the pin a name".to_owned());
                    } else if seen.contains(&name) {
                        error(&mut shared, Some(node.id), None, format!("Another pin of the function is already called '{name}'"));
                    } else {
                        seen.push(name);
                    }
                }
            }
        }
    }

    // Every node is evaluated in the fragment: types, required pins, cycles.
    let mut pin_types = BTreeMap::new();
    {
        let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
        for node in &graph.nodes {
            let _ = em.eval_node(&frame, node.id);
        }
        pin_types.append(&mut em.types);
    }
    // World Position Offset and Displacement are evaluated in the vertex: there some nodes are not valid.
    if let Some(output) = graph.output_node() {
        let def = nodes::find(nodes::MATERIAL_OUTPUT).expect("in the library");
        let mut em = Emitter::new(lib, Stage::Vertex, &mut shared);
        for (pin, ty) in [("world_position_offset", PinType::Vec3), ("displacement", PinType::Float)] {
            if graph.source_of(output.id, pin).is_some() {
                let _ = NodeCtx { em: &mut em, frame: &frame, node: output, def }.input_as(pin, ty);
            }
        }
    }
    let mut diagnostics = shared.diagnostics;
    diagnostics.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.node.cmp(&b.node)));
    Validation { diagnostics, pin_types }
}
