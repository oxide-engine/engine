//! Dal grafo al WGSL.
//!
//! La valutazione parte dai pin di Material Output e risale i collegamenti:
//! un nodo si emette solo se qualcuno ne chiede un'uscita (il codice morto
//! non entra nello shader) e una volta sola per stadio. Ogni uscita diventa
//! un `let`; le funzioni di materiale si espandono sul posto.
//!
//! Il risultato ([`Compiled`]) ha due forme dello stesso codice:
//! - `body`: WGSL puro (strutture, binding, helper e le tre funzioni
//!   `oxmat_surface`, `oxmat_opacity`, `oxmat_wpo`), che naga valida da solo;
//! - `wesl`: il modulo per Bevy, cioè `body` più gli entry point che lo
//!   agganciano alle passate di `StandardMaterial` ([`super::wesl`]).
//!
//! La validazione ([`validate`]) usa lo stesso emettitore su tutti i nodi,
//! anche quelli non collegati all'uscita, e ne raccoglie gli errori per nodo.

use super::graph::{BlendMode, GraphKind, MaterialGraph, MaterialSettings, Node, NodeId, PinRef, ShadingModel, fnv1a};
use super::nodes::{self, NodeDef, PinDef, PinDefault, PinKind};
use super::types::{PinType, Value, convert_expr};
use super::wgsl_lib;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// Parametri numerici al più (uno slot `vec4` ciascuno nell'uniform).
pub const MAX_PARAMS: usize = 64;
/// Texture al più per materiale.
pub const MAX_TEXTURES: usize = 8;

/// Un errore già scritto fra le diagnostiche: chi lo riceve non lo ripete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reported;
pub type R<T> = Result<T, Reported>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Fragment,
    /// World Position Offset: niente derivate né dati dello schermo.
    Vertex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

/// Un problema del grafo, sul nodo (e sul pin) che lo causa.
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

/// Da dove arrivano le funzioni di materiale (`.oxmatfn`) chiamate dal grafo.
pub trait FunctionLibrary {
    /// Il grafo della funzione al percorso `path` del Content.
    fn function(&self, path: &str) -> Option<MaterialGraph>;
}

/// Nessuna funzione disponibile.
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

/// L'uscita di un nodo: pin, espressione WGSL, tipo.
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub pin: String,
    pub expr: String,
    pub ty: PinType,
}

/// Un parametro numerico nell'uniform del materiale (`oxmat.v[slot]`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSlot {
    pub name: String,
    pub ty: PinType,
    pub default: Value,
    pub slot: usize,
}

/// Una texture del materiale (`oxmat_tex{slot}`).
#[derive(Clone, Debug, PartialEq)]
pub struct TextureSlot {
    /// Il nome del parametro, se la texture è esposta.
    pub param: Option<String>,
    /// Percorso nel Content (vuoto = bianca).
    pub path: String,
    pub slot: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    /// Valori degli switch statici (dalle istanze); gli altri usano il default.
    pub static_overrides: BTreeMap<String, bool>,
    /// Miniature dei nodi: le uscite da mostrare come colore di un materiale
    /// senza luce. Uno shader solo per tutte: quale, lo dice il parametro [`CELL_PARAM`].
    pub previews: Vec<PinRef>,
    /// Per l'editor: i valori scritti nel grafo (costanti, ingressi non
    /// collegati) vanno nell'uniform invece che nel codice. Trascinando un
    /// colore cambia solo l'uniform: lo shader resta lo stesso. Il gioco
    /// distribuito li tiene nel codice, dove il compilatore li semplifica.
    pub live_values: bool,
}

/// I parametri interni (valori dal vivo) hanno un nome che comincia così: non
/// sono esposti e non compaiono fra quelli del materiale.
pub const INTERNAL_PREFIX: char = '@';
/// Il parametro interno che sceglie quale delle [`CompileOptions::previews`] mostrare.
pub const CELL_PARAM: &str = "@cell";
/// Quanti slot dell'uniform al più possono occupare i valori dal vivo, insieme
/// ai parametri: gli altri restano per chi viene dopo.
const LIVE_SLOTS: usize = 56;

/// Uno shader generato da un grafo.
#[derive(Clone, Debug)]
pub struct Compiled {
    /// Il modulo WESL per Bevy.
    pub wesl: String,
    /// Il WGSL puro (senza gli entry point di Bevy).
    pub body: String,
    pub params: Vec<ParamSlot>,
    pub textures: Vec<TextureSlot>,
    /// Gli switch statici incontrati e il valore usato.
    pub static_switches: BTreeMap<String, bool>,
    pub settings: MaterialSettings,
    /// World Position Offset è collegato: serve il vertex shader del grafo.
    pub uses_wpo: bool,
    /// Normal è collegato.
    pub uses_normal: bool,
    /// Hash del WESL: due grafi con lo stesso hash usano la stessa pipeline.
    pub hash: u64,
    pub warnings: Vec<Diagnostic>,
    /// Il tipo di ogni uscita valutata (per l'editor).
    pub pin_types: BTreeMap<(NodeId, String), PinType>,
}

impl Compiled {
    /// Un modulo WGSL completo per naga: `body` più entry point di prova che
    /// chiamano le tre funzioni del grafo. Non serve a Bevy: serve ai test e
    /// a trovare gli errori senza un gioco aperto.
    pub fn validation_wgsl(&self) -> String {
        format!(
            "{}\n\
             @fragment\n\
             fn oxmat_check_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {{\n\
             \x20   var in: OxIn;\n\
             \x20   in.frag_coord = position;\n\
             \x20   in.world_normal = vec3<f32>(0.0, 0.0, 1.0);\n\
             \x20   let surface = oxmat_surface(in);\n\
             \x20   return vec4<f32>(surface.base_color + surface.emissive + surface.normal, surface.opacity * oxmat_opacity(in));\n\
             }}\n\n\
             @vertex\n\
             fn oxmat_check_vertex(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {{\n\
             \x20   var in: OxIn;\n\
             \x20   in.world_position = position;\n\
             \x20   in.world_normal = vec3<f32>(0.0, 0.0, 1.0);\n\
             \x20   return vec4<f32>(position + oxmat_wpo(in), 1.0);\n\
             }}\n",
            self.body.replace("@group(OXMAT_GROUP)", "@group(3)")
        )
    }
}

impl Compiled {
    /// Le funzioni del grafo come layer di un materiale che ne mescola diversi
    /// (il terreno): ogni nome prende il prefisso `prefix`, i parametri si
    /// leggono da `params` (un'espressione di tipo `OxParams`), le texture dalle
    /// variabili `textures` (una per slot). [`layer_types`] va incluso una volta.
    pub fn layer_wgsl(&self, prefix: &str, params: &str, textures: &[String]) -> String {
        let body = self.body.strip_prefix(BODY_HEADER).unwrap_or(&self.body);
        let mut out = String::with_capacity(body.len() + body.len() / 8);
        let mut rest = body;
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

/// I tipi usati da [`Compiled::layer_wgsl`], senza i binding.
pub fn layer_types() -> &'static str {
    BODY_HEADER.split("@group").next().unwrap_or_default()
}

/// Il risultato della validazione: i problemi e il tipo dei pin d'uscita.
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

/// I pin di un nodo come li vede l'editor. Quelli di una chiamata a funzione
/// vengono dal grafo della funzione.
#[derive(Clone, Debug, Default)]
pub struct NodePins {
    pub inputs: Vec<PinDef>,
    /// Nome, etichetta e tipo dichiarato delle uscite.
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

/// I pin che una funzione offre a chi la chiama.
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
// Emettitore

struct Shared<'o> {
    statics: &'o BTreeMap<String, bool>,
    /// Slot dell'uniform concessi ai valori dal vivo (0 = nel codice).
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

/// Dove si sta valutando: il grafo del materiale o una funzione chiamata.
struct Frame<'g> {
    graph: &'g MaterialGraph,
    /// Prefisso dei nomi dei `let` (vuoto nel grafo principale).
    prefix: String,
    /// Gli argomenti della chiamata (`None` nel grafo principale).
    args: Option<HashMap<String, (String, PinType)>>,
    /// Il nodo del grafo principale a cui attribuire gli errori di una funzione.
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
}

/// Quello che l'emettitore di un nodo può chiedere.
pub struct NodeCtx<'c, 'a, 'o, 'g> {
    em: &'c mut Emitter<'a, 'o>,
    frame: &'c Frame<'g>,
    node: &'c Node,
    def: &'static NodeDef,
}

impl<'a, 'o> Emitter<'a, 'o> {
    fn new(lib: &'a dyn FunctionLibrary, stage: Stage, shared: &'a mut Shared<'o>) -> Self {
        Self { lib, stage, shared, lines: Vec::new(), memo: HashMap::new(), visiting: Vec::new(), calls: Vec::new(), types: BTreeMap::new(), temp: 0 }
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

    /// Le uscite di un nodo, emettendolo se è la prima volta.
    fn eval_node(&mut self, frame: &Frame<'_>, id: NodeId) -> R<Rc<Vec<Out>>> {
        let key = (frame.prefix.clone(), id);
        if let Some(done) = self.memo.get(&key) {
            return done.clone();
        }
        if let Some(start) = self.visiting.iter().position(|k| *k == key) {
            // Un ciclo: lo segnala ogni nodo che ne fa parte.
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

    /// Un'uscita di un nodo, per conto del pin `consumer` che la legge.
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
                // Si valuta per trovarne gli errori; il valore lo legge chi chiama.
                let def = nodes::find(nodes::FUNCTION_OUTPUT).expect("nella libreria");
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
                        format!("{} needs per-pixel data and cannot feed World Position Offset", def.title),
                    );
                }
                let mut ctx = NodeCtx { em: self, frame, node, def };
                match def.custom {
                    Some(custom) => custom(&mut ctx)?,
                    None => ctx.emit_template()?,
                }
            }
        };
        // Ogni uscita non banale diventa un `let`: chi la usa più volte non la ricalcola.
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
        // Gli argomenti collegati o scritti sul nodo; gli altri usano il default della funzione.
        let mut args = HashMap::new();
        let mut failed = false;
        for pin in &pins.inputs {
            let PinKind::Fixed(ty) = pin.kind else { continue };
            let value = if let Some(source) = frame.graph.source_of(node.id, &pin.name) {
                let source = source.clone();
                self.eval_output(frame, &source, (node.id, &pin.name)).and_then(|(expr, from)| self.convert(frame, node.id, &pin.name, &expr, from, ty))
            } else if let Some(literal) = node.inputs.get(&pin.name).and_then(|v| v.coerce(ty)).and_then(|v| v.wgsl()) {
                Ok(literal)
            } else {
                continue;
            };
            match value {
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
        // Nessun argomento (o si sta guardando la funzione da sola): il default.
        let expr = match function_input_default(node, ty) {
            Some(value) => value.wgsl().unwrap_or_default(),
            None => {
                let path = node.prop_text("texture").unwrap_or_default().to_owned();
                self.texture_slot(frame, node.id, None, &path)?
            }
        };
        Ok(vec![Out { pin: "out".to_owned(), expr, ty }])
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

/// `true` per i tipi che possono stare in un `let` (texture e sampler no).
fn can_bind(ty: PinType) -> bool {
    !matches!(ty, PinType::Texture2d | PinType::Sampler)
}

/// L'espressione che legge uno slot dell'uniform nel tipo dato.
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

    /// Il valore di una proprietà (il default della definizione se manca).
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

    /// Include una funzione di supporto nel codice generato.
    pub fn helper(&mut self, name: &'static str) {
        self.em.shared.helpers.insert(name);
    }

    /// L'espressione della base tangente (matrice T, B, N in colonne).
    pub fn tbn(&mut self) -> &'static str {
        self.helper(match self.em.stage {
            Stage::Fragment => "tbn_fs",
            Stage::Vertex => "tbn_vs",
        });
        "oxmat_tbn(in)"
    }

    /// Mette un'espressione in un `let` e ne restituisce il nome.
    pub fn bind(&mut self, ty: PinType, expr: &str) -> String {
        self.em.temp += 1;
        let name = format!("t{}{}_{}", self.frame.prefix, self.node.id, self.em.temp);
        self.em.lines.push(format!("    let {name}: {} = {expr};", ty.wgsl()));
        name
    }

    /// Un valore scritto nel grafo: un letterale, o (nell'editor) uno slot
    /// dell'uniform, così cambiarlo non cambia lo shader. `what` distingue i
    /// valori dello stesso nodo.
    pub fn value(&mut self, what: &str, value: &Value) -> String {
        let literal = value.wgsl().unwrap_or_default();
        let Some(ty) = value.pin_type().filter(|ty| ty.is_numeric()) else { return literal };
        // Dentro una funzione di materiale i valori restano nel codice.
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

    /// Un ingresso così com'è: espressione e tipo di ciò che è collegato, o il default.
    pub fn input(&mut self, pin: &str) -> R<(String, PinType)> {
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
            PinDefault::Value(value) => match (value.wgsl(), value.pin_type()) {
                (Some(expr), Some(ty)) => Ok((expr, ty)),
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

    /// Un ingresso convertito al tipo `ty`.
    pub fn input_as(&mut self, pin: &str, ty: PinType) -> R<String> {
        let (expr, from) = self.input(pin)?;
        self.em.convert(self.frame, self.node.id, pin, &expr, from, ty)
    }

    /// Un ingresso numerico nel suo tipo (i bool diventano scalari).
    pub fn input_numeric(&mut self, pin: &str) -> R<(String, PinType)> {
        let (expr, ty) = self.input(pin)?;
        match ty {
            PinType::Bool => Ok((self.em.convert(self.frame, self.node.id, pin, &expr, ty, PinType::Float)?, PinType::Float)),
            ty if ty.is_numeric() => Ok((expr, ty)),
            ty => self.em.error(self.frame, self.node.id, Some(pin), format!("Cannot connect {} to a numeric input", ty.label())),
        }
    }

    /// Gli ingressi dinamici elencati, portati tutti al più largo dei loro tipi.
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

    /// Un nodo a modello: gli ingressi fissi nel loro tipo, quelli dinamici al
    /// più largo, poi le espressioni delle uscite con i nomi sostituiti.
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
        // Un ingresso usato più volte nell'espressione si calcola una volta sola.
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

    /// L'espressione di un parametro numerico esposto.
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

    /// Il valore di uno switch statico: quello dell'istanza o il default.
    pub fn static_switch(&mut self, name: &str, default: bool) -> R<bool> {
        let name = name.trim();
        if name.is_empty() {
            return self.error("The parameter needs a name");
        }
        let value = self.em.shared.statics.get(name).copied().unwrap_or(default);
        self.em.shared.static_switches.insert(name.to_owned(), value);
        Ok(value)
    }

    /// La variabile di una texture: un parametro esposto (`param`) o un asset fisso.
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
// Compilazione

const BODY_HEADER: &str = r#"// Dati della superficie per le funzioni del grafo: li riempie l'entry point.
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
    world_from_local: mat4x4<f32>,
    view_from_world: mat4x4<f32>,
}

struct OxSurface {
    base_color: vec3<f32>,
    metallic: f32,
    roughness: f32,
    specular: f32,
    emissive: vec3<f32>,
    // Normale nel mondo, già normalizzata.
    normal: vec3<f32>,
    ambient_occlusion: f32,
    opacity: f32,
    opacity_mask: f32,
}

struct OxParams {
    v: array<vec4<f32>, 64>,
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

/// Compila un grafo di materiale. Con errori restituisce le diagnostiche
/// (errori e avvisi), ognuna sul nodo che la causa.
pub fn compile(graph: &MaterialGraph, lib: &dyn FunctionLibrary, options: &CompileOptions) -> Result<Compiled, Vec<Diagnostic>> {
    let mut shared = Shared {
        statics: &options.static_overrides,
        // I parametri esposti del grafo hanno la precedenza sui valori dal vivo.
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
    let output_def = nodes::find(nodes::MATERIAL_OUTPUT).expect("nella libreria");
    let connected = |pin: &str| output.is_some_and(|o| graph.source_of(o.id, pin).is_some() || o.inputs.contains_key(pin));

    // ----- superficie (fragment)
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
                    // Un nodo con un errore ha la miniatura nera: gli altri si vedono.
                    em.shared.diagnostics.truncate(before);
                    continue;
                };
                let color = match ty {
                    PinType::Float => format!("vec3<f32>({expr})"),
                    PinType::Bool => format!("vec3<f32>(select(0.0, 1.0, {expr}))"),
                    PinType::Vec2 => format!("vec3<f32>({expr}, 0.0)"),
                    PinType::Vec3 => expr,
                    PinType::Vec4 | PinType::Color => format!("({expr}).rgb"),
                    PinType::Texture2d => format!("textureSample({expr}, oxmat_sampler_repeat, in.uv0).rgb"),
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
                if pin.name == "world_position_offset" || !connected(&pin.name) {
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
    // Senza luce e senza Base Color collegato si vede solo Emissive.
    if settings.shading == ShadingModel::Unlit && !surface.contains_key("base_color") {
        surface.insert("base_color", "vec3<f32>(0.0)".to_owned());
    }

    // ----- sola opacità (prepass di profondità e ombre)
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

    // ----- World Position Offset (vertex)
    let mut wpo_lines = Vec::new();
    let mut wpo_expr = "vec3<f32>(0.0)".to_owned();
    let uses_wpo = options.previews.is_empty() && connected("world_position_offset");
    if uses_wpo && let Some(output) = output {
        let mut em = Emitter::new(lib, Stage::Vertex, &mut shared);
        let mut ctx = NodeCtx { em: &mut em, frame: &frame, node: output, def: output_def };
        match ctx.input_as("world_position_offset", PinType::Vec3) {
            Ok(expr) => wpo_expr = expr,
            Err(Reported) => failed = true,
        }
        wpo_lines.append(&mut em.lines);
        for (key, ty) in std::mem::take(&mut em.types) {
            pin_types.entry(key).or_insert(ty);
        }
    }

    if failed || shared.diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return Err(shared.diagnostics);
    }

    // ----- assemblaggio
    let field = |name: &str, default: &str| surface.get(name).cloned().unwrap_or_else(|| default.to_owned());
    // Le due versioni della base tangente hanno lo stesso nome: se servono
    // tutte e due (fragment e vertex) quella del vertex prende un suffisso.
    let both_tbn = shared.helpers.contains("tbn_fs") && shared.helpers.contains("tbn_vs");
    let mut helpers = wgsl_lib::collect(shared.helpers.iter().copied().filter(|name| !(both_tbn && *name == "tbn_vs")));
    if both_tbn {
        let vs = wgsl_lib::find("tbn_vs").expect("nella libreria").source.replace("oxmat_tbn", "oxmat_tbn_vs");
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
    body.push_str("fn oxmat_surface(in: OxIn) -> OxSurface {\n");
    for line in &surface_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str("    var surface: OxSurface;\n");
    for (name, default) in [
        ("base_color", "vec3<f32>(0.8)"),
        ("metallic", "0.0"),
        ("roughness", "0.5"),
        ("specular", "0.5"),
        ("emissive", "vec3<f32>(0.0)"),
        ("normal", "in.world_normal"),
        ("ambient_occlusion", "1.0"),
        ("opacity", "1.0"),
        ("opacity_mask", "1.0"),
    ] {
        body.push_str(&format!("    surface.{name} = {};\n", field(name, default)));
    }
    body.push_str("    return surface;\n}\n\n");
    body.push_str("// Solo l'opacità (o la maschera): per il prepass di profondità e le ombre.\n");
    body.push_str("fn oxmat_opacity(in: OxIn) -> f32 {\n");
    for line in &opacity_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str(&format!("    return {opacity_expr};\n}}\n\n"));
    body.push_str("// World Position Offset, nel vertex shader.\n");
    body.push_str("fn oxmat_wpo(in: OxIn) -> vec3<f32> {\n");
    for line in &wpo_lines {
        body.push_str(line);
        body.push('\n');
    }
    body.push_str(&format!("    return {wpo_expr};\n}}\n"));

    let wesl = super::wesl::module(&body, &settings, uses_wpo);
    let hash = fnv1a(wesl.as_bytes());
    Ok(Compiled {
        wesl,
        body,
        params: shared.params,
        textures: shared.textures,
        static_switches: shared.static_switches,
        settings,
        uses_wpo,
        uses_normal,
        hash,
        warnings: shared.diagnostics,
        pin_types,
    })
}

/// Controlla tutto il grafo, anche i nodi non collegati all'uscita: cicli,
/// tipi incompatibili, pin obbligatori, collegamenti orfani, parametri in
/// conflitto. Vale per i materiali e per le funzioni.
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

    // Struttura: collegamenti orfani o doppi.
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

    // Ogni nodo si valuta nel fragment: tipi, pin obbligatori, cicli.
    let mut pin_types = BTreeMap::new();
    {
        let mut em = Emitter::new(lib, Stage::Fragment, &mut shared);
        for node in &graph.nodes {
            let _ = em.eval_node(&frame, node.id);
        }
        pin_types.append(&mut em.types);
    }
    // World Position Offset si valuta nel vertex: lì alcuni nodi non valgono.
    if let Some(output) = graph.output_node()
        && graph.source_of(output.id, "world_position_offset").is_some()
    {
        let def = nodes::find(nodes::MATERIAL_OUTPUT).expect("nella libreria");
        let mut em = Emitter::new(lib, Stage::Vertex, &mut shared);
        let _ = NodeCtx { em: &mut em, frame: &frame, node: output, def }.input_as("world_position_offset", PinType::Vec3);
    }
    let mut diagnostics = shared.diagnostics;
    diagnostics.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.node.cmp(&b.node)));
    Validation { diagnostics, pin_types }
}
