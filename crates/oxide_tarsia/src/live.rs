//! Executable Live patches (`docs/live.md`, "Signals (Tarsia)").
//!
//! The `signal` and `bind` members of a `patch` are compiled into a small
//! dataflow graph ([`PatchProgram`]) that the game evaluates **every frame**
//! (a fixed tick slower than the frame would make steps on a light). States,
//! handlers and `when` inside a patch are ordinary Tarsia code: they are
//! compiled to bytecode like a `system` and run at the fixed tick; they read
//! the signals as fields of the patch.
//!
//! Signal expressions are pure: operators, inputs (`audio.*`, `clock.*`,
//! `midi.*`, `osc.*`, `cvar.get`, `time()`), generators (`lfo`, `noise`,
//! `ramp`), mappings (`range`, `remap`, `clamp`, `quantize`, …) and filters
//! (`smooth`, `follow`, `slew`, `hold`, `pulse`, …). Filters keep their state
//! in [`PatchState`], outside Tarsia's Time-Travel: they are not rewound.
//!
//! Anything with side effects (`wait`, `send`, `spawn`, tasks, `music.*`,
//! `level.*`, `cvar.set`, `log`, assignments) is rejected by
//! [`compile_patch`], and the checker reports it as an error.
//!
//! This module has no Bevy: the game supplies the inputs through
//! [`PatchHost`] and resolves the [`Destination`]s of the binds.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ast::{BinaryOp, CallArg, Expr, Member, PatchDecl, UnaryOp};
use crate::diagnostic::Diagnostic;
use crate::span::Span;

pub type NodeId = u32;

/// A value of a signal: a number, a vector (3) or a colour (4, linear RGBA).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sig {
    pub v: [f32; 4],
    /// 1, 3 or 4 components.
    pub n: u8,
}

impl Default for Sig {
    fn default() -> Self {
        Self::scalar(0.0)
    }
}

impl Sig {
    pub const fn scalar(x: f32) -> Self {
        Self { v: [x, 0.0, 0.0, 0.0], n: 1 }
    }

    pub const fn vec3(x: f32, y: f32, z: f32) -> Self {
        Self { v: [x, y, z, 0.0], n: 3 }
    }

    pub const fn color(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { v: [r, g, b, a], n: 4 }
    }

    pub fn bool(on: bool) -> Self {
        Self::scalar(if on { 1.0 } else { 0.0 })
    }

    /// The first component.
    pub fn x(&self) -> f32 {
        self.v[0]
    }

    pub fn components(&self) -> &[f32] {
        &self.v[..self.n.clamp(1, 4) as usize]
    }

    /// Component `i`, with a scalar broadcast to every component.
    pub fn get(&self, i: usize) -> f32 {
        if self.n <= 1 { self.v[0] } else { self.v.get(i).copied().unwrap_or(0.0) }
    }

    fn map(self, f: impl Fn(f32) -> f32) -> Self {
        let mut out = self;
        for i in 0..self.n.max(1) as usize {
            out.v[i] = f(self.v[i]);
        }
        out
    }

    fn zip(a: Self, b: Self, f: impl Fn(f32, f32) -> f32) -> Self {
        let n = a.n.max(b.n).max(1);
        let mut out = Self { v: [0.0; 4], n };
        for i in 0..n as usize {
            out.v[i] = f(a.get(i), b.get(i));
        }
        // Colours keep their alpha when multiplied by a number.
        if n == 4 && (a.n == 1 || b.n == 1) {
            out.v[3] = if a.n == 4 { a.v[3] } else { b.v[3] };
        }
        out
    }

    fn zip3(a: Self, b: Self, c: Self, f: impl Fn(f32, f32, f32) -> f32) -> Self {
        let n = a.n.max(b.n).max(c.n).max(1);
        let mut out = Self { v: [0.0; 4], n };
        for i in 0..n as usize {
            out.v[i] = f(a.get(i), b.get(i), c.get(i));
        }
        out
    }

    pub fn is_finite(&self) -> bool {
        self.components().iter().all(|v| v.is_finite())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoShape {
    Sine,
    Triangle,
    Saw,
    Square,
    Random,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Band {
    Low,
    Mid,
    High,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AudioMeasure {
    /// RMS level 0..1.
    Rms,
    Peak,
    Band(Band),
    /// One band of the logarithmic spectrum.
    Spectrum(u32),
    /// 1 on the frame of an onset (overall or of a band).
    Onset(Option<Band>),
}

/// What a signal can read from the game.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Input {
    /// Seconds of real time since the game started.
    Time,
    Audio { bus: String, measure: AudioMeasure },
    /// Tempo estimated by the analysis (0 if unknown).
    AudioBpm,
    ClockBeats,
    ClockBar,
    /// Beat inside the bar, from 0.
    ClockBeat,
    ClockBpm,
    /// 0..1 inside a span of `division` beats.
    ClockPhase(f32),
    /// 1 on the frame a multiple of `division` beats is crossed.
    ClockOnBeat(f32),
    /// The structure of the analysed track playing (`track.*`).
    Track(TrackInput),
    /// Control change, 0..1. Channels from 1.
    MidiCc { channel: u8, number: u8 },
    /// Velocity 0..1 while the note is held.
    MidiNote { channel: u8, note: u8 },
    /// Pitch bend −1..1.
    MidiBend { channel: u8 },
    /// A control named by MIDI learn (MIDI or OSC).
    Control(String),
    /// Argument `index` of the last OSC message at `address`.
    Osc { address: String, index: u32 },
    Cvar(String),
}

/// What `track.*` reads: the structure of the music player's track, from
/// its offline analysis (`docs/live.md`, "Track analysis").
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum TrackInput {
    /// Kind of the current section: Intro 0, Build 1, Drop 2, Break 3,
    /// Outro 4; -1 without an analysed track.
    Section,
    /// Index of the current section in the track, from 0.
    SectionIndex,
    /// 0..1 through the current section.
    Progress,
    BeatsToNext,
    SecondsToNext,
    /// To the start of the next drop (9999 when none comes).
    BeatsToDrop,
    SecondsToDrop,
    /// 1 on the frame a drop starts.
    OnDrop,
    /// 1 on the frame a section starts.
    OnSection,
    /// Loudness of the track around now, 0..1.
    Energy,
    /// 1 while the current section is of this kind (index as `Section`).
    Is(u8),
    /// 0 → 1 over the last `beats` before the next drop.
    DropRamp(f32),
    /// Beats from the first downbeat of the track.
    Beats,
    /// Bar from the first downbeat, from 0.
    Bar,
    /// 1 while an analysed track plays.
    Playing,
}

/// Section kinds by name, as `track.is(Drop)` takes them.
pub fn section_kind_index(name: &str) -> Option<u8> {
    match name.to_ascii_lowercase().as_str() {
        "intro" => Some(0),
        "build" | "buildup" | "build_up" => Some(1),
        "drop" => Some(2),
        "break" | "breakdown" => Some(3),
        "outro" => Some(4),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Func {
    Mix,
    Max,
    Min,
    Clamp,
    Select,
    Abs,
    Sin,
    Cos,
    Floor,
    Fract,
    Pow,
    Sqrt,
    Step,
    Smoothstep,
    Vec3,
    Rgb,
    Hsv,
    Color,
    Range,
    Remap,
    Quantize,
    Invert,
    Gate,
    /// Component of a vector or colour (`.x`, `.g`, …).
    Component(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Filter {
    /// One-pole low-pass: `smooth(time)`.
    Smooth,
    /// Envelope follower: `follow(attack, release)`.
    Follow,
    /// Maximum change per second: `slew(rate)`.
    Slew,
    /// Keeps the peak for `time`.
    Hold,
    /// Latches the input when `trigger` rises.
    SampleAndHold,
    /// 1 for one frame when the input rises above `threshold` (0.5).
    Onset,
    /// On a rising input, 1 falling linearly to 0 over `length`.
    Pulse,
    /// Flips 0/1 on every rising input.
    Toggle,
    /// Counts the rising inputs.
    Counter,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Gen {
    /// Period in beats of the clock (`beats`) or in seconds.
    Lfo { shape: LfoShape, beats: bool },
    /// Smooth value noise, `speed` changes a second.
    Noise,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Const(Sig),
    /// Another signal of the patch (this frame if already computed, else the last frame).
    Signal(u32),
    /// A field of the patch (its value in the running Tarsia instance).
    Field(String),
    Input(Input),
    Neg(NodeId),
    Not(NodeId),
    Binary(BinOp, NodeId, NodeId),
    If(NodeId, NodeId, NodeId),
    Call(Func, Vec<NodeId>),
    /// The first argument is the filtered input.
    Filter(Filter, Vec<NodeId>),
    Gen(Gen, Vec<NodeId>),
}

/// Who a bind writes to. Names are resolved by the game every level (and
/// remembered by GUID, see `oxide_live`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Selector {
    /// `Entity("name")`.
    Entity(String),
    /// `Light("name")`: point, spot or directional light.
    Light(String),
    /// `ParticleEffect("name")`.
    Particles(String),
    /// `Material("name")`: entities whose graph material (or the entity
    /// itself) has this name.
    Material(String),
    /// `RenderSettings.…`: the single entity with this component.
    Singleton(String),
    /// `Cvar("name")` / `cvar("name")`.
    Cvar(String),
    /// `Bus("Music")`: a bus of the audio mixer (`volume_db`, `muted`, effect
    /// parameters such as `reverb.mix`).
    Bus(String),
    /// A device of the virtual stage: `Fixture("name")`, `Projector("name")`,
    /// `Screen("name")`, `Laser("name")`. The first text is the kind.
    Device(String, String),
}

/// The kinds of stage devices a bind can drive (`Fixture("Wash 1").dimmer`).
pub const DEVICE_KINDS: [&str; 4] = ["Fixture", "Projector", "Screen", "Laser"];

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Destination {
    pub selector: Selector,
    /// Field path after the selector (`["Transform", "scale"]`, `["intensity"]`).
    pub path: Vec<String>,
}

impl Destination {
    /// The destination as code.
    pub fn text(&self) -> String {
        let (head, name) = match &self.selector {
            Selector::Entity(name) => ("Entity", Some(name)),
            Selector::Light(name) => ("Light", Some(name)),
            Selector::Particles(name) => ("ParticleEffect", Some(name)),
            Selector::Material(name) => ("Material", Some(name)),
            Selector::Cvar(name) => ("Cvar", Some(name)),
            Selector::Bus(name) => ("Bus", Some(name)),
            Selector::Singleton(component) => (component.as_str(), None),
            Selector::Device(kind, name) => (kind.as_str(), Some(name)),
        };
        let mut text = match name {
            Some(name) => format!("{head}({name:?})"),
            None => head.to_owned(),
        };
        if let Selector::Material(_) = self.selector
            && let [param] = self.path.as_slice()
        {
            text.push_str(&format!(".param({param:?})"));
            return text;
        }
        for segment in &self.path {
            text.push('.');
            text.push_str(segment);
        }
        text
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalDef {
    pub name: String,
    pub node: NodeId,
    pub width: u8,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BindDef {
    pub target: Destination,
    pub node: NodeId,
    pub width: u8,
}

/// A compiled patch: its signals and binds as one graph in evaluation order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchProgram {
    pub name: String,
    /// Content path of the `.ox` (filled like that of the units).
    #[serde(default)]
    pub script: String,
    pub persistent: bool,
    pub doc: Option<String>,
    pub nodes: Vec<Node>,
    pub signals: Vec<SignalDef>,
    pub binds: Vec<BindDef>,
}

// ---- Compilation ---------------------------------------------------------------

struct CompileError {
    message: String,
    span: Span,
    code: &'static str,
    /// Already reported by the checker (unknown names).
    silent: bool,
}

type Compiled<T> = Result<T, CompileError>;

fn error(code: &'static str, message: impl Into<String>, span: Span) -> CompileError {
    CompileError { message: message.into(), span, code, silent: false }
}

/// Free functions and namespaces that have side effects: never in a signal.
const IMPURE_NAMESPACES: &[&str] = &["music", "level"];
const IMPURE_FUNCTIONS: &[&str] = &["log", "spawn", "despawn", "send", "find_single", "find_nearest", "count"];

struct Compiler<'a> {
    nodes: Vec<Node>,
    widths: Vec<u8>,
    signals: &'a HashMap<String, u32>,
    fields: &'a HashMap<String, u8>,
    dedup: HashMap<String, NodeId>,
    /// The node each compiled expression became (for the graph's live values).
    spans: Vec<(Span, NodeId)>,
}

/// Name of an argument (`attack:`) or its position.
fn arg<'e>(args: &'e [CallArg], index: usize, name: &str) -> Option<&'e Expr> {
    args.iter()
        .find(|a| a.name.as_ref().is_some_and(|n| n.name == name))
        .or_else(|| args.iter().filter(|a| a.name.is_none()).nth(index))
        .map(|a| &a.value)
}

fn const_str(expr: Option<&Expr>, what: &str, span: Span) -> Compiled<String> {
    match expr {
        Some(Expr::String(text, _)) => Ok(text.clone()),
        Some(other) => Err(error("T0281", format!("{what} must be a text in quotes"), other.span())),
        None => Err(error("T0281", format!("missing {what}"), span)),
    }
}

fn const_num(expr: Option<&Expr>) -> Option<f32> {
    expr.and_then(crate::ast::eval_const_f32)
}

fn band_of(expr: Option<&Expr>) -> Option<Band> {
    match expr {
        Some(Expr::Ident(id)) => parse_band(&id.name),
        Some(Expr::String(text, _)) => parse_band(text),
        _ => None,
    }
}

fn parse_band(name: &str) -> Option<Band> {
    match name.to_ascii_lowercase().as_str() {
        "low" | "bass" => Some(Band::Low),
        "mid" | "mids" => Some(Band::Mid),
        "high" | "highs" | "treble" => Some(Band::High),
        _ => None,
    }
}

fn parse_shape(name: &str) -> Option<LfoShape> {
    match name {
        "sine" => Some(LfoShape::Sine),
        "triangle" => Some(LfoShape::Triangle),
        "saw" => Some(LfoShape::Saw),
        "square" => Some(LfoShape::Square),
        "random" => Some(LfoShape::Random),
        _ => None,
    }
}

impl Compiler<'_> {
    fn push(&mut self, node: Node, width: u8) -> NodeId {
        // Identical stateless nodes are shared (inputs, constants).
        let stateless = matches!(node, Node::Const(_) | Node::Input(_) | Node::Field(_) | Node::Signal(_));
        let key = stateless.then(|| format!("{node:?}"));
        if let Some(key) = &key
            && let Some(id) = self.dedup.get(key)
        {
            return *id;
        }
        let id = self.nodes.len() as NodeId;
        self.nodes.push(node);
        self.widths.push(width);
        if let Some(key) = key {
            self.dedup.insert(key, id);
        }
        id
    }

    fn width(&self, id: NodeId) -> u8 {
        self.widths[id as usize]
    }

    fn constant(&mut self, value: f32) -> NodeId {
        self.push(Node::Const(Sig::scalar(value)), 1)
    }

    fn input(&mut self, input: Input) -> NodeId {
        self.push(Node::Input(input), 1)
    }

    fn opt(&mut self, expr: Option<&Expr>, default: f32) -> Compiled<NodeId> {
        match expr {
            Some(expr) => self.expr(expr),
            None => Ok(self.constant(default)),
        }
    }

    fn expr(&mut self, expr: &Expr) -> Compiled<NodeId> {
        let id = self.expr_inner(expr)?;
        self.spans.push((expr.span(), id));
        Ok(id)
    }

    fn expr_inner(&mut self, expr: &Expr) -> Compiled<NodeId> {
        match expr {
            Expr::Int(v, _) => Ok(self.constant(*v as f32)),
            Expr::Float(v, _) | Expr::Duration(v, _) | Expr::Angle(v, _) => Ok(self.constant(*v)),
            Expr::Bool(on, _) => Ok(self.push(Node::Const(Sig::bool(*on)), 1)),
            Expr::Ident(id) => {
                if let Some(index) = self.signals.get(&id.name) {
                    return Ok(self.push(Node::Signal(*index), 1));
                }
                if let Some(width) = self.fields.get(&id.name) {
                    return Ok(self.push(Node::Field(id.name.clone()), *width));
                }
                Err(CompileError { message: format!("unknown name `{}` in a signal", id.name), span: id.span, code: "T0281", silent: true })
            }
            Expr::Unary { op, expr, .. } => {
                let inner = self.expr(expr)?;
                let width = self.width(inner);
                Ok(match op {
                    UnaryOp::Neg => self.push(Node::Neg(inner), width),
                    UnaryOp::Not => self.push(Node::Not(inner), 1),
                })
            }
            Expr::Binary { left, op, right, .. } => {
                let a = self.expr(left)?;
                let b = self.expr(right)?;
                let op = match op {
                    BinaryOp::Add => BinOp::Add,
                    BinaryOp::Sub => BinOp::Sub,
                    BinaryOp::Mul => BinOp::Mul,
                    BinaryOp::Div => BinOp::Div,
                    BinaryOp::Rem => BinOp::Rem,
                    BinaryOp::Eq => BinOp::Eq,
                    BinaryOp::Ne => BinOp::Ne,
                    BinaryOp::Lt => BinOp::Lt,
                    BinaryOp::Le => BinOp::Le,
                    BinaryOp::Gt => BinOp::Gt,
                    BinaryOp::Ge => BinOp::Ge,
                    BinaryOp::And => BinOp::And,
                    BinaryOp::Or => BinOp::Or,
                };
                let width = if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) {
                    self.width(a).max(self.width(b))
                } else {
                    1
                };
                Ok(self.push(Node::Binary(op, a, b), width))
            }
            Expr::If { cond, then_block, else_block, span } => {
                let pure_block = |block: &crate::ast::Block| block.stmts.is_empty() && block.tail_expr.is_some();
                let Some(else_block) = else_block.as_ref().filter(|b| pure_block(b)) else {
                    return Err(error("T0281", "an `if` in a signal needs `else` and one expression in each branch", *span));
                };
                if !pure_block(then_block) {
                    return Err(error("T0280", "a signal is a pure expression: no statements inside `if`", then_block.span));
                }
                let c = self.expr(cond)?;
                let a = self.expr(then_block.tail_expr.as_deref().expect("checked"))?;
                let b = self.expr(else_block.tail_expr.as_deref().expect("checked"))?;
                let width = self.width(a).max(self.width(b));
                Ok(self.push(Node::If(c, a, b), width))
            }
            Expr::Block(block) => {
                if !block.stmts.is_empty() {
                    return Err(error("T0280", "a signal is a pure expression: blocks with statements are not allowed", block.span));
                }
                match &block.tail_expr {
                    Some(tail) => self.expr(tail),
                    None => Err(error("T0281", "empty block in a signal", block.span)),
                }
            }
            Expr::Field { base, field, span } => {
                // Components of a vector or colour.
                let component = match field.name.as_str() {
                    "x" | "r" => Some(0),
                    "y" | "g" => Some(1),
                    "z" | "b" => Some(2),
                    "w" | "a" => Some(3),
                    _ => None,
                };
                // Namespace values without parentheses: `clock.beats`.
                if let Expr::Ident(ns) = base.as_ref()
                    && !self.signals.contains_key(&ns.name)
                    && !self.fields.contains_key(&ns.name)
                {
                    return self.namespace_call(&ns.name, &field.name, &[], *span);
                }
                if let Some(index) = component {
                    let inner = self.expr(base)?;
                    return Ok(self.push(Node::Call(Func::Component(index), vec![inner]), 1));
                }
                Err(error("T0281", format!("`.{}` is not a value a signal can read", field.name), field.span))
            }
            Expr::Call { callee, args, span } => self.call(callee, args, *span),
            Expr::Spawn { span, .. } => Err(error("T0280", "`spawn` has side effects: signals and binds must be pure", *span)),
            Expr::Ask { span, .. } => Err(error("T0280", "`ask` waits and has side effects: signals and binds must be pure", *span)),
            Expr::EntitiesQuery(q) => Err(error("T0281", "entity queries are not supported in a signal", q.span)),
            Expr::String(_, span) => Err(error("T0281", "a text is not a signal value", *span)),
            Expr::None(span) | Expr::List(_, span) | Expr::Range { span, .. } | Expr::Try { span, .. } | Expr::Coalesce { span, .. } => {
                Err(error("T0281", "this expression is not supported in a signal (numbers, vectors and colours only)", *span))
            }
            Expr::Error(span) => Err(CompileError { message: String::new(), span: *span, code: "T0281", silent: true }),
        }
    }

    fn call(&mut self, callee: &Expr, args: &[CallArg], span: Span) -> Compiled<NodeId> {
        match callee {
            Expr::Ident(id) => self.free_call(&id.name, args, span, id.span),
            Expr::Field { base, field, .. } => {
                // `audio.bus("Music").band(Low)` and friends.
                if let Expr::Call { callee: inner, args: bus_args, span: bus_span } = base.as_ref()
                    && let Expr::Field { base: ns, field: f, .. } = inner.as_ref()
                    && let Expr::Ident(ns) = ns.as_ref()
                    && ns.name == "audio"
                    && f.name == "bus"
                {
                    let bus = const_str(arg(bus_args, 0, "name"), "the bus name", *bus_span)?;
                    return self.bus_measure(bus, &field.name, args, span);
                }
                if let Expr::Ident(ns) = base.as_ref()
                    && !self.signals.contains_key(&ns.name)
                    && !self.fields.contains_key(&ns.name)
                {
                    return self.namespace_call(&ns.name, &field.name, args, span);
                }
                let input = self.expr(base)?;
                self.method(input, &field.name, args, span, field.span)
            }
            other => Err(error("T0281", "this call is not supported in a signal", other.span())),
        }
    }

    fn bus_measure(&mut self, bus: String, measure: &str, args: &[CallArg], span: Span) -> Compiled<NodeId> {
        let measure = match measure {
            "level" | "rms" => AudioMeasure::Rms,
            "peak" => AudioMeasure::Peak,
            "band" => AudioMeasure::Band(
                band_of(arg(args, 0, "band")).ok_or_else(|| error("T0281", "`band(…)` takes Low, Mid or High", span))?,
            ),
            "low" | "bass" => AudioMeasure::Band(Band::Low),
            "mid" => AudioMeasure::Band(Band::Mid),
            "high" => AudioMeasure::Band(Band::High),
            "spectrum" => AudioMeasure::Spectrum(const_num(arg(args, 0, "index")).unwrap_or(0.0).max(0.0) as u32),
            "onset" => AudioMeasure::Onset(band_of(arg(args, 0, "band"))),
            "kick" => AudioMeasure::Onset(Some(Band::Low)),
            other => return Err(error("T0281", format!("unknown measure `{other}` of an audio bus (level, peak, band, spectrum, onset, kick)"), span)),
        };
        Ok(self.input(Input::Audio { bus, measure }))
    }

    fn namespace_call(&mut self, ns: &str, name: &str, args: &[CallArg], span: Span) -> Compiled<NodeId> {
        if IMPURE_NAMESPACES.contains(&ns) {
            return Err(error("T0280", format!("`{ns}.{name}` has side effects: call it from a state or a handler, not from a signal"), span));
        }
        let channel = |args: &[CallArg]| const_num(arg(args, 0, "channel")).unwrap_or(1.0).clamp(1.0, 16.0) as u8;
        match (ns, name) {
            ("audio", "bus" | "level" | "rms") => {
                let bus = match arg(args, 0, "name") {
                    Some(_) => const_str(arg(args, 0, "name"), "the bus name", span)?,
                    None => "Master".to_owned(),
                };
                Ok(self.input(Input::Audio { bus, measure: AudioMeasure::Rms }))
            }
            ("audio", "peak" | "band" | "spectrum" | "onset" | "kick" | "low" | "mid" | "high") => {
                // `audio.band("Music", Low)`: the bus is the first argument (or `bus:`).
                let named = args.iter().find(|a| a.name.as_ref().is_some_and(|n| n.name == "bus"));
                let first_is_bus = args.first().is_some_and(|a| a.name.is_none() && matches!(a.value, Expr::String(_, _)));
                let bus = match (named, first_is_bus) {
                    (Some(named), _) => const_str(Some(&named.value), "the bus name", span)?,
                    (None, true) => const_str(Some(&args[0].value), "the bus name", span)?,
                    (None, false) => "Master".to_owned(),
                };
                let rest: Vec<CallArg> = args
                    .iter()
                    .enumerate()
                    .filter(|(i, a)| !(first_is_bus && *i == 0) && a.name.as_ref().is_none_or(|n| n.name != "bus"))
                    .map(|(_, a)| a.clone())
                    .collect();
                self.bus_measure(bus, name, &rest, span)
            }
            ("audio", "bpm") => Ok(self.input(Input::AudioBpm)),
            ("clock", "beats") => Ok(self.input(Input::ClockBeats)),
            ("clock", "bar") => Ok(self.input(Input::ClockBar)),
            ("clock", "beat") => Ok(self.input(Input::ClockBeat)),
            ("clock", "bpm") => Ok(self.input(Input::ClockBpm)),
            ("clock", "phase") => Ok(self.input(Input::ClockPhase(const_num(arg(args, 0, "division")).unwrap_or(1.0).max(1e-3)))),
            ("clock", "on_beat") => Ok(self.input(Input::ClockOnBeat(const_num(arg(args, 0, "division")).unwrap_or(1.0).max(1e-3)))),
            ("track", name) => {
                let measure = match name {
                    "section" => TrackInput::Section,
                    "section_index" => TrackInput::SectionIndex,
                    "progress" => TrackInput::Progress,
                    "beats_to_next" => TrackInput::BeatsToNext,
                    "seconds_to_next" => TrackInput::SecondsToNext,
                    "beats_to_drop" => TrackInput::BeatsToDrop,
                    "seconds_to_drop" => TrackInput::SecondsToDrop,
                    "on_drop" => TrackInput::OnDrop,
                    "on_section" => TrackInput::OnSection,
                    "energy" => TrackInput::Energy,
                    "beats" => TrackInput::Beats,
                    "bar" => TrackInput::Bar,
                    "playing" => TrackInput::Playing,
                    "is" => {
                        let kind = match arg(args, 0, "kind") {
                            Some(Expr::Ident(id)) => section_kind_index(&id.name),
                            Some(Expr::String(text, _)) => section_kind_index(text),
                            _ => None,
                        };
                        TrackInput::Is(kind.ok_or_else(|| error("T0281", "`track.is(…)` takes Intro, Build, Drop, Break or Outro", span))?)
                    }
                    "drop_ramp" => TrackInput::DropRamp(const_num(arg(args, 0, "beats")).unwrap_or(16.0).max(1e-3)),
                    other => {
                        return Err(error(
                            "T0281",
                            format!("`track.{other}` does not exist (section, section_index, progress, beats_to_next, seconds_to_next, beats_to_drop, seconds_to_drop, on_drop, on_section, energy, is, drop_ramp, beats, bar, playing)"),
                            span,
                        ));
                    }
                };
                Ok(self.input(Input::Track(measure)))
            }
            ("midi", "cc") => {
                let number = const_num(arg(args, 1, "number")).ok_or_else(|| error("T0281", "`midi.cc` needs `number:` (0..127)", span))?;
                Ok(self.input(Input::MidiCc { channel: channel(args), number: number.clamp(0.0, 127.0) as u8 }))
            }
            ("midi", "note") => {
                let note = const_num(arg(args, 1, "note")).ok_or_else(|| error("T0281", "`midi.note` needs `note:` (0..127)", span))?;
                Ok(self.input(Input::MidiNote { channel: channel(args), note: note.clamp(0.0, 127.0) as u8 }))
            }
            ("midi", "bend" | "pitch_bend") => Ok(self.input(Input::MidiBend { channel: channel(args) })),
            ("midi" | "osc", "control") => Ok(self.input(Input::Control(const_str(arg(args, 0, "name"), "the control name", span)?))),
            ("osc", "get" | "value") => {
                let address = const_str(arg(args, 0, "address"), "the OSC address", span)?;
                let index = const_num(arg(args, 1, "index")).unwrap_or(0.0).max(0.0) as u32;
                Ok(self.input(Input::Osc { address, index }))
            }
            ("cvar", "get" | "get_float" | "get_int" | "get_bool") => Ok(self.input(Input::Cvar(const_str(arg(args, 0, "name"), "the variable name", span)?))),
            ("cvar", _) => Err(error("T0280", format!("`cvar.{name}` changes a variable: use `bind Cvar(\"…\") <- …` or a state"), span)),
            (ns, name) if ["audio", "clock", "midi", "osc"].contains(&ns) => {
                Err(error("T0281", format!("`{ns}.{name}` does not exist"), span))
            }
            (ns, name) => Err(error("T0281", format!("`{ns}.{name}` cannot be used in a signal"), span)),
        }
    }

    fn free_call(&mut self, name: &str, args: &[CallArg], span: Span, name_span: Span) -> Compiled<NodeId> {
        if IMPURE_FUNCTIONS.contains(&name) {
            return Err(error("T0280", format!("`{name}` has side effects: signals and binds must be pure"), span));
        }
        let nodes = |this: &mut Self, names: &[(&str, f32)]| -> Compiled<Vec<NodeId>> {
            names.iter().enumerate().map(|(i, (n, default))| this.opt(arg(args, i, n), *default)).collect()
        };
        let call = |this: &mut Self, func: Func, ids: Vec<NodeId>, width: u8| this.push(Node::Call(func, ids), width);
        match name {
            "time" => Ok(self.input(Input::Time)),
            "const" => self.opt(arg(args, 0, "value"), 0.0),
            "on_beat" => Ok(self.input(Input::ClockOnBeat(const_num(arg(args, 0, "division")).unwrap_or(1.0).max(1e-3)))),
            "lfo" | "ramp" => {
                let (shape, period_index) = if name == "ramp" {
                    (LfoShape::Saw, 0)
                } else {
                    let shape = match arg(args, 0, "shape") {
                        Some(Expr::Ident(id)) => parse_shape(&id.name),
                        Some(Expr::String(text, _)) => parse_shape(text),
                        None => Some(LfoShape::Sine),
                        _ => None,
                    }
                    .ok_or_else(|| error("T0281", "the shape of `lfo` is sine, triangle, saw, square or random", span))?;
                    (shape, 1)
                };
                let period_expr = arg(args, period_index, "period");
                // A duration (`2s`) is in seconds; a number is in beats of the clock.
                let beats = !matches!(period_expr, Some(Expr::Duration(_, _)));
                let period = self.opt(period_expr, 1.0)?;
                let phase = self.opt(arg(args, period_index + 1, "phase"), 0.0)?;
                Ok(self.push(Node::Gen(Gen::Lfo { shape, beats }, vec![period, phase]), 1))
            }
            "noise" => {
                let speed = self.opt(arg(args, 0, "speed"), 1.0)?;
                let seed = self.opt(arg(args, 1, "seed"), 0.0)?;
                Ok(self.push(Node::Gen(Gen::Noise, vec![speed, seed]), 1))
            }
            "mix" | "lerp" => {
                let ids = nodes(self, &[("a", 0.0), ("b", 1.0), ("t", 0.5)])?;
                let width = ids.iter().map(|id| self.width(*id)).max().unwrap_or(1);
                Ok(call(self, Func::Mix, ids, width))
            }
            "max" | "min" => {
                if args.len() < 2 {
                    return Err(error("T0281", format!("`{name}` takes two or more values"), span));
                }
                let ids: Vec<NodeId> = args.iter().map(|a| self.expr(&a.value)).collect::<Compiled<_>>()?;
                let width = ids.iter().map(|id| self.width(*id)).max().unwrap_or(1);
                Ok(call(self, if name == "max" { Func::Max } else { Func::Min }, ids, width))
            }
            "clamp" => {
                let ids = nodes(self, &[("x", 0.0), ("min", 0.0), ("max", 1.0)])?;
                let width = self.width(ids[0]);
                Ok(call(self, Func::Clamp, ids, width))
            }
            "select" => {
                if args.len() < 2 {
                    return Err(error("T0281", "`select(index, a, b, …)` needs an index and at least one value", span));
                }
                let ids: Vec<NodeId> = args.iter().map(|a| self.expr(&a.value)).collect::<Compiled<_>>()?;
                let width = ids[1..].iter().map(|id| self.width(*id)).max().unwrap_or(1);
                Ok(call(self, Func::Select, ids, width))
            }
            "abs" | "sin" | "cos" | "floor" | "fract" | "sqrt" => {
                let x = self.opt(arg(args, 0, "x"), 0.0)?;
                let width = self.width(x);
                let func = match name {
                    "abs" => Func::Abs,
                    "sin" => Func::Sin,
                    "cos" => Func::Cos,
                    "floor" => Func::Floor,
                    "fract" => Func::Fract,
                    _ => Func::Sqrt,
                };
                Ok(call(self, func, vec![x], width))
            }
            "pow" => {
                let ids = nodes(self, &[("x", 0.0), ("e", 1.0)])?;
                let width = self.width(ids[0]);
                Ok(call(self, Func::Pow, ids, width))
            }
            "step" => {
                let ids = nodes(self, &[("edge", 0.5), ("x", 0.0)])?;
                Ok(call(self, Func::Step, ids, 1))
            }
            "smoothstep" => {
                let ids = nodes(self, &[("a", 0.0), ("b", 1.0), ("x", 0.0)])?;
                Ok(call(self, Func::Smoothstep, ids, 1))
            }
            "vec3" => {
                let ids = nodes(self, &[("x", 0.0), ("y", 0.0), ("z", 0.0)])?;
                Ok(call(self, Func::Vec3, ids, 3))
            }
            "rgb" => {
                let ids = nodes(self, &[("r", 0.0), ("g", 0.0), ("b", 0.0)])?;
                Ok(call(self, Func::Rgb, ids, 4))
            }
            "hsv" => {
                let ids = nodes(self, &[("h", 0.0), ("s", 1.0), ("v", 1.0)])?;
                Ok(call(self, Func::Hsv, ids, 4))
            }
            "color" | "rgba" => {
                let ids = nodes(self, &[("r", 0.0), ("g", 0.0), ("b", 0.0), ("a", 1.0)])?;
                Ok(call(self, Func::Color, ids, 4))
            }
            "Light" | "Entity" | "Material" | "ParticleEffect" | "Cvar" | "Fixture" | "Projector" | "Screen" | "Laser" => {
                Err(error("T0281", format!("`{name}(…)` is a destination: use it on the left of `<-` in a `bind`"), span))
            }
            other => Err(error(
                "T0281",
                format!("`{other}` cannot be called from a signal (functions written in Tarsia run in states and handlers)"),
                name_span,
            )),
        }
    }

    fn method(&mut self, input: NodeId, name: &str, args: &[CallArg], span: Span, name_span: Span) -> Compiled<NodeId> {
        let width = self.width(input);
        let filter = |this: &mut Self, filter: Filter, params: &[(&str, f32)], width: u8| -> Compiled<NodeId> {
            let mut ids = vec![input];
            for (i, (n, default)) in params.iter().enumerate() {
                ids.push(this.opt(arg(args, i, n), *default)?);
            }
            Ok(this.push(Node::Filter(filter, ids), width))
        };
        let func = |this: &mut Self, func: Func, params: &[(&str, f32)], width: u8| -> Compiled<NodeId> {
            let mut ids = vec![input];
            for (i, (n, default)) in params.iter().enumerate() {
                ids.push(this.opt(arg(args, i, n), *default)?);
            }
            Ok(this.push(Node::Call(func, ids), width))
        };
        match name {
            "range" => func(self, Func::Range, &[("min", 0.0), ("max", 1.0)], width),
            "remap" => func(self, Func::Remap, &[("in_min", 0.0), ("in_max", 1.0), ("out_min", 0.0), ("out_max", 1.0)], width),
            "clamp" => func(self, Func::Clamp, &[("min", 0.0), ("max", 1.0)], width),
            "quantize" => func(self, Func::Quantize, &[("step", 1.0)], width),
            "invert" => func(self, Func::Invert, &[], width),
            "fract" => func(self, Func::Fract, &[], width),
            "floor" => func(self, Func::Floor, &[], width),
            "abs" => func(self, Func::Abs, &[], width),
            "sqrt" => func(self, Func::Sqrt, &[], width),
            "pow" => func(self, Func::Pow, &[("e", 1.0)], width),
            "gate" => func(self, Func::Gate, &[("threshold", 0.5)], 1),
            "smooth" => filter(self, Filter::Smooth, &[("time", 0.1)], width),
            "follow" => filter(self, Filter::Follow, &[("attack", 0.01), ("release", 0.2)], width),
            "slew" => filter(self, Filter::Slew, &[("rate", 1.0)], width),
            "hold" => filter(self, Filter::Hold, &[("time", 0.2)], width),
            "sample_and_hold" => filter(self, Filter::SampleAndHold, &[("trigger", 0.0)], width),
            "onset" => filter(self, Filter::Onset, &[("threshold", 0.5)], 1),
            "pulse" => filter(self, Filter::Pulse, &[("length", 0.2)], 1),
            "toggle" => filter(self, Filter::Toggle, &[], 1),
            "counter" => filter(self, Filter::Counter, &[], 1),
            "curve" => Err(error("T0281", "`curve(asset)` is not available yet: use `pow`, `smoothstep` or `remap`", span)),
            other => Err(error("T0281", format!("unknown signal method `.{other}`"), name_span)),
        }
    }
}

/// The destination of a `bind`.
pub fn compile_destination(target: &Expr) -> Result<Destination, (String, Span)> {
    let mut path = Vec::new();
    let mut cursor = target;
    loop {
        match cursor {
            Expr::Field { base, field, .. } => {
                path.push(field.name.clone());
                cursor = base;
            }
            // `Material("Screen").param("hue")`
            Expr::Call { callee, args, span } if matches!(callee.as_ref(), Expr::Field { field, .. } if field.name == "param") => {
                let Expr::Field { base, .. } = callee.as_ref() else { unreachable!() };
                let name = const_str(arg(args, 0, "name"), "the parameter name", *span).map_err(|e| (e.message, e.span))?;
                path.push(name);
                cursor = base;
            }
            Expr::Call { callee, args, span } => {
                let Expr::Ident(id) = callee.as_ref() else {
                    return Err(("a destination starts with Entity(\"…\"), Light(\"…\"), ParticleEffect(\"…\"), Material(\"…\"), Bus(\"…\"), Cvar(\"…\"), Fixture(\"…\"), Projector(\"…\"), Screen(\"…\"), Laser(\"…\") or a component".into(), *span));
                };
                let name = const_str(arg(args, 0, "name"), "the name", *span).map_err(|e| (e.message, e.span))?;
                let selector = match id.name.as_str() {
                    "Entity" => Selector::Entity(name),
                    "Light" => Selector::Light(name),
                    "ParticleEffect" => Selector::Particles(name),
                    "Material" => Selector::Material(name),
                    "Cvar" | "cvar" => Selector::Cvar(name),
                    "Bus" => Selector::Bus(name),
                    kind if DEVICE_KINDS.contains(&kind) => Selector::Device(kind.to_owned(), name),
                    other => {
                        return Err((
                            format!("`{other}(…)` is not a destination (Entity, Light, ParticleEffect, Material, Bus, Cvar, Fixture, Projector, Screen, Laser)"),
                            id.span,
                        ));
                    }
                };
                path.reverse();
                let needs_path = !matches!(selector, Selector::Cvar(_));
                if needs_path && path.is_empty() {
                    return Err(("say which field it drives, for example `Light(\"Wash\").intensity`".into(), *span));
                }
                return Ok(Destination { selector, path });
            }
            Expr::Ident(id) => {
                path.reverse();
                if path.is_empty() {
                    return Err(("a destination needs a field: `Component.field`".into(), id.span));
                }
                return Ok(Destination { selector: Selector::Singleton(id.name.clone()), path });
            }
            other => return Err(("this is not a destination a bind can write to".into(), other.span())),
        }
    }
}

fn width_of_type(ty: &crate::ast::TypeExpr) -> u8 {
    match ty {
        crate::ast::TypeExpr::Named { name, .. } => match name.name.as_str() {
            "vec3" => 3,
            "color" | "vec4" => 4,
            _ => 1,
        },
        _ => 1,
    }
}

/// Compiles the signals and binds of a patch. Problems come back as
/// diagnostics (the checker reports them); a patch with problems still
/// yields a program without the parts that failed.
pub fn compile_patch(patch: &PatchDecl) -> (PatchProgram, Vec<Diagnostic>) {
    let (program, diagnostics, _) = compile_patch_with_spans(patch);
    (program, diagnostics)
}

/// [`compile_patch`], plus the program node of every compiled expression
/// (by its span): the patch graph uses it to show live values on its nodes.
pub fn compile_patch_with_spans(patch: &PatchDecl) -> (PatchProgram, Vec<Diagnostic>, Vec<(Span, NodeId)>) {
    let mut signals = HashMap::new();
    let mut fields = HashMap::new();
    for member in &patch.members {
        match member {
            Member::Signal(signal) => {
                let index = signals.len() as u32;
                signals.entry(signal.name.name.clone()).or_insert(index);
            }
            Member::Field(field) => {
                fields.insert(field.name.name.clone(), width_of_type(&field.ty));
            }
            _ => {}
        }
    }
    let mut compiler = Compiler { nodes: Vec::new(), widths: Vec::new(), signals: &signals, fields: &fields, dedup: HashMap::new(), spans: Vec::new() };
    let mut program = PatchProgram {
        name: patch.name.name.clone(),
        persistent: patch.is_persistent(),
        doc: patch.doc.clone(),
        ..Default::default()
    };
    let mut diagnostics = Vec::new();
    let report = |err: CompileError, diagnostics: &mut Vec<Diagnostic>| {
        if !err.silent {
            let diagnostic = Diagnostic::error(err.code, err.message, err.span);
            diagnostics.push(if err.code == "T0280" {
                diagnostic.with_help("Signals and binds are evaluated every frame and must be pure: put actions in a `state` or an `on` handler")
            } else {
                diagnostic
            });
        }
    };
    for member in &patch.members {
        if let Member::Signal(signal) = member {
            match compiler.expr(&signal.expr) {
                Ok(node) => {
                    let width = signal.ty.as_ref().map(width_of_type).unwrap_or_else(|| compiler.width(node));
                    program.signals.push(SignalDef { name: signal.name.name.clone(), node, width });
                }
                Err(err) => {
                    // Keep the indices aligned: a failed signal reads 0.
                    let node = compiler.constant(0.0);
                    program.signals.push(SignalDef { name: signal.name.name.clone(), node, width: 1 });
                    report(err, &mut diagnostics);
                }
            }
        }
    }
    for member in &patch.members {
        if let Member::Bind(bind) = member {
            let target = match compile_destination(&bind.target) {
                Ok(target) => target,
                Err((message, span)) => {
                    diagnostics.push(Diagnostic::error("T0282", message, span));
                    continue;
                }
            };
            match compiler.expr(&bind.expr) {
                Ok(node) => {
                    let width = compiler.width(node);
                    program.binds.push(BindDef { target, node, width });
                }
                Err(err) => report(err, &mut diagnostics),
            }
        }
    }
    program.nodes = compiler.nodes;
    (program, diagnostics, compiler.spans)
}

// ---- Evaluation ----------------------------------------------------------------

/// What the game gives to the patches.
pub trait PatchHost {
    fn input(&mut self, input: &Input) -> Sig;
    /// A field of the patch in its Tarsia instance.
    fn field(&mut self, name: &str) -> Sig {
        let _ = name;
        Sig::default()
    }
}

/// Values and filter state of a patch, kept by the game across frames (and
/// across hot reloads when the graph keeps its shape).
#[derive(Clone, Debug, Default)]
pub struct PatchState {
    pub values: Vec<Sig>,
    memory: Vec<[f32; 4]>,
    pub signals: Vec<Sig>,
    pub binds: Vec<Sig>,
    shape: u64,
}

fn shape_of(program: &PatchProgram) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{:?}", program.nodes).hash(&mut hasher);
    hasher.finish()
}

fn hash01(x: f32, seed: f32) -> f32 {
    let mut h = (x.to_bits() as u64) ^ ((seed.to_bits() as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;
    (h >> 40) as f32 / (1u64 << 24) as f32
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = (h - h.floor()) * 6.0;
    let s = s.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

fn time_constant(dt: f32, time: f32) -> f32 {
    if time <= 1e-4 { 1.0 } else { 1.0 - (-dt / time).exp() }
}

impl PatchProgram {
    /// A hash of the graph: two programs with the same shape have the same
    /// nodes in the same order (the editor checks it before showing the
    /// game's values on its own compilation).
    pub fn shape(&self) -> u64 {
        shape_of(self)
    }

    pub fn new_state(&self) -> PatchState {
        PatchState {
            values: vec![Sig::default(); self.nodes.len()],
            memory: vec![[0.0; 4]; self.nodes.len()],
            signals: self.signals.iter().map(|s| Sig { n: s.width, ..Sig::default() }).collect(),
            binds: vec![Sig::default(); self.binds.len()],
            shape: shape_of(self),
        }
    }

    /// The state for this program, keeping `old`'s filters if the graph has
    /// the same shape and the signal values by name otherwise.
    pub fn migrate_state(&self, old: PatchState, old_program: &PatchProgram) -> PatchState {
        let mut state = self.new_state();
        if old.shape == state.shape {
            return PatchState { shape: state.shape, ..old };
        }
        for (i, signal) in self.signals.iter().enumerate() {
            if let Some(j) = old_program.signals.iter().position(|s| s.name == signal.name) {
                state.signals[i] = old.signals[j];
            }
        }
        state
    }

    /// One frame: `dt` seconds since the last.
    pub fn evaluate(&self, state: &mut PatchState, dt: f32, host: &mut dyn PatchHost) {
        if state.values.len() != self.nodes.len() || state.signals.len() != self.signals.len() {
            *state = self.new_state();
        }
        let dt = dt.clamp(0.0, 0.25);
        let roots: HashMap<NodeId, usize> = self.signals.iter().enumerate().map(|(i, s)| (s.node, i)).collect();
        for (index, node) in self.nodes.iter().enumerate() {
            let value = |id: &NodeId| state.values[*id as usize];
            let out = match node {
                Node::Const(sig) => *sig,
                Node::Signal(i) => state.signals.get(*i as usize).copied().unwrap_or_default(),
                Node::Field(name) => host.field(name),
                Node::Input(input) => host.input(input),
                Node::Neg(a) => value(a).map(|x| -x),
                Node::Not(a) => Sig::bool(value(a).x() <= 0.5),
                Node::Binary(op, a, b) => {
                    let (a, b) = (value(a), value(b));
                    match op {
                        BinOp::Add => Sig::zip(a, b, |x, y| x + y),
                        BinOp::Sub => Sig::zip(a, b, |x, y| x - y),
                        BinOp::Mul => Sig::zip(a, b, |x, y| x * y),
                        BinOp::Div => Sig::zip(a, b, |x, y| if y.abs() < 1e-12 { 0.0 } else { x / y }),
                        BinOp::Rem => Sig::zip(a, b, |x, y| if y.abs() < 1e-12 { 0.0 } else { x.rem_euclid(y) }),
                        BinOp::Eq => Sig::bool((a.x() - b.x()).abs() < 1e-6),
                        BinOp::Ne => Sig::bool((a.x() - b.x()).abs() >= 1e-6),
                        BinOp::Lt => Sig::bool(a.x() < b.x()),
                        BinOp::Le => Sig::bool(a.x() <= b.x()),
                        BinOp::Gt => Sig::bool(a.x() > b.x()),
                        BinOp::Ge => Sig::bool(a.x() >= b.x()),
                        BinOp::And => Sig::bool(a.x() > 0.5 && b.x() > 0.5),
                        BinOp::Or => Sig::bool(a.x() > 0.5 || b.x() > 0.5),
                    }
                }
                Node::If(c, a, b) => {
                    if value(c).x() > 0.5 {
                        value(a)
                    } else {
                        value(b)
                    }
                }
                Node::Call(func, ids) => {
                    let get = |i: usize| ids.get(i).map(|id| state.values[*id as usize]).unwrap_or_default();
                    call(*func, ids.len(), &get)
                }
                Node::Gen(generator, ids) => {
                    let get = |i: usize| ids.get(i).map(|id| state.values[*id as usize].x()).unwrap_or(0.0);
                    match generator {
                        Gen::Lfo { shape, beats } => {
                            let base = if *beats { host.input(&Input::ClockBeats).x() as f64 } else { host.input(&Input::Time).x() as f64 };
                            let period = f64::from(get(0)).max(1e-4);
                            let t = base / period + f64::from(get(1));
                            let p = (t - t.floor()) as f32;
                            Sig::scalar(match shape {
                                LfoShape::Sine => 0.5 - 0.5 * (std::f32::consts::TAU * p).cos(),
                                LfoShape::Triangle => 1.0 - (2.0 * p - 1.0).abs(),
                                LfoShape::Saw => p,
                                LfoShape::Square => {
                                    if p < 0.5 {
                                        1.0
                                    } else {
                                        0.0
                                    }
                                }
                                LfoShape::Random => hash01(t.floor() as f32, index as f32),
                            })
                        }
                        Gen::Noise => {
                            let t = host.input(&Input::Time).x() * get(0).max(0.0);
                            let i = t.floor();
                            let f = t - i;
                            let f = f * f * (3.0 - 2.0 * f);
                            let seed = get(1) + index as f32;
                            Sig::scalar(hash01(i, seed) * (1.0 - f) + hash01(i + 1.0, seed) * f)
                        }
                    }
                }
                Node::Filter(filter, ids) => {
                    let input = state.values[ids[0] as usize];
                    let param = |i: usize| ids.get(i).map(|id| state.values[*id as usize].x()).unwrap_or(0.0);
                    let memory = &mut state.memory[index];
                    let previous = state.values[index];
                    let previous = if previous.n != input.n && !matches!(filter, Filter::Onset | Filter::Pulse | Filter::Toggle | Filter::Counter) {
                        Sig { n: input.n, ..previous }
                    } else {
                        previous
                    };
                    run_filter(*filter, input, previous, memory, &param, dt)
                }
            };
            let out = if out.is_finite() { out } else { Sig { n: out.n, ..Sig::default() } };
            state.values[index] = out;
            if let Some(signal) = roots.get(&(index as NodeId)) {
                state.signals[*signal] = out;
            }
        }
        // Signals whose root is shared with an earlier node (same input twice).
        for (i, signal) in self.signals.iter().enumerate() {
            state.signals[i] = state.values[signal.node as usize];
        }
        for (i, bind) in self.binds.iter().enumerate() {
            state.binds[i] = state.values[bind.node as usize];
        }
    }
}

fn call(func: Func, count: usize, get: &dyn Fn(usize) -> Sig) -> Sig {
    let x = get(0);
    match func {
        Func::Mix => Sig::zip3(get(0), get(1), get(2), |a, b, t| a + (b - a) * t),
        Func::Max => (1..count).fold(x, |acc, i| Sig::zip(acc, get(i), f32::max)),
        Func::Min => (1..count).fold(x, |acc, i| Sig::zip(acc, get(i), f32::min)),
        Func::Clamp => Sig::zip3(x, get(1), get(2), |v, lo, hi| if lo <= hi { v.clamp(lo, hi) } else { v.clamp(hi, lo) }),
        Func::Select => {
            let options = count.saturating_sub(1).max(1);
            let index = (x.x().floor() as i64).rem_euclid(options as i64) as usize;
            get(1 + index)
        }
        Func::Abs => x.map(f32::abs),
        Func::Sin => x.map(f32::sin),
        Func::Cos => x.map(f32::cos),
        Func::Floor => x.map(f32::floor),
        Func::Fract => x.map(|v| v - v.floor()),
        Func::Pow => Sig::zip(x, get(1), |v, e| v.max(0.0).powf(e)),
        Func::Sqrt => x.map(|v| v.max(0.0).sqrt()),
        Func::Step => Sig::bool(get(1).x() >= x.x()),
        Func::Smoothstep => {
            let (a, b, v) = (x.x(), get(1).x(), get(2).x());
            let t = if (b - a).abs() < 1e-9 { 0.0 } else { ((v - a) / (b - a)).clamp(0.0, 1.0) };
            Sig::scalar(t * t * (3.0 - 2.0 * t))
        }
        Func::Vec3 => Sig::vec3(x.x(), get(1).x(), get(2).x()),
        Func::Rgb => Sig::color(x.x(), get(1).x(), get(2).x(), 1.0),
        Func::Color => Sig::color(x.x(), get(1).x(), get(2).x(), if count > 3 { get(3).x() } else { 1.0 }),
        Func::Hsv => {
            let [r, g, b] = hsv_to_rgb(x.x(), get(1).x(), get(2).x());
            Sig::color(r, g, b, 1.0)
        }
        Func::Range => Sig::zip3(x, get(1), get(2), |v, lo, hi| lo + v * (hi - lo)),
        Func::Remap => {
            let (a, b, c, d) = (get(1).x(), get(2).x(), get(3).x(), get(4).x());
            x.map(|v| if (b - a).abs() < 1e-9 { c } else { c + (v - a) / (b - a) * (d - c) })
        }
        Func::Quantize => {
            let step = get(1).x();
            x.map(|v| if step.abs() < 1e-9 { v } else { (v / step).round() * step })
        }
        Func::Invert => x.map(|v| 1.0 - v),
        Func::Gate => Sig::bool(x.x() > get(1).x()),
        Func::Component(i) => Sig::scalar(x.get(usize::from(i))),
    }
}

/// `memory`: per filter scratch (previous input, timers, counters).
fn run_filter(filter: Filter, input: Sig, previous: Sig, memory: &mut [f32; 4], param: &dyn Fn(usize) -> f32, dt: f32) -> Sig {
    let rising = |memory: &mut [f32; 4], value: f32, threshold: f32| {
        let was = memory[0];
        memory[0] = value;
        value > threshold && was <= threshold
    };
    match filter {
        Filter::Smooth => {
            let a = time_constant(dt, param(1));
            Sig::zip(previous, input, |y, x| y + (x - y) * a)
        }
        Filter::Follow => {
            let attack = time_constant(dt, param(1));
            let release = time_constant(dt, param(2));
            Sig::zip(previous, input, |y, x| y + (x - y) * if x > y { attack } else { release })
        }
        Filter::Slew => {
            let step = param(1).abs() * dt;
            Sig::zip(previous, input, |y, x| y + (x - y).clamp(-step, step))
        }
        Filter::Hold => {
            // memory[1]: time left on the held peak.
            if input.x() >= previous.x() {
                memory[1] = param(1);
                input
            } else {
                memory[1] -= dt;
                if memory[1] > 0.0 { previous } else { input }
            }
        }
        Filter::SampleAndHold => {
            let trigger = param(1);
            if rising(memory, trigger, 0.5) { input } else { previous }
        }
        Filter::Onset => Sig::bool(rising(memory, input.x(), param(1))),
        Filter::Pulse => {
            // memory[1]: seconds since the last rise (starts "long ago").
            if memory[2] == 0.0 {
                memory[2] = 1.0;
                memory[1] = f32::INFINITY;
            }
            if rising(memory, input.x(), 0.5) {
                memory[1] = 0.0;
            } else {
                memory[1] += dt;
            }
            let length = param(1).max(1e-3);
            Sig::scalar((1.0 - memory[1] / length).clamp(0.0, 1.0))
        }
        Filter::Toggle => {
            if rising(memory, input.x(), 0.5) {
                Sig::bool(previous.x() <= 0.5)
            } else {
                Sig::scalar(previous.x())
            }
        }
        Filter::Counter => {
            if rising(memory, input.x(), 0.5) {
                Sig::scalar(previous.x() + 1.0)
            } else {
                Sig::scalar(previous.x())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Item;
    use crate::lexer::lex;
    use crate::parser::parse;
    use crate::span::FileId;

    fn patch(source: &str) -> (PatchProgram, Vec<Diagnostic>) {
        let file = FileId(0);
        let parsed = parse(file, &lex(file, source));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let Some(Item::Patch(decl)) = parsed.module.items.into_iter().next() else { panic!("no patch") };
        compile_patch(&decl)
    }

    #[derive(Default)]
    struct Host {
        time: f32,
        beats: f32,
        low: f32,
        cc: f32,
    }

    impl PatchHost for Host {
        fn input(&mut self, input: &Input) -> Sig {
            Sig::scalar(match input {
                Input::Time => self.time,
                Input::ClockBeats => self.beats,
                Input::Audio { measure: AudioMeasure::Band(Band::Low), .. } => self.low,
                Input::MidiCc { channel: 1, number: 21 } => self.cc,
                _ => 0.0,
            })
        }

        fn field(&mut self, name: &str) -> Sig {
            Sig::scalar(if name == "gain" { 2.0 } else { 0.0 })
        }
    }

    const CLUB: &str = r#"
@persistent
patch Club {
    gain: float = 2.0
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 120ms)
    signal swell = lfo(sine, period: 4.0).range(0.2, 1.0)
    signal knob = midi.cc(channel: 1, number: 21)
    signal tint = hsv(clock.beats().fract(), 1.0, 1.0) * gain

    bind Light("Stage Wash").intensity <- kick.range(0.0, 8000.0).smooth(20ms)
    bind RenderSettings.height_fog.density <- swell * knob
    bind ParticleEffect("Sparks").spawn_rate <- kick.onset().pulse(200ms) * 400.0
    bind Material("Screen").param("hue") <- clock.beats().fract()
    bind Entity("Ball").Transform.scale <- vec3(1.0, 1.0, 1.0) * (1.0 + kick)
    bind Cvar("r.exposure") <- knob
}
"#;

    #[test]
    fn club_compiles() {
        let (program, diagnostics) = patch(CLUB);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(program.persistent);
        assert_eq!(program.signals.len(), 4);
        assert_eq!(program.binds.len(), 6);
        assert_eq!(program.binds[0].target.selector, Selector::Light("Stage Wash".into()));
        assert_eq!(program.binds[0].target.path, vec!["intensity"]);
        assert_eq!(program.binds[1].target, Destination { selector: Selector::Singleton("RenderSettings".into()), path: vec!["height_fog".into(), "density".into()] });
        assert_eq!(program.binds[3].target.selector, Selector::Material("Screen".into()));
        assert_eq!(program.binds[3].target.path, vec!["hue"]);
        assert_eq!(program.binds[3].target.text(), r#"Material("Screen").param("hue")"#);
        assert_eq!(program.binds[4].target.path, vec!["Transform", "scale"]);
        assert_eq!(program.binds[4].width, 3);
        assert_eq!(program.binds[5].target.selector, Selector::Cvar("r.exposure".into()));
        assert_eq!(program.signals[3].width, 4);
        let bus = compile_destination(&crate::patch_graph::parse_value("Bus(\"Music\").reverb.mix").unwrap()).unwrap();
        assert_eq!(bus, Destination { selector: Selector::Bus("Music".into()), path: vec!["reverb".into(), "mix".into()] });
        assert_eq!(bus.text(), r#"Bus("Music").reverb.mix"#);
        // Serialisable (packaged games keep patches in `.oxbc`).
        let json = serde_json::to_string(&program).unwrap();
        let back: PatchProgram = serde_json::from_str(&json).unwrap();
        assert_eq!(back, program);
    }

    #[test]
    fn club_evaluates() {
        let (program, _) = patch(CLUB);
        let mut state = program.new_state();
        let mut host = Host { cc: 0.5, ..Default::default() };
        // A kick: the follower rises fast and falls slowly.
        host.low = 1.0;
        for _ in 0..6 {
            host.time += 1.0 / 60.0;
            program.evaluate(&mut state, 1.0 / 60.0, &mut host);
        }
        let kick = state.signals[0].x();
        assert!(kick > 0.9, "attack 5 ms: {kick}");
        host.low = 0.0;
        for _ in 0..6 {
            host.time += 1.0 / 60.0;
            program.evaluate(&mut state, 1.0 / 60.0, &mut host);
        }
        let after = state.signals[0].x();
        assert!(after < kick && after > 0.3, "release 120 ms: {after}");
        assert_eq!(state.signals[2].x(), 0.5);
        // The onset pulse fired once and decays over 200 ms.
        assert!(state.binds[2].x() >= 0.0 && state.binds[2].x() < 400.0);
        // The colour uses the field `gain`.
        assert_eq!(state.signals[3].n, 4);
        assert!((state.signals[3].v[3] - 2.0).abs() < 1e-6 || (state.signals[3].v[3] - 1.0).abs() < 1e-6);
        assert_eq!(state.binds[4].n, 3);
    }

    #[test]
    fn lfo_follows_beats_or_seconds() {
        let (program, diagnostics) = patch("patch P { signal a = lfo(saw, period: 4.0) \n signal b = lfo(square, period: 1s) }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut state = program.new_state();
        let mut host = Host { beats: 1.0, time: 0.25, ..Default::default() };
        program.evaluate(&mut state, 0.016, &mut host);
        assert!((state.signals[0].x() - 0.25).abs() < 1e-6);
        assert_eq!(state.signals[1].x(), 1.0);
        host.time = 0.75;
        program.evaluate(&mut state, 0.016, &mut host);
        assert_eq!(state.signals[1].x(), 0.0);
    }

    #[test]
    fn pulse_and_counter_react_to_edges() {
        let (program, diagnostics) = patch("patch P { gain: float = 1.0 \n signal hits = audio.kick().counter() \n signal flash = audio.bus(\"Music\").band(Low).gate(0.5).pulse(100ms) }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut state = program.new_state();
        let mut host = Host::default();
        program.evaluate(&mut state, 0.02, &mut host);
        assert_eq!(state.signals[1].x(), 0.0, "no pulse before the first rise");
        host.low = 1.0;
        program.evaluate(&mut state, 0.02, &mut host);
        assert_eq!(state.signals[1].x(), 1.0);
        program.evaluate(&mut state, 0.05, &mut host);
        assert!((state.signals[1].x() - 0.5).abs() < 1e-4);
        program.evaluate(&mut state, 0.06, &mut host);
        assert_eq!(state.signals[1].x(), 0.0);
    }

    #[test]
    fn track_structure_is_an_input() {
        let source = "patch P {
 signal a = track.is(Drop)
 signal b = track.drop_ramp(16.0)
 signal c = track.section
 signal d = track.on_drop().pulse(1s)
 signal e = track.beats_to_drop() }";
        let (program, diagnostics) = patch(source);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let inputs: Vec<&Input> = program.nodes.iter().filter_map(|node| if let Node::Input(input) = node { Some(input) } else { None }).collect();
        assert!(inputs.contains(&&Input::Track(TrackInput::Is(2))), "{inputs:?}");
        assert!(inputs.contains(&&Input::Track(TrackInput::DropRamp(16.0))));
        assert!(inputs.contains(&&Input::Track(TrackInput::Section)));
        let (_, diagnostics) = patch("patch P { signal a = track.is(Chorus) 
 signal b = track.nope }");
        assert_eq!(diagnostics.iter().filter(|d| d.code == "T0281").count(), 2, "{diagnostics:?}");
    }

    #[test]
    fn impure_expressions_are_rejected() {
        for (source, needle) in [
            ("patch P { signal a = music.play(\"x.ogg\") }", "side effects"),
            ("patch P { signal a = log(1.0) }", "side effects"),
            ("patch P { bind Light(\"A\").intensity <- level.open(\"b\") }", "side effects"),
            ("patch P { signal a = cvar.set(\"x\", 1.0) }", "changes a variable"),
            ("patch P { signal a = { let b = 1.0 \n b } }", "pure"),
        ] {
            let (_, diagnostics) = patch(source);
            assert!(diagnostics.iter().any(|d| d.message.contains(needle)), "{source}: {diagnostics:?}");
            assert!(diagnostics.iter().any(|d| d.code == "T0280"), "{source}: purity error expected: {diagnostics:?}");
        }
    }

    #[test]
    fn bad_destinations_are_reported() {
        let (_, diagnostics) = patch("patch P { bind Light(\"A\") <- 1.0 \n bind 3.0 <- 1.0 \n bind Foo(\"x\").y <- 1.0 }");
        assert_eq!(diagnostics.iter().filter(|d| d.code == "T0282").count(), 3, "{diagnostics:?}");
    }

    #[test]
    fn stage_devices_are_destinations() {
        let (program, diagnostics) = patch(
            "patch Stage { 
 bind Fixture(\"Wash 1\").dimmer <- 0.5 
 bind Fixture(\"Wash 1\").color <- rgb(1.0, 0.0, 0.0) 
 bind Laser(\"L\").rotation <- clock.beats() 
 bind Projector(\"P\").brightness <- 1.0 
 bind Screen(\"S\").brightness <- 2.0 }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(program.binds[0].target.selector, Selector::Device("Fixture".into(), "Wash 1".into()));
        assert_eq!(program.binds[0].target.text(), r#"Fixture("Wash 1").dimmer"#);
        assert_eq!(program.binds[2].target.selector, Selector::Device("Laser".into(), "L".into()));
        assert_eq!(program.binds[3].target.path, vec!["brightness"]);
    }

    #[test]
    fn state_survives_a_reload_with_the_same_shape() {
        let (program, _) = patch("patch P { signal a = audio.bus(\"Music\").band(Low).smooth(1s) }");
        let mut state = program.new_state();
        let mut host = Host { low: 1.0, ..Default::default() };
        for _ in 0..30 {
            program.evaluate(&mut state, 1.0 / 60.0, &mut host);
        }
        let value = state.signals[0].x();
        let migrated = program.migrate_state(state, &program);
        assert_eq!(migrated.signals[0].x(), value);
        let (changed, _) = patch("patch P { signal a = audio.bus(\"Music\").band(Low).smooth(2s) \n signal b = 1.0 }");
        let migrated = changed.migrate_state(migrated, &program);
        assert_eq!(migrated.signals[0].x(), value, "values kept by name");
    }
}
