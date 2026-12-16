//! The node graph of a Live patch, as a **view of its `.ox` text**
//! (`docs/live.md`, "The graph as a view").
//!
//! The text is the only truth. [`PatchGraph::build`] draws the declarative
//! members of a `patch` as nodes and wires:
//!
//! - every `signal` is a node with one input (`value`) and one output, read
//!   by name elsewhere: a wire from a signal is a reference to its name;
//! - every `bind` is a node with the destination as a property and one input;
//! - every plain field (`gain: float = 1.0`) is a node with an output;
//! - the expressions behind those inputs are split into nodes: inputs
//!   (`audio.*`, `clock.*`, `midi.*`, `osc.*`, …), generators (`lfo`,
//!   `noise`), functions, mappings and filters (`.range`, `.smooth`, …),
//!   operators. Literal constants are values on the pins, not nodes;
//! - everything else (states, handlers, `fn`, `task`) is a closed code node,
//!   edited as text only.
//!
//! Members keep their position in `@node(x, y)`; members without it, and
//! all expression nodes, are laid out automatically (an expression tree sits
//! to the left of the member that owns it).
//!
//! Edits ([`GraphEdit`]) never print the file again: [`apply`] turns them
//! into replacements of the spans that change, so comments and formatting
//! survive, and refuses an edit that would break the text.
//!
//! Node ids are paths, readable by people and by the control API:
//! `s:kick` (signal), `b:3` (fourth bind), `f:gain` (field), `c:0` (code),
//! and `s:kick/value/in` for the expression at pin `in` of the expression at
//! pin `value` of `kick`. They are stable as long as the text keeps its shape.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::ast::{BinaryOp, CallArg, Expr, Member, Module, PatchDecl, UnaryOp};
use crate::lexer::{TokenKind, lex};
use crate::parser::parse;
use crate::span::{FileId, LineIndex, Span};

/// Width of a node on the canvas, in graph units (pixels at zoom 1).
pub const NODE_WIDTH: f32 = 200.0;
pub const HEADER: f32 = 26.0;
pub const ROW: f32 = 22.0;
pub const PADDING: f32 = 8.0;
const GAP_X: f32 = 60.0;
const GAP_Y: f32 = 20.0;
/// Lines of a code member shown on its node.
const CODE_LINES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Signal,
    Bind,
    Field,
    Code,
    Input,
    Generator,
    Math,
    Mapping,
    Filter,
    Color,
    Operator,
    /// An expression the graph cannot split: shown as text.
    Expression,
}

impl NodeKind {
    /// The group of the node search and the colour of the header.
    pub fn category(self) -> &'static str {
        match self {
            Self::Signal | Self::Bind | Self::Field => "Patch",
            Self::Code => "Code",
            Self::Input => "Inputs",
            Self::Generator => "Generators",
            Self::Math => "Math",
            Self::Mapping => "Mappings",
            Self::Filter => "Filters",
            Self::Color => "Colors",
            Self::Operator => "Operators",
            Self::Expression => "Expressions",
        }
    }

    pub fn is_member(self) -> bool {
        matches!(self, Self::Signal | Self::Bind | Self::Field | Self::Code)
    }
}

/// A parameter of a library node.
#[derive(Clone, Copy, Debug)]
pub struct ParamDef {
    pub name: &'static str,
    /// Text written when the parameter is missing (empty: optional, no default).
    pub default: &'static str,
    /// A constant written in the text (bus name, band, shape): a property,
    /// not a pin a wire can reach.
    pub prop: bool,
}

const fn pin(name: &'static str, default: &'static str) -> ParamDef {
    ParamDef { name, default, prop: false }
}

const fn prop(name: &'static str, default: &'static str) -> ParamDef {
    ParamDef { name, default, prop: true }
}

/// A node of the library: what the search offers and how it is written.
#[derive(Clone, Copy, Debug)]
pub struct OpDef {
    /// `lfo`, `.smooth` (a method), `audio.band`, `add`, `signal`.
    pub op: &'static str,
    pub title: &'static str,
    pub kind: NodeKind,
    /// The value the method is called on: pin `in`.
    pub receiver: bool,
    /// Takes any number of values (`max`, `min`, `select`).
    pub variadic: bool,
    pub params: &'static [ParamDef],
    /// The code of a new node; `{name}` is the text of a pin or property.
    pub template: &'static str,
    pub description: &'static str,
}

macro_rules! op {
    ($op:literal, $title:literal, $kind:ident, [$($param:expr),*], $template:literal, $description:literal) => {
        OpDef { op: $op, title: $title, kind: NodeKind::$kind, receiver: false, variadic: false, params: &[$($param),*], template: $template, description: $description }
    };
    (method $op:literal, $title:literal, $kind:ident, [$($param:expr),*], $template:literal, $description:literal) => {
        OpDef { op: $op, title: $title, kind: NodeKind::$kind, receiver: true, variadic: false, params: &[$($param),*], template: $template, description: $description }
    };
    (variadic $op:literal, $title:literal, $kind:ident, [$($param:expr),*], $template:literal, $description:literal) => {
        OpDef { op: $op, title: $title, kind: NodeKind::$kind, receiver: false, variadic: true, params: &[$($param),*], template: $template, description: $description }
    };
}

const BUS: ParamDef = prop("bus", "\"Music\"");

/// Every node the graph can create (and recognise).
pub static LIBRARY: &[OpDef] = &[
    op!("signal", "Signal", Signal, [pin("value", "0.0")], "0.0", "A named value computed every frame. Other nodes read it by name."),
    op!("bind", "Bind", Bind, [prop("target", "Light(\"Light\").intensity"), pin("value", "0.0")], "0.0", "Writes a value into the level every frame: a light, a material, a particle effect, a console variable, an audio bus."),
    op!("field", "Field", Field, [prop("default", "1.0")], "1.0", "A value of the patch that states and handlers can change; signals read it."),
    // Inputs
    op!("audio.level", "Audio Level", Input, [BUS], "audio.bus({bus}).level()", "Loudness (RMS) of a mixer bus, 0..1."),
    op!("audio.peak", "Audio Peak", Input, [BUS], "audio.bus({bus}).peak()", "Peak level of a mixer bus, 0..1."),
    op!("audio.band", "Audio Band", Input, [BUS, prop("band", "Low")], "audio.bus({bus}).band({band})", "Level of the low (kick, bass), mid or high band of a bus, 0..1."),
    op!("audio.spectrum", "Audio Spectrum", Input, [BUS, prop("index", "0")], "audio.bus({bus}).spectrum({index})", "One of 16 logarithmic bands of a bus (0 = 30 Hz, 15 = 16 kHz), 0..1."),
    op!("audio.onset", "Audio Hit", Input, [BUS, prop("band", "")], "audio.bus({bus}).onset()", "1 on the frame of a hit (onset), overall or in one band."),
    op!("audio.kick", "Kick", Input, [BUS], "audio.bus({bus}).kick()", "1 on the frame of a hit in the low band."),
    op!("audio.bpm", "Estimated Tempo", Input, [], "audio.bpm()", "The tempo the analysis hears, in BPM (0 if unknown)."),
    op!("clock.beats", "Clock Beats", Input, [], "clock.beats()", "Position of the musical clock, in beats."),
    op!("clock.bar", "Clock Bar", Input, [], "clock.bar()", "The bar of the clock, from 0."),
    op!("clock.beat", "Beat in Bar", Input, [], "clock.beat()", "The beat inside the bar, from 0."),
    op!("clock.bpm", "Clock Tempo", Input, [], "clock.bpm()", "Tempo of the clock, in BPM."),
    op!("clock.phase", "Clock Phase", Input, [prop("division", "1.0")], "clock.phase({division})", "0..1 inside a span of beats (4 = one bar in 4/4)."),
    op!("clock.on_beat", "On Beat", Input, [prop("division", "1.0")], "clock.on_beat({division})", "1 on the frame the clock crosses a multiple of the division."),
    op!("track.section", "Track Section", Input, [], "track.section()", "Kind of the current section of the analysed track: Intro 0, Build-up 1, Drop 2, Break 3, Outro 4 (-1 without one)."),
    op!("track.is", "In Section", Input, [prop("kind", "Drop")], "track.is({kind})", "1 while the current section is of a kind (Intro, Build, Drop, Break, Outro)."),
    op!("track.progress", "Section Progress", Input, [], "track.progress()", "0..1 through the current section."),
    op!("track.beats_to_next", "Beats to Next Section", Input, [], "track.beats_to_next()", "Beats to the next section."),
    op!("track.beats_to_drop", "Beats to Drop", Input, [], "track.beats_to_drop()", "Beats to the next drop (9999 when none comes)."),
    op!("track.drop_ramp", "Drop Ramp", Input, [prop("beats", "16.0")], "track.drop_ramp({beats})", "0 → 1 over the last beats before the next drop: the tension of a build-up."),
    op!("track.on_drop", "On Drop", Input, [], "track.on_drop()", "1 on the frame a drop starts."),
    op!("track.on_section", "On Section", Input, [], "track.on_section()", "1 on the frame a section starts."),
    op!("track.energy", "Track Energy", Input, [], "track.energy()", "Loudness of the track around now, 0..1, from its analysis."),
    op!("on_beat", "On Beat", Input, [prop("division", "1.0")], "on_beat({division})", "1 on the frame the clock crosses a multiple of the division."),
    op!("midi.cc", "MIDI CC", Input, [prop("channel", "1"), prop("number", "1")], "midi.cc(channel: {channel}, number: {number})", "A control change of a MIDI controller, 0..1."),
    op!("midi.note", "MIDI Note", Input, [prop("channel", "1"), prop("note", "60")], "midi.note(channel: {channel}, note: {note})", "Velocity of a held MIDI note, 0..1."),
    op!("midi.bend", "Pitch Bend", Input, [prop("channel", "1")], "midi.bend(channel: {channel})", "Pitch bend, −1..1."),
    op!("midi.control", "Learnt Control", Input, [prop("name", "\"Knob\"")], "midi.control({name})", "A MIDI or OSC control named with MIDI Learn in the Live panel."),
    op!("osc.get", "OSC Value", Input, [prop("address", "\"/fader/1\""), prop("index", "0")], "osc.get({address}, {index})", "An argument of the last OSC message at an address."),
    op!("cvar.get", "Console Variable", Input, [prop("name", "\"r.exposure\"")], "cvar.get({name})", "The value of a console variable."),
    op!("time", "Time", Input, [], "time()", "Seconds since the game started."),
    // Generators
    op!("lfo", "LFO", Generator, [prop("shape", "sine"), pin("period", "1.0"), pin("phase", "0.0")], "lfo({shape}, period: {period})", "A wave 0..1: sine, triangle, saw, square or random. The period is in beats (a number) or seconds (2s)."),
    op!("noise", "Noise", Generator, [pin("speed", "1.0"), pin("seed", "0.0")], "noise(speed: {speed})", "Smooth random values 0..1, `speed` changes a second."),
    op!("ramp", "Ramp", Generator, [pin("period", "1.0")], "ramp(period: {period})", "A saw 0..1 over a period in beats."),
    op!("const", "Constant", Generator, [pin("value", "0.0")], "const({value})", "A fixed value."),
    // Math
    op!("mix", "Mix", Math, [pin("a", "0.0"), pin("b", "1.0"), pin("t", "0.5")], "mix({a}, {b}, {t})", "Blends from a (t = 0) to b (t = 1)."),
    op!(variadic "max", "Max", Math, [pin("a", "0.0"), pin("b", "0.0")], "max({a}, {b})", "The largest value."),
    op!(variadic "min", "Min", Math, [pin("a", "0.0"), pin("b", "0.0")], "min({a}, {b})", "The smallest value."),
    op!("clamp", "Clamp", Math, [pin("x", "0.0"), pin("min", "0.0"), pin("max", "1.0")], "clamp({x}, {min}, {max})", "Keeps x between min and max."),
    op!(variadic "select", "Select", Math, [pin("index", "0.0"), pin("a", "0.0"), pin("b", "1.0")], "select({index}, {a}, {b})", "Picks a value by index (0 = the first)."),
    op!("abs", "Abs", Math, [pin("x", "0.0")], "abs({x})", "The value without sign."),
    op!("sin", "Sin", Math, [pin("x", "0.0")], "sin({x})", "Sine of x (radians)."),
    op!("cos", "Cos", Math, [pin("x", "0.0")], "cos({x})", "Cosine of x (radians)."),
    op!("floor", "Floor", Math, [pin("x", "0.0")], "floor({x})", "Rounds down."),
    op!("fract", "Fract", Math, [pin("x", "0.0")], "fract({x})", "The part after the decimal point."),
    op!("sqrt", "Sqrt", Math, [pin("x", "0.0")], "sqrt({x})", "Square root."),
    op!("pow", "Power", Math, [pin("x", "0.0"), pin("e", "1.0")], "pow({x}, {e})", "x to the power e: a curve for 0..1 values."),
    op!("step", "Step", Math, [pin("edge", "0.5"), pin("x", "0.0")], "step({edge}, {x})", "1 when x is past the edge, else 0."),
    op!("smoothstep", "Smoothstep", Math, [pin("a", "0.0"), pin("b", "1.0"), pin("x", "0.0")], "smoothstep({a}, {b}, {x})", "A smooth 0..1 from a to b."),
    // Mappings (methods)
    op!(method ".range", "Range", Mapping, [pin("min", "0.0"), pin("max", "1.0")], "{in}.range({min}, {max})", "Maps 0..1 to min..max."),
    op!(method ".remap", "Remap", Mapping, [pin("in_min", "0.0"), pin("in_max", "1.0"), pin("out_min", "0.0"), pin("out_max", "1.0")], "{in}.remap({in_min}, {in_max}, {out_min}, {out_max})", "Maps one range to another."),
    op!(method ".clamp", "Clamp", Mapping, [pin("min", "0.0"), pin("max", "1.0")], "{in}.clamp({min}, {max})", "Keeps the value between min and max."),
    op!(method ".quantize", "Quantize", Mapping, [pin("step", "1.0")], "{in}.quantize({step})", "Rounds to steps."),
    op!(method ".invert", "Invert", Mapping, [], "{in}.invert()", "1 − value."),
    op!(method ".gate", "Gate", Mapping, [pin("threshold", "0.5")], "{in}.gate({threshold})", "1 above the threshold, else 0."),
    op!(method ".pow", "Power", Mapping, [pin("e", "1.0")], "{in}.pow({e})", "The value to a power: a curve for 0..1 values."),
    op!(method ".abs", "Abs", Mapping, [], "{in}.abs()", "The value without sign."),
    op!(method ".fract", "Fract", Mapping, [], "{in}.fract()", "The part after the decimal point."),
    op!(method ".floor", "Floor", Mapping, [], "{in}.floor()", "Rounds down."),
    op!(method ".sqrt", "Sqrt", Mapping, [], "{in}.sqrt()", "Square root."),
    // Filters (methods with memory)
    op!(method ".smooth", "Smooth", Filter, [pin("time", "0.1")], "{in}.smooth({time})", "Smooths changes over a time (100ms, 0.5s)."),
    op!(method ".follow", "Follow", Filter, [pin("attack", "0.01"), pin("release", "0.2")], "{in}.follow(attack: {attack}, release: {release})", "Envelope follower: rises in `attack`, falls in `release`."),
    op!(method ".slew", "Slew", Filter, [pin("rate", "1.0")], "{in}.slew({rate})", "Changes at most `rate` a second."),
    op!(method ".hold", "Hold", Filter, [pin("time", "0.2")], "{in}.hold({time})", "Keeps the peak for a time."),
    op!(method ".sample_and_hold", "Sample and Hold", Filter, [pin("trigger", "0.0")], "{in}.sample_and_hold({trigger})", "Takes the value when the trigger rises."),
    op!(method ".onset", "Onset", Filter, [pin("threshold", "0.5")], "{in}.onset({threshold})", "1 for one frame when the value rises past the threshold."),
    op!(method ".pulse", "Pulse", Filter, [pin("length", "0.2")], "{in}.pulse({length})", "On a rise, 1 falling to 0 over the length."),
    op!(method ".toggle", "Toggle", Filter, [], "{in}.toggle()", "Flips 0/1 on every rise."),
    op!(method ".counter", "Counter", Filter, [], "{in}.counter()", "Counts the rises."),
    // Colours and vectors
    op!("vec3", "Vector", Color, [pin("x", "0.0"), pin("y", "0.0"), pin("z", "0.0")], "vec3({x}, {y}, {z})", "Three values: a position, a scale, a rotation."),
    op!("rgb", "RGB", Color, [pin("r", "1.0"), pin("g", "1.0"), pin("b", "1.0")], "rgb({r}, {g}, {b})", "A colour from red, green and blue (linear)."),
    op!("hsv", "HSV", Color, [pin("h", "0.0"), pin("s", "1.0"), pin("v", "1.0")], "hsv({h}, {s}, {v})", "A colour from hue (0..1 is one turn), saturation and value."),
    op!("color", "Color", Color, [pin("r", "1.0"), pin("g", "1.0"), pin("b", "1.0"), pin("a", "1.0")], "color({r}, {g}, {b}, {a})", "A colour with alpha (linear)."),
    // Operators
    op!("add", "Add", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} + {b}", "a + b"),
    op!("sub", "Subtract", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} - {b}", "a − b"),
    op!("mul", "Multiply", Operator, [pin("a", "1.0"), pin("b", "1.0")], "{a} * {b}", "a × b"),
    op!("div", "Divide", Operator, [pin("a", "1.0"), pin("b", "1.0")], "{a} / {b}", "a ÷ b"),
    op!("rem", "Remainder", Operator, [pin("a", "0.0"), pin("b", "1.0")], "{a} % {b}", "The remainder of a ÷ b."),
    op!("lt", "Less", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} < {b}", "1 if a < b, else 0."),
    op!("le", "Less or Equal", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} <= {b}", "1 if a ≤ b, else 0."),
    op!("gt", "Greater", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} > {b}", "1 if a > b, else 0."),
    op!("ge", "Greater or Equal", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} >= {b}", "1 if a ≥ b, else 0."),
    op!("eq", "Equal", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} == {b}", "1 if a = b, else 0."),
    op!("ne", "Not Equal", Operator, [pin("a", "0.0"), pin("b", "0.0")], "{a} != {b}", "1 if a ≠ b, else 0."),
    op!("and", "And", Operator, [pin("a", "true"), pin("b", "true")], "{a} and {b}", "1 if both are on."),
    op!("or", "Or", Operator, [pin("a", "false"), pin("b", "false")], "{a} or {b}", "1 if either is on."),
    op!("neg", "Negate", Operator, [pin("x", "0.0")], "-{x}", "−x"),
    op!("not", "Not", Operator, [pin("x", "false")], "not {x}", "1 if x is off."),
    op!("if", "If", Operator, [pin("cond", "true"), pin("then", "1.0"), pin("else", "0.0")], "if {cond} { {then} } else { {else} }", "`then` while the condition is on, else `else`."),
];

pub fn find_op(op: &str) -> Option<&'static OpDef> {
    LIBRARY.iter().find(|def| def.op == op)
}

/// An input of a node: a wire can reach it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphPin {
    pub name: String,
    /// The constant written at this pin (source text), when no wire feeds it.
    pub value: Option<String>,
    /// What a missing parameter means.
    pub default: Option<String>,
    /// The node feeding this pin.
    pub source: Option<String>,
    /// Where the expression at this pin is written (none: the parameter is missing).
    #[serde(skip)]
    pub span: Option<Span>,
    /// The text put here must be an atom (an operand, a receiver): compound
    /// expressions get parentheses.
    #[serde(skip)]
    pub atom: bool,
}

/// A constant of a node that no wire can reach (a bus name, a band, a shape,
/// the destination of a bind, the default of a field).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphProp {
    pub name: String,
    /// Source text (`"Music"`, `Low`, `sine`); empty if missing without default.
    pub value: String,
    pub default: Option<String>,
    #[serde(skip)]
    pub span: Option<Span>,
}

/// Where a missing named argument is written: before the `)` of a call.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct CallSite {
    pub close: u32,
    pub has_args: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: NodeKind,
    /// The library entry (`lfo`, `.smooth`, `audio.band`, `signal`), empty for
    /// code and unknown expressions.
    pub op: String,
    pub title: String,
    pub inputs: Vec<GraphPin>,
    pub props: Vec<GraphProp>,
    /// Other nodes can read this one.
    pub output: bool,
    pub pos: [f32; 2],
    /// The position is written in `@node(x, y)`.
    pub placed: bool,
    /// The member that owns this node (itself for members).
    pub owner: String,
    /// 1-based line of the node in the file.
    pub line: u32,
    /// The code of the node (the member for code nodes, the expression for the others).
    pub text: String,
    pub doc: Option<String>,
    /// `@persistent` and similar notes for the UI.
    #[serde(skip)]
    pub span: Span,
    /// For members: the span of the value expression (signals and binds).
    #[serde(skip)]
    pub value_span: Option<Span>,
    #[serde(skip)]
    pub call: Option<CallSite>,
    /// For members: the `@node` attribute, if any.
    #[serde(skip)]
    pub node_attr: Option<Span>,
    /// For signals and fields: the span of the name.
    #[serde(skip)]
    pub name_span: Option<Span>,
}

impl GraphNode {
    pub fn rows(&self) -> usize {
        match self.kind {
            NodeKind::Code => self.text.lines().count().clamp(1, CODE_LINES),
            _ => (self.inputs.len() + self.props.len()).max(1),
        }
    }

    /// Width and height on the canvas.
    pub fn size(&self) -> [f32; 2] {
        [NODE_WIDTH, HEADER + self.rows() as f32 * ROW + PADDING]
    }

    pub fn pin(&self, name: &str) -> Option<&GraphPin> {
        self.inputs.iter().find(|pin| pin.name == name)
    }

    pub fn prop(&self, name: &str) -> Option<&GraphProp> {
        self.props.iter().find(|prop| prop.name == name)
    }
}

/// A wire: the output of `from` feeds pin `pin` of `to`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphLink {
    pub from: String,
    pub to: String,
    pub pin: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchGraph {
    pub patch: String,
    pub persistent: bool,
    pub nodes: Vec<GraphNode>,
    pub links: Vec<GraphLink>,
    #[serde(skip)]
    pub span: Span,
}

/// A text replacement: `[start, end)` becomes `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub start: u32,
    pub end: u32,
    pub text: String,
}

impl TextEdit {
    fn replace(span: Span, text: impl Into<String>) -> Self {
        Self { start: span.start, end: span.end, text: text.into() }
    }

    fn insert(at: u32, text: impl Into<String>) -> Self {
        Self { start: at, end: at, text: text.into() }
    }
}

/// Applies non-overlapping edits (any order).
pub fn apply_text_edits(source: &str, edits: &[TextEdit]) -> String {
    let mut edits: Vec<&TextEdit> = edits.iter().collect();
    edits.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    let mut text = source.to_owned();
    for edit in edits {
        let (start, end) = (edit.start as usize, (edit.end as usize).min(text.len()));
        if start <= end && text.is_char_boundary(start) && text.is_char_boundary(end) {
            text.replace_range(start..end, &edit.text);
        }
    }
    text
}

// ---- Building -------------------------------------------------------------

fn slice(source: &str, span: Span) -> &str {
    source.get(span.start as usize..span.end as usize).unwrap_or("")
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() > max {
        let cut: String = line.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        line.to_owned()
    }
}

/// Name of an argument (`attack:`) or its position among the unnamed ones,
/// as the patch compiler reads them.
fn find_arg<'e>(args: &'e [CallArg], index: Option<usize>, name: &str) -> Option<&'e Expr> {
    args.iter()
        .find(|a| a.name.as_ref().is_some_and(|n| n.name == name))
        .or_else(|| index.and_then(|index| args.iter().filter(|a| a.name.is_none()).nth(index)))
        .map(|a| &a.value)
}

fn node_attr(attrs: &[crate::ast::Attribute]) -> Option<(Span, [f32; 2])> {
    let attr = attrs.iter().find(|attr| attr.name.name == "node")?;
    let x = attr.args.first().and_then(crate::ast::eval_const_f32).unwrap_or(0.0);
    let y = attr.args.get(1).and_then(crate::ast::eval_const_f32).unwrap_or(0.0);
    Some((attr.span, [x, y]))
}

fn is_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Int(..) | Expr::Float(..) | Expr::Duration(..) | Expr::Angle(..) | Expr::String(..) | Expr::Bool(..) => true,
        Expr::Unary { op: UnaryOp::Neg, expr, .. } => matches!(expr.as_ref(), Expr::Int(..) | Expr::Float(..) | Expr::Duration(..) | Expr::Angle(..)),
        _ => false,
    }
}

const NAMESPACES: &[&str] = &["audio", "clock", "track", "midi", "osc", "cvar"];

enum Feed {
    Constant(String),
    Node(String),
}

struct Builder<'a> {
    source: &'a str,
    lines: LineIndex,
    signals: HashSet<String>,
    fields: HashSet<String>,
    nodes: Vec<GraphNode>,
    links: Vec<GraphLink>,
}

impl Builder<'_> {
    fn line(&self, offset: u32) -> u32 {
        self.lines.line_col(offset).line + 1
    }

    fn is_name(&self, name: &str) -> bool {
        self.signals.contains(name) || self.fields.contains(name)
    }

    fn new_node(&self, id: String, kind: NodeKind, op: &str, title: String, owner: &str, span: Span) -> GraphNode {
        GraphNode {
            id,
            kind,
            op: op.to_owned(),
            title,
            inputs: Vec::new(),
            props: Vec::new(),
            output: true,
            pos: [0.0, 0.0],
            placed: false,
            owner: owner.to_owned(),
            line: self.line(span.start),
            text: first_line(slice(self.source, span), 80),
            doc: None,
            span,
            value_span: None,
            call: None,
            node_attr: None,
            name_span: None,
        }
    }

    /// The pin of `node` named `name`, fed by `expr` (or missing).
    fn add_pin(&mut self, node: &mut GraphNode, name: &str, expr: Option<&Expr>, default: Option<&str>, atom: bool) {
        let mut pin = GraphPin {
            name: name.to_owned(),
            value: None,
            default: default.filter(|d| !d.is_empty()).map(str::to_owned),
            source: None,
            span: expr.map(Expr::span),
            atom,
        };
        match expr {
            None => pin.value = pin.default.clone(),
            Some(expr) => match self.feed(expr, &format!("{}/{name}", node.id), &node.owner) {
                Feed::Constant(text) => pin.value = Some(text),
                Feed::Node(source) => {
                    self.links.push(GraphLink { from: source.clone(), to: node.id.clone(), pin: name.to_owned() });
                    pin.source = Some(source);
                }
            },
        }
        node.inputs.push(pin);
    }

    fn add_prop(&self, node: &mut GraphNode, name: &str, expr: Option<&Expr>, default: &str) {
        node.props.push(GraphProp {
            name: name.to_owned(),
            value: expr.map_or_else(|| default.to_owned(), |e| slice(self.source, e.span()).to_owned()),
            default: (!default.is_empty()).then(|| default.to_owned()),
            span: expr.map(Expr::span),
        });
    }

    /// What feeds a pin: a constant, a member (by name) or a new node `id`.
    fn feed(&mut self, expr: &Expr, id: &str, owner: &str) -> Feed {
        if is_literal(expr) {
            return Feed::Constant(slice(self.source, expr.span()).to_owned());
        }
        match expr {
            Expr::Ident(ident) if self.signals.contains(&ident.name) => return Feed::Node(format!("s:{}", ident.name)),
            Expr::Ident(ident) if self.fields.contains(&ident.name) => return Feed::Node(format!("f:{}", ident.name)),
            Expr::Ident(ident) => return Feed::Constant(ident.name.clone()),
            Expr::Block(block) if block.stmts.is_empty() && block.tail_expr.is_some() => {
                return self.feed(block.tail_expr.as_deref().expect("checked"), id, owner);
            }
            _ => {}
        }
        let node = self.expression_node(expr, id, owner);
        let id = node.id.clone();
        self.nodes.push(node);
        Feed::Node(id)
    }

    fn library_node(&mut self, def: &'static OpDef, expr: &Expr, id: &str, owner: &str, receiver: Option<&Expr>, args: &[CallArg], site: Option<CallSite>) -> GraphNode {
        let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
        node.call = site;
        if let Some(receiver) = receiver {
            self.add_pin(&mut node, "in", Some(receiver), Some("0.0"), true);
        }
        if def.variadic {
            // One pin per value written; `select` keeps its index first.
            let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
            let mut values = args.iter();
            if def.op == "select"
                && let Some(index) = values.next()
            {
                self.add_pin(&mut node, "index", Some(&index.value), Some("0.0"), false);
            }
            for (i, arg) in values.enumerate() {
                let name = names.get(i).map_or_else(|| format!("v{i}"), |n| (*n).to_owned());
                self.add_pin(&mut node, &name, Some(&arg.value), None, false);
            }
            return node;
        }
        for (index, param) in def.params.iter().enumerate() {
            let value = find_arg(args, Some(index), param.name);
            if param.prop {
                self.add_prop(&mut node, param.name, value, param.default);
            } else {
                let atom = def.kind == NodeKind::Operator;
                self.add_pin(&mut node, param.name, value, Some(param.default), atom);
            }
        }
        node
    }

    /// `audio.bus("Music").band(Low)`, `clock.beats()`, `midi.cc(…)`, …
    fn input_node(&mut self, expr: &Expr, id: &str, owner: &str) -> Option<GraphNode> {
        let (callee, args, site) = match expr {
            Expr::Call { callee, args, span } => (callee.as_ref(), args.as_slice(), Some(CallSite { close: span.end.saturating_sub(1), has_args: !args.is_empty() })),
            Expr::Field { .. } => (expr, &[][..], None),
            _ => return None,
        };
        match callee {
            Expr::Ident(name) if matches!(name.name.as_str(), "time" | "on_beat") && !self.is_name(&name.name) => {
                let def = find_op(&name.name)?;
                Some(self.library_node(def, expr, id, owner, None, args, site))
            }
            Expr::Field { base, field, .. } => {
                // `audio.bus("Music").<measure>(…)`
                if let Expr::Call { callee: inner, args: bus_args, .. } = base.as_ref()
                    && let Expr::Field { base: ns, field: bus, .. } = inner.as_ref()
                    && matches!(ns.as_ref(), Expr::Ident(ns) if ns.name == "audio" && !self.is_name("audio"))
                    && bus.name == "bus"
                {
                    let measure = if field.name == "rms" { "level" } else { field.name.as_str() };
                    let def = find_op(&format!("audio.{measure}"))?;
                    let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
                    node.call = site;
                    self.add_prop(&mut node, "bus", find_arg(bus_args, Some(0), "name"), "\"Music\"");
                    for (index, param) in def.params.iter().skip(1).enumerate() {
                        self.add_prop(&mut node, param.name, find_arg(args, Some(index), param.name), param.default);
                    }
                    return Some(node);
                }
                let Expr::Ident(ns) = base.as_ref() else { return None };
                if !NAMESPACES.contains(&ns.name.as_str()) || self.is_name(&ns.name) {
                    return None;
                }
                let name = match (ns.name.as_str(), field.name.as_str()) {
                    ("audio", "bus" | "rms") => "level",
                    ("midi", "pitch_bend") => "bend",
                    ("osc", "value") | ("osc", "control") => if field.name == "control" { "control" } else { "get" },
                    ("cvar", "get_float" | "get_int" | "get_bool") => "get",
                    (_, other) => other,
                };
                let ns_name = if ns.name == "osc" && name == "control" { "midi" } else { ns.name.as_str() };
                let def = find_op(&format!("{ns_name}.{name}"))?;
                let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
                node.call = site;
                // `audio.band("Music", Low)`: the bus is the first text, or `bus:`.
                let first_is_bus = ns.name == "audio" && args.first().is_some_and(|a| a.name.is_none() && matches!(a.value, Expr::String(..)));
                for (index, param) in def.params.iter().enumerate() {
                    let position = if ns.name == "audio" {
                        if param.name == "bus" {
                            first_is_bus.then_some(0)
                        } else {
                            Some(index - 1 + usize::from(first_is_bus))
                        }
                    } else {
                        Some(index)
                    };
                    let default = if ns.name == "audio" && param.name == "bus" { "\"Master\"" } else { param.default };
                    self.add_prop(&mut node, param.name, find_arg(args, position, param.name), default);
                }
                Some(node)
            }
            _ => None,
        }
    }

    fn expression_node(&mut self, expr: &Expr, id: &str, owner: &str) -> GraphNode {
        if let Some(node) = self.input_node(expr, id, owner) {
            return node;
        }
        match expr {
            Expr::Binary { left, op, right, .. } => {
                let name = match op {
                    BinaryOp::Add => "add",
                    BinaryOp::Sub => "sub",
                    BinaryOp::Mul => "mul",
                    BinaryOp::Div => "div",
                    BinaryOp::Rem => "rem",
                    BinaryOp::Eq => "eq",
                    BinaryOp::Ne => "ne",
                    BinaryOp::Lt => "lt",
                    BinaryOp::Le => "le",
                    BinaryOp::Gt => "gt",
                    BinaryOp::Ge => "ge",
                    BinaryOp::And => "and",
                    BinaryOp::Or => "or",
                };
                let def = find_op(name).expect("every operator is in the library");
                let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
                self.add_pin(&mut node, "a", Some(left), Some(def.params[0].default), true);
                self.add_pin(&mut node, "b", Some(right), Some(def.params[1].default), true);
                return node;
            }
            Expr::Unary { op, expr: inner, .. } => {
                let def = find_op(if *op == UnaryOp::Neg { "neg" } else { "not" }).expect("in the library");
                let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
                self.add_pin(&mut node, "x", Some(inner), Some(def.params[0].default), true);
                return node;
            }
            Expr::If { cond, then_block, else_block: Some(else_block), .. }
                if then_block.stmts.is_empty() && else_block.stmts.is_empty() && then_block.tail_expr.is_some() && else_block.tail_expr.is_some() =>
            {
                let def = find_op("if").expect("in the library");
                let mut node = self.new_node(id.to_owned(), def.kind, def.op, def.title.to_owned(), owner, expr.span());
                self.add_pin(&mut node, "cond", Some(cond), Some("true"), false);
                self.add_pin(&mut node, "then", then_block.tail_expr.as_deref(), Some("1.0"), false);
                self.add_pin(&mut node, "else", else_block.tail_expr.as_deref(), Some("0.0"), false);
                return node;
            }
            Expr::Call { callee, args, span } => {
                let site = Some(CallSite { close: span.end.saturating_sub(1), has_args: !args.is_empty() });
                match callee.as_ref() {
                    Expr::Ident(name) if !self.is_name(&name.name) => {
                        let op = if name.name == "lerp" { "mix" } else if name.name == "rgba" { "color" } else { name.name.as_str() };
                        if let Some(def) = find_op(op).filter(|def| !def.receiver && !def.kind.is_member() && def.kind != NodeKind::Operator) {
                            return self.library_node(def, expr, id, owner, None, args, site);
                        }
                    }
                    Expr::Field { base, field, .. } => {
                        if let Some(def) = find_op(&format!(".{}", field.name)) {
                            return self.library_node(def, expr, id, owner, Some(base), args, site);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let mut node = self.new_node(id.to_owned(), NodeKind::Expression, "", first_line(slice(self.source, expr.span()), 28), owner, expr.span());
        node.output = true;
        node
    }

    fn member(&mut self, member: &Member, index: usize) {
        match member {
            Member::Signal(signal) => {
                let id = format!("s:{}", signal.name.name);
                let mut node = self.new_node(id, NodeKind::Signal, "signal", signal.name.name.clone(), "", signal.span);
                node.owner = node.id.clone();
                node.doc = signal.doc.clone();
                node.value_span = Some(signal.expr.span());
                node.name_span = Some(signal.name.span);
                if let Some((span, pos)) = node_attr(&signal.attrs) {
                    node.node_attr = Some(span);
                    node.pos = pos;
                    node.placed = true;
                }
                self.add_pin(&mut node, "value", Some(&signal.expr), Some("0.0"), false);
                self.nodes.push(node);
            }
            Member::Bind(bind) => {
                let id = format!("b:{index}");
                let target = slice(self.source, bind.target.span()).to_owned();
                let mut node = self.new_node(id, NodeKind::Bind, "bind", target, "", bind.span);
                node.owner = node.id.clone();
                node.output = false;
                node.doc = bind.doc.clone();
                node.value_span = Some(bind.expr.span());
                if let Some((span, pos)) = node_attr(&bind.attrs) {
                    node.node_attr = Some(span);
                    node.pos = pos;
                    node.placed = true;
                }
                self.add_prop(&mut node, "target", Some(&bind.target), "");
                self.add_pin(&mut node, "value", Some(&bind.expr), Some("0.0"), false);
                self.nodes.push(node);
            }
            Member::Field(field) => {
                let id = format!("f:{}", field.name.name);
                let mut node = self.new_node(id, NodeKind::Field, "field", field.name.name.clone(), "", field.span);
                node.owner = node.id.clone();
                node.doc = field.doc.clone();
                node.name_span = Some(field.name.span);
                if let Some((span, pos)) = node_attr(&field.attrs) {
                    node.node_attr = Some(span);
                    node.pos = pos;
                    node.placed = true;
                }
                // The default is written after the type: `gain: float = 1.0`.
                node.call = Some(CallSite { close: field.ty.span().end, has_args: false });
                self.add_prop(&mut node, "default", field.default.as_ref(), "");
                self.nodes.push(node);
            }
            other => {
                let (span, title) = match other {
                    Member::State(state) => (state.span, format!("state {}", state.name.name)),
                    Member::Handler(handler) => (handler.span, format!("on {}", handler.event.name)),
                    Member::Fn(f) => (f.span, format!("fn {}", f.name.name)),
                    Member::Task(task) => (task.span, format!("task {}", task.name.name)),
                    Member::Error(span) => (*span, "?".to_owned()),
                    _ => unreachable!("declarative members are handled above"),
                };
                let id = format!("c:{index}");
                let mut node = self.new_node(id, NodeKind::Code, "", title, "", span);
                node.owner = node.id.clone();
                node.output = false;
                node.text = slice(self.source, span).lines().take(CODE_LINES).map(|line| first_line(line, 40)).collect::<Vec<_>>().join("\n");
                self.nodes.push(node);
            }
        }
    }
}

impl PatchGraph {
    /// The graph of `patch`, written in `source`.
    pub fn build(source: &str, patch: &PatchDecl) -> Self {
        let mut builder = Builder {
            source,
            lines: LineIndex::new(source),
            signals: HashSet::new(),
            fields: HashSet::new(),
            nodes: Vec::new(),
            links: Vec::new(),
        };
        for member in &patch.members {
            match member {
                Member::Signal(signal) => {
                    builder.signals.insert(signal.name.name.clone());
                }
                Member::Field(field) => {
                    builder.fields.insert(field.name.name.clone());
                }
                _ => {}
            }
        }
        let (mut binds, mut codes) = (0, 0);
        for member in &patch.members {
            let index = match member {
                Member::Bind(_) => {
                    binds += 1;
                    binds - 1
                }
                Member::Signal(_) | Member::Field(_) => 0,
                _ => {
                    codes += 1;
                    codes - 1
                }
            };
            builder.member(member, index);
        }
        let mut graph = Self { patch: patch.name.name.clone(), persistent: patch.is_persistent(), nodes: builder.nodes, links: builder.links, span: patch.span };
        graph.layout();
        graph
    }

    /// Every patch of a file.
    pub fn build_all(source: &str) -> Vec<Self> {
        let module = parse_source(source);
        module
            .items
            .iter()
            .filter_map(|item| match item {
                crate::ast::Item::Patch(patch) => Some(Self::build(source, patch)),
                _ => None,
            })
            .collect()
    }

    pub fn node(&self, id: &str) -> Option<&GraphNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|node| node.id == id)
    }

    /// The expression nodes fed directly into `id` (its children in the tree).
    fn children(&self, id: &str) -> Vec<usize> {
        let Some(node) = self.node(id) else { return Vec::new() };
        node.inputs
            .iter()
            .filter_map(|pin| pin.source.as_deref())
            .filter(|source| source.starts_with(id) && source[id.len()..].starts_with('/'))
            .filter_map(|source| self.index(source))
            .collect()
    }

    fn subtree_height(&self, index: usize) -> f32 {
        let node = &self.nodes[index];
        let children = self.children(&node.id);
        let stacked: f32 = children.iter().map(|&child| self.subtree_height(child)).sum::<f32>() + GAP_Y * children.len().saturating_sub(1) as f32;
        node.size()[1].max(stacked)
    }

    fn depth(&self, index: usize) -> usize {
        self.children(&self.nodes[index].id).into_iter().map(|child| 1 + self.depth(child)).max().unwrap_or(0)
    }

    /// Places `index` at `at` and its expression tree to the left.
    fn place(&mut self, index: usize, at: [f32; 2]) {
        self.nodes[index].pos = at;
        let mut y = at[1];
        for child in self.children(&self.nodes[index].id.clone()) {
            let height = self.subtree_height(child);
            self.place(child, [at[0] - NODE_WIDTH - GAP_X, y]);
            y += height + GAP_Y;
        }
    }

    /// Positions: `@node` for the members that have it; the others in two
    /// columns (signals and fields, then binds) below what is placed, code
    /// nodes under the signals; expression trees to the left of their member.
    fn layout(&mut self) {
        let members: Vec<usize> = (0..self.nodes.len()).filter(|&i| self.nodes[i].kind.is_member()).collect();
        let mut bottom: f32 = f32::MIN;
        for &index in &members {
            if self.nodes[index].placed {
                let at = self.nodes[index].pos;
                self.place(index, at);
                bottom = bottom.max(at[1] + self.subtree_height(index));
            }
        }
        let start_y = if bottom == f32::MIN { 0.0 } else { bottom + 80.0 };
        let column = |kinds: &[NodeKind]| -> Vec<usize> { members.iter().copied().filter(|&i| !self.nodes[i].placed && kinds.contains(&self.nodes[i].kind)).collect() };
        let left = column(&[NodeKind::Field, NodeKind::Signal]);
        let right = column(&[NodeKind::Bind]);
        let code = column(&[NodeKind::Code]);
        let step = NODE_WIDTH + GAP_X;
        let left_depth = left.iter().map(|&i| self.depth(i)).max().unwrap_or(0) as f32;
        let right_depth = right.iter().map(|&i| self.depth(i)).max().unwrap_or(0) as f32;
        let left_x = left_depth * step;
        let right_x = left_x + step + right_depth * step + GAP_X;
        let mut y = start_y;
        for index in left {
            let height = self.subtree_height(index);
            self.place(index, [left_x, y]);
            y += height + GAP_Y * 2.0;
        }
        for index in code {
            let height = self.nodes[index].size()[1];
            self.place(index, [left_x, y]);
            y += height + GAP_Y * 2.0;
        }
        let mut y = start_y;
        for index in right {
            let height = self.subtree_height(index);
            self.place(index, [right_x, y]);
            y += height + GAP_Y * 2.0;
        }
    }

    /// The first and last offset of the program nodes, for live values: the
    /// span of the expression whose value a node shows.
    pub fn value_span(&self, node: &GraphNode) -> Option<Span> {
        match node.kind {
            NodeKind::Signal | NodeKind::Bind => node.value_span,
            NodeKind::Field | NodeKind::Code => None,
            _ => Some(node.span),
        }
    }
}

pub fn parse_source(source: &str) -> Module {
    let lexed = lex(FileId(0), source);
    parse(FileId(0), &lexed).module
}

fn find_patch<'m>(module: &'m Module, name: Option<&str>) -> Option<&'m PatchDecl> {
    module.items.iter().find_map(|item| match item {
        crate::ast::Item::Patch(patch) if name.is_none_or(|name| patch.name.name == name) => Some(patch),
        _ => None,
    })
}

/// The graph of the patch `name` (the first patch if `None`).
pub fn graph_of(source: &str, name: Option<&str>) -> Option<PatchGraph> {
    let module = parse_source(source);
    find_patch(&module, name).map(|patch| PatchGraph::build(source, patch))
}

// ---- Editing --------------------------------------------------------------

/// A change made on the graph. Ids as in [`GraphNode::id`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum GraphEdit {
    /// Moves a member (an expression node moves the member that owns it).
    Move { node: String, x: f32, y: f32 },
    /// Writes a constant at a pin or property (source text: `0.5`, `120ms`,
    /// `"Music"`, `Low`). For binds, the property `target` is the destination.
    SetValue { node: String, pin: String, value: String },
    /// The output of `from` feeds `pin` of `to`.
    Connect { from: String, to: String, pin: String },
    /// The pin goes back to its default constant.
    Disconnect { node: String, pin: String },
    /// A node from [`LIBRARY`]. Placed at `x, y` as a new signal (or bind,
    /// or field); with `into`, written at that pin instead (what was there
    /// becomes the new node's first input); with `from`, the new node
    /// takes that node as first input.
    Add {
        op: String,
        #[serde(default)]
        x: f32,
        #[serde(default)]
        y: f32,
        /// Name of a new signal or field.
        #[serde(default)]
        name: Option<String>,
        /// `[node, pin]`.
        #[serde(default)]
        into: Option<(String, String)>,
        #[serde(default)]
        from: Option<String>,
    },
    /// Deletes a member, or bypasses an expression node.
    Remove { node: String },
    /// Renames a signal or a field everywhere in the patch.
    Rename { node: String, name: String },
}

/// What [`apply`] returns.
#[derive(Clone, Debug, PartialEq)]
pub struct EditOutcome {
    pub text: String,
    /// The node made by [`GraphEdit::Add`].
    pub node: Option<String>,
}

struct Doc<'a> {
    source: &'a str,
    patch: &'a PatchDecl,
    graph: PatchGraph,
}

fn line_start(source: &str, offset: u32) -> u32 {
    source[..offset as usize].rfind('\n').map_or(0, |i| i as u32 + 1)
}

fn indent_at(source: &str, offset: u32) -> String {
    let start = line_start(source, offset) as usize;
    source[start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The text of an expression, if it parses as one.
pub(crate) fn parse_value(text: &str) -> Option<Expr> {
    let snippet = format!("patch __Probe {{\n    signal __value = {text}\n}}\n");
    let lexed = lex(FileId(0), &snippet);
    let parsed = parse(FileId(0), &lexed);
    if !parsed.diagnostics.is_empty() {
        return None;
    }
    let patch = find_patch(&parsed.module, Some("__Probe"))?;
    match patch.members.as_slice() {
        [Member::Signal(signal)] => {
            // The whole text must be the expression (nothing left over).
            let offset = snippet.find("= ").expect("written above") as u32 + 2;
            (signal.expr.span().start == offset && signal.expr.span().end as usize == offset as usize + text.trim_end().len()).then(|| signal.expr.clone())
        }
        _ => None,
    }
}

/// Parentheses around a compound expression put where an atom goes.
fn as_atom(text: &str) -> String {
    match parse_value(text) {
        Some(Expr::Binary { .. } | Expr::Unary { .. } | Expr::If { .. } | Expr::Range { .. } | Expr::Coalesce { .. }) => format!("({text})"),
        _ => text.to_owned(),
    }
}

fn fill_template(def: &OpDef, values: &BTreeMap<&str, String>) -> String {
    let mut out = def.template.to_owned();
    if def.receiver {
        let text = values.get("in").cloned().unwrap_or_else(|| "0.0".to_owned());
        out = out.replace("{in}", &as_atom(&text));
    }
    for param in def.params {
        let key = format!("{{{}}}", param.name);
        let text = values.get(param.name).cloned().unwrap_or_else(|| param.default.to_owned());
        let text = if def.kind == NodeKind::Operator { as_atom(&text) } else { text };
        out = out.replace(&key, &text);
    }
    out
}

impl Doc<'_> {
    fn node(&self, id: &str) -> Result<&GraphNode, String> {
        self.graph.node(id).ok_or_else(|| format!("no node `{id}` in patch {}", self.graph.patch))
    }

    fn text(&self, span: Span) -> &str {
        slice(self.source, span)
    }

    fn names(&self) -> HashSet<String> {
        self.graph.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Signal | NodeKind::Field)).map(|n| n.title.clone()).collect()
    }

    fn unique_name(&self, base: &str) -> String {
        let base: String = base.trim_start_matches('.').rsplit('.').next().unwrap_or("value").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        let base = if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) { format!("v{base}") } else { base };
        let taken = self.names();
        (1..).map(|i| format!("{base}{i}")).find(|name| !taken.contains(name)).expect("an unused name")
    }

    fn member_indent(&self) -> String {
        match self.patch.members.first() {
            Some(member) => indent_at(self.source, member_span(member).start),
            None => format!("{}    ", indent_at(self.source, self.patch.span.start)),
        }
    }

    /// Inserts a member before the `}` of the patch.
    fn insert_member(&self, code: &str) -> TextEdit {
        let brace = self.patch.span.end.saturating_sub(1);
        let indent = self.member_indent();
        let body: String = code.lines().map(|line| format!("{indent}{line}\n")).collect();
        let start = line_start(self.source, brace);
        if self.source[start as usize..brace as usize].trim().is_empty() {
            // Keep a blank line between the last member and the new one.
            TextEdit::insert(start, body)
        } else {
            TextEdit::insert(brace, format!("\n{body}"))
        }
    }

    fn position_code(x: f32, y: f32) -> String {
        format!("@node({}, {})", x.round() as i64, y.round() as i64)
    }

    /// Writes `text` at the pin of a node (replacing what is there, or as a
    /// new named argument).
    fn write_pin(&self, node: &GraphNode, pin_name: &str, text: &str) -> Result<TextEdit, String> {
        if let Some(pin) = node.pin(pin_name) {
            let text = if pin.atom { as_atom(text) } else { text.to_owned() };
            return match (pin.span, node.call) {
                (Some(span), _) => Ok(TextEdit::replace(span, text)),
                (None, Some(site)) => Ok(TextEdit::insert(site.close, if site.has_args { format!(", {pin_name}: {text}") } else { format!("{pin_name}: {text}") })),
                (None, None) => Err(format!("pin `{pin_name}` of `{}` cannot be written", node.id)),
            };
        }
        if let Some(prop) = node.prop(pin_name) {
            if node.kind == NodeKind::Field && pin_name == "default" {
                return match prop.span {
                    Some(span) => Ok(TextEdit::replace(span, text)),
                    None => Ok(TextEdit::insert(node.call.map_or(node.span.end, |site| site.close), format!(" = {text}"))),
                };
            }
            return match (prop.span, node.call) {
                (Some(span), _) => Ok(TextEdit::replace(span, text)),
                (None, Some(site)) => Ok(TextEdit::insert(site.close, if site.has_args { format!(", {pin_name}: {text}") } else { format!("{pin_name}: {text}") })),
                (None, None) => Err(format!("`{pin_name}` of `{}` cannot be written", node.id)),
            };
        }
        Err(format!("`{}` has no pin `{pin_name}`", node.id))
    }

    fn move_member(&self, member: &GraphNode, at: [f32; 2]) -> TextEdit {
        let code = Self::position_code(at[0], at[1]);
        match member.node_attr {
            Some(span) => TextEdit::replace(span, code),
            None => TextEdit::insert(member.span.start, format!("{code}\n{}", indent_at(self.source, member.span.start))),
        }
    }

    /// The lines of a member, with its doc comment (or just its span when it
    /// shares a line with other code).
    fn member_range(&self, member: &GraphNode) -> TextEdit {
        let start = line_start(self.source, member.span.start);
        let before = &self.source[start as usize..member.span.start as usize];
        let after_end = self.source[member.span.end as usize..].find('\n').map_or(self.source.len(), |i| member.span.end as usize + i);
        let after = &self.source[member.span.end as usize..after_end];
        if !before.trim().is_empty() || !after.trim().trim_start_matches(';').trim().is_empty() {
            return TextEdit::replace(member.span, "");
        }
        // Doc comments right above.
        let mut first = start as usize;
        while first > 0 {
            let previous = self.source[..first - 1].rfind('\n').map_or(0, |i| i + 1);
            if self.source[previous..first - 1].trim_start().starts_with("///") {
                first = previous;
            } else {
                break;
            }
        }
        let end = (after_end + 1).min(self.source.len());
        TextEdit { start: first as u32, end: end as u32, text: String::new() }
    }

    /// Spans of the names reading `name` in the patch (token-level: also in
    /// states and handlers), not member accesses (`.name`) nor named
    /// arguments (`name:`).
    fn references(&self, name: &str, declaration: Option<Span>) -> Vec<Span> {
        let lexed = lex(FileId(0), self.source);
        let tokens = &lexed.tokens;
        let mut out = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            if token.span.start < self.patch.span.start || token.span.end > self.patch.span.end {
                continue;
            }
            let TokenKind::Ident(text) = &token.kind else { continue };
            if text != name {
                continue;
            }
            if Some(token.span) == declaration {
                out.push(token.span);
                continue;
            }
            let after_dot = i > 0 && matches!(tokens[i - 1].kind, TokenKind::Dot);
            let before_colon = tokens.get(i + 1).is_some_and(|t| matches!(t.kind, TokenKind::Colon));
            if !after_dot && !before_colon {
                out.push(token.span);
            }
        }
        out
    }

    fn edits(&self, edit: &GraphEdit) -> Result<(Vec<TextEdit>, Option<String>), String> {
        match edit {
            GraphEdit::Move { node, x, y } => {
                let node = self.node(node)?;
                let member = self.node(&node.owner)?;
                let at = if node.id == member.id {
                    [*x, *y]
                } else {
                    [member.pos[0] + x - node.pos[0], member.pos[1] + y - node.pos[1]]
                };
                if member.kind == NodeKind::Code {
                    return Err("code is placed automatically: it has no position in the text".into());
                }
                Ok((vec![self.move_member(member, at)], None))
            }
            GraphEdit::SetValue { node, pin, value } => {
                let node = self.node(node)?;
                let value = value.trim();
                if node.kind == NodeKind::Code {
                    return Err("code nodes are edited as text".into());
                }
                if parse_value(value).is_none() {
                    return Err(format!("`{value}` is not a value (a number like 0.5, a time like 120ms, a text in quotes, a name)"));
                }
                Ok((vec![self.write_pin(node, pin, value)?], None))
            }
            GraphEdit::Disconnect { node, pin } => {
                let node = self.node(node)?;
                let Some(pin_def) = node.pin(pin) else { return Err(format!("`{}` has no input `{pin}`", node.id)) };
                if pin_def.span.is_none() {
                    return Ok((Vec::new(), None));
                }
                let default = pin_def.default.clone().unwrap_or_else(|| "0.0".to_owned());
                Ok((vec![self.write_pin(node, pin, &default)?], None))
            }
            GraphEdit::Connect { from, to, pin } => {
                let source = self.node(from)?;
                let target = self.node(to)?;
                let Some(target_pin) = target.pin(pin) else {
                    return Err(if target.prop(pin).is_some() {
                        format!("`{pin}` of `{to}` is a constant: set its value instead")
                    } else {
                        format!("`{to}` has no input `{pin}`")
                    });
                };
                if !source.output {
                    return Err(format!("`{from}` has no output"));
                }
                if target_pin.source.as_deref() == Some(from.as_str()) {
                    return Ok((Vec::new(), None));
                }
                match source.kind {
                    NodeKind::Signal | NodeKind::Field => Ok((vec![self.write_pin(target, pin, &source.title)?], None)),
                    _ => {
                        if to == from || to.starts_with(&format!("{from}/")) {
                            return Err("a node cannot feed its own inputs".into());
                        }
                        // An expression read in two places becomes a signal.
                        let name = self.unique_name(if source.op.is_empty() { "value" } else { &source.op });
                        let owner = self.node(&source.owner)?;
                        let at = [owner.pos[0] - NODE_WIDTH - GAP_X, owner.pos[1] + owner.size()[1] + GAP_Y * 4.0];
                        let member = format!("{}\nsignal {name} = {}", Self::position_code(at[0], at[1]), self.text(source.span));
                        let mut edits = vec![self.insert_member(&member), self.write_pin(target, pin, &name)?];
                        let inside_target = target_pin.span.is_some_and(|span| span.start <= source.span.start && source.span.end <= span.end);
                        if !inside_target {
                            edits.push(TextEdit::replace(source.span, name.clone()));
                        }
                        Ok((edits, Some(format!("s:{name}"))))
                    }
                }
            }
            GraphEdit::Remove { node } => {
                let node = self.node(node)?;
                match node.kind {
                    NodeKind::Code => Err("code is removed as text".into()),
                    NodeKind::Signal | NodeKind::Field | NodeKind::Bind => {
                        let mut edits = vec![self.member_range(node)];
                        if matches!(node.kind, NodeKind::Signal | NodeKind::Field) {
                            // Readers of the name get a constant (in signals and binds).
                            for link in self.graph.links.iter().filter(|link| link.from == node.id) {
                                let reader = self.node(&link.to)?;
                                if let Some(pin) = reader.pin(&link.pin)
                                    && let Some(span) = pin.span
                                {
                                    edits.push(TextEdit::replace(span, pin.default.clone().unwrap_or_else(|| "0.0".to_owned())));
                                }
                            }
                        }
                        Ok((edits, None))
                    }
                    _ => {
                        // Bypass: the first wired input takes the node's place.
                        let parent_link = self.graph.links.iter().find(|link| link.from == node.id).ok_or("the node is not connected")?;
                        let parent = self.node(&parent_link.to)?;
                        let parent_pin = parent.pin(&parent_link.pin).ok_or("missing pin")?;
                        let replacement = node
                            .inputs
                            .iter()
                            .find(|pin| pin.source.is_some())
                            .and_then(|pin| pin.span)
                            .map(|span| self.text(span).to_owned())
                            .unwrap_or_else(|| parent_pin.default.clone().unwrap_or_else(|| "0.0".to_owned()));
                        let replacement = if parent_pin.atom { as_atom(&replacement) } else { replacement };
                        Ok((vec![TextEdit::replace(node.span, replacement)], None))
                    }
                }
            }
            GraphEdit::Rename { node, name } => {
                let node = self.node(node)?;
                if !matches!(node.kind, NodeKind::Signal | NodeKind::Field) {
                    return Err("only signals and fields have a name".into());
                }
                if !is_identifier(name) {
                    return Err(format!("`{name}` is not a valid name (letters, digits and _)"));
                }
                if name != &node.title && self.names().contains(name) {
                    return Err(format!("`{name}` already exists in the patch"));
                }
                let edits = self.references(&node.title, node.name_span).into_iter().map(|span| TextEdit::replace(span, name.clone())).collect();
                Ok((edits, None))
            }
            GraphEdit::Add { op, x, y, name, into, from } => self.add(op, [*x, *y], name.as_deref(), into.as_ref(), from.as_deref()),
        }
    }

    fn add(&self, op: &str, at: [f32; 2], name: Option<&str>, into: Option<&(String, String)>, from: Option<&str>) -> Result<(Vec<TextEdit>, Option<String>), String> {
        let def = find_op(op).ok_or_else(|| format!("unknown node `{op}`"))?;
        let position = Self::position_code(at[0], at[1]);
        let checked_name = |base: &str| -> Result<String, String> {
            match name.filter(|n| !n.is_empty()) {
                Some(name) if !is_identifier(name) => Err(format!("`{name}` is not a valid name")),
                Some(name) if self.names().contains(name) => Err(format!("`{name}` already exists in the patch")),
                Some(name) => Ok(name.to_owned()),
                None => Ok(self.unique_name(base)),
            }
        };
        match def.kind {
            NodeKind::Signal => {
                let name = checked_name("signal")?;
                let value = from.map(|from| self.node(from).map(|n| n.title.clone())).transpose()?.unwrap_or_else(|| "0.0".to_owned());
                return Ok((vec![self.insert_member(&format!("{position}\nsignal {name} = {value}"))], Some(format!("s:{name}"))));
            }
            NodeKind::Field => {
                let name = checked_name("field")?;
                return Ok((vec![self.insert_member(&format!("{position}\n{name}: float = 1.0"))], Some(format!("f:{name}"))));
            }
            NodeKind::Bind => {
                let binds = self.graph.nodes.iter().filter(|n| n.kind == NodeKind::Bind).count();
                let value = from.map(|from| self.node(from).map(|n| n.title.clone())).transpose()?.unwrap_or_else(|| "0.0".to_owned());
                let target = def.params[0].default;
                return Ok((vec![self.insert_member(&format!("{position}\nbind {target} <- {value}"))], Some(format!("b:{binds}"))));
            }
            NodeKind::Code => return Err("code is written as text".into()),
            _ => {}
        }
        let first_input = if def.receiver { Some("in") } else { def.params.iter().find(|p| !p.prop).map(|p| p.name) };
        let mut values: BTreeMap<&str, String> = BTreeMap::new();
        if let Some((node, pin)) = into {
            // Written at a pin: what was there becomes the first input.
            let target = self.node(node)?;
            let target_pin = target.pin(pin).ok_or_else(|| format!("`{node}` has no input `{pin}`"))?;
            if let (Some(first), Some(span)) = (first_input, target_pin.span) {
                values.insert(first, self.text(span).to_owned());
            }
            let code = fill_template(def, &values);
            let id = format!("{node}/{pin}");
            return Ok((vec![self.write_pin(target, pin, &code)?], Some(id)));
        }
        if let Some(from) = from {
            let source = self.node(from)?;
            if !source.output {
                return Err(format!("`{from}` has no output"));
            }
            let first = first_input.ok_or_else(|| format!("`{op}` has no input"))?;
            match source.kind {
                NodeKind::Signal | NodeKind::Field => {
                    values.insert(first, source.title.clone());
                }
                _ => {
                    // Wraps the expression where it is.
                    values.insert(first, self.text(source.span).to_owned());
                    let code = fill_template(def, &values);
                    let link = self.graph.links.iter().find(|link| link.from == source.id);
                    let parent_atom = link.and_then(|link| self.graph.node(&link.to)?.pin(&link.pin)).is_some_and(|pin| pin.atom);
                    let code = if parent_atom { as_atom(&code) } else { code };
                    return Ok((vec![TextEdit::replace(source.span, code)], Some(source.id.clone())));
                }
            }
        }
        let name = checked_name(def.op)?;
        let code = fill_template(def, &values);
        Ok((vec![self.insert_member(&format!("{position}\nsignal {name} = {code}"))], Some(format!("s:{name}/value"))))
    }
}

fn member_span(member: &Member) -> Span {
    match member {
        Member::Field(f) => f.span,
        Member::Signal(s) => s.span,
        Member::Bind(b) => b.span,
        Member::State(s) => s.span,
        Member::Handler(h) => h.span,
        Member::Fn(f) => f.span,
        Member::Task(t) => t.span,
        Member::Error(span) => *span,
    }
}

/// Applies a graph edit to the text of the file: only the spans that change
/// are rewritten. `patch` picks the patch (the first one if `None`). Fails,
/// leaving the text alone, when the edit is not possible or the result would
/// not parse.
pub fn apply(source: &str, patch: Option<&str>, edit: &GraphEdit) -> Result<EditOutcome, String> {
    let lexed = lex(FileId(0), source);
    let parsed = parse(FileId(0), &lexed);
    let errors_before = parsed.diagnostics.len();
    let module = parsed.module;
    let decl = find_patch(&module, patch).ok_or_else(|| match patch {
        Some(name) => format!("no patch `{name}` in the file"),
        None => "the file has no patch".to_owned(),
    })?;
    let doc = Doc { source, patch: decl, graph: PatchGraph::build(source, decl) };
    let (edits, node) = doc.edits(edit)?;
    if edits.is_empty() {
        return Ok(EditOutcome { text: source.to_owned(), node });
    }
    // Overlapping edits mean a bug above: refuse rather than corrupt the file.
    let mut sorted = edits.clone();
    sorted.sort_by_key(|e| (e.start, e.end));
    if sorted.windows(2).any(|pair| pair[0].end > pair[1].start || (pair[0].start == pair[1].start && pair[0].end > pair[0].start && pair[1].end > pair[1].start)) {
        return Err("the edit touches the same text twice".into());
    }
    let text = apply_text_edits(source, &edits);
    let lexed = lex(FileId(0), &text);
    let reparsed = parse(FileId(0), &lexed);
    if reparsed.diagnostics.len() > errors_before {
        let message = reparsed.diagnostics.first().map(|d| d.message.clone()).unwrap_or_default();
        return Err(format!("the edit would break the code: {message}"));
    }
    let name = decl.name.name.clone();
    let Some(edited) = find_patch(&reparsed.module, Some(&name)) else {
        return Err("the edit would break the patch".into());
    };
    let text = order_signals(&text, edited)?;
    Ok(EditOutcome { text, node })
}

/// A signal reads only the signals declared before it (the checker and the
/// evaluation go in order). After an edit that makes a signal read a later
/// one (a new signal is written at the end of the patch), the signals are
/// put back in an order that works: each one moves only if it has to, into
/// the place of another signal, so the rest of the patch stays as it is.
fn order_signals(source: &str, patch: &PatchDecl) -> Result<String, String> {
    let graph = PatchGraph::build(source, patch);
    let signals: Vec<&GraphNode> = graph.nodes.iter().filter(|node| node.kind == NodeKind::Signal).collect();
    let index_of = |id: &str| signals.iter().position(|signal| signal.id == id);
    // The signals each signal reads (by index).
    let mut reads: Vec<Vec<usize>> = vec![Vec::new(); signals.len()];
    for link in &graph.links {
        let (Some(from), Some(reader)) = (index_of(&link.from), graph.node(&link.to)) else { continue };
        if let Some(to) = index_of(&reader.owner)
            && from != to
            && !reads[to].contains(&from)
        {
            reads[to].push(from);
        }
    }
    if reads.iter().enumerate().all(|(to, from)| from.iter().all(|&from| from < to)) {
        return Ok(source.to_owned());
    }
    // Stable topological order: the first signal in the file whose reads are all placed.
    let mut order = Vec::with_capacity(signals.len());
    let mut placed = vec![false; signals.len()];
    while order.len() < signals.len() {
        let Some(next) = (0..signals.len()).find(|&i| !placed[i] && reads[i].iter().all(|&from| placed[from])) else {
            let names: Vec<&str> = (0..signals.len()).filter(|&i| !placed[i]).map(|i| signals[i].title.as_str()).collect();
            return Err(format!("signals {} read each other", names.join(", ")));
        };
        placed[next] = true;
        order.push(next);
    }
    let doc = Doc { source, patch, graph: graph.clone() };
    let ranges: Vec<TextEdit> = signals.iter().map(|signal| doc.member_range(signal)).collect();
    let edits: Vec<TextEdit> = order
        .iter()
        .enumerate()
        .filter(|(slot, signal)| slot != *signal)
        .map(|(slot, &signal)| {
            let text = slice(source, Span::new(FileId(0), ranges[signal].start, ranges[signal].end)).to_owned();
            TextEdit { start: ranges[slot].start, end: ranges[slot].end, text }
        })
        .collect();
    Ok(apply_text_edits(source, &edits))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLUB: &str = r#"// The club.
@persistent
patch Club {
    /// Overall brightness.
    gain: float = 1.0

    /// Kick: low band.
    @node(400, 0)
    signal kick = audio.bus("Music").band(Low).follow(attack: 5ms, release: 120ms)
    signal swell = lfo(sine, period: 4.0).range(0.2, 1.0)
    signal knob = midi.cc(channel: 1, number: 21)

    bind Light("Stage Wash").intensity <- kick.range(0.0, 8000.0).smooth(20ms)
    bind RenderSettings.height_fog.density <- swell * knob * gain

    on tick(dt) {
        gain = 1.0
    }
}
"#;

    fn graph(source: &str) -> PatchGraph {
        graph_of(source, None).expect("a patch")
    }

    fn edit(source: &str, edit: GraphEdit) -> String {
        apply(source, None, &edit).unwrap_or_else(|e| panic!("{e}")).text
    }

    #[test]
    fn members_and_expressions_become_nodes() {
        let g = graph(CLUB);
        assert_eq!(g.patch, "Club");
        assert!(g.persistent);
        let kick = g.node("s:kick").unwrap();
        assert!(kick.placed);
        assert_eq!(kick.pos, [400.0, 0.0]);
        assert_eq!(kick.doc.as_deref(), Some("Kick: low band."));
        let follow = g.node("s:kick/value").unwrap();
        assert_eq!(follow.op, ".follow");
        assert_eq!(follow.pin("attack").unwrap().value.as_deref(), Some("5ms"));
        let band = g.node("s:kick/value/in").unwrap();
        assert_eq!(band.op, "audio.band");
        assert_eq!(band.prop("bus").unwrap().value, "\"Music\"");
        assert_eq!(band.prop("band").unwrap().value, "Low");
        // Expression trees sit to the left of their member.
        assert!(follow.pos[0] < kick.pos[0] && band.pos[0] < follow.pos[0]);
        assert_eq!(g.node("s:swell/value/in").unwrap().prop("shape").unwrap().value, "sine");
        assert_eq!(g.node("s:knob/value").unwrap().op, "midi.cc");
        // Wires: reading a signal by name.
        assert!(g.links.contains(&GraphLink { from: "s:kick".into(), to: "b:0/value/in".into(), pin: "in".into() }));
        assert!(g.links.contains(&GraphLink { from: "f:gain".into(), to: "b:1/value".into(), pin: "b".into() }));
        let bind = g.node("b:0").unwrap();
        assert_eq!(bind.title, "Light(\"Stage Wash\").intensity");
        assert_eq!(g.node("b:1/value").unwrap().op, "mul");
        let code = g.node("c:0").unwrap();
        assert_eq!(code.kind, NodeKind::Code);
        assert_eq!(code.title, "on tick");
        // Unplaced members do not overlap.
        let swell = g.node("s:swell").unwrap();
        let knob = g.node("s:knob").unwrap();
        assert!(knob.pos[1] >= swell.pos[1] + swell.size()[1]);
    }

    #[test]
    fn flat_audio_forms_and_namespaces_without_parentheses() {
        let g = graph("patch P {\n    signal a = audio.spectrum(\"Music\", 3) * clock.beats\n    signal b = audio.band(Mid)\n}\n");
        let spectrum = g.node("s:a/value/a").unwrap();
        assert_eq!(spectrum.op, "audio.spectrum");
        assert_eq!(spectrum.prop("bus").unwrap().value, "\"Music\"");
        assert_eq!(spectrum.prop("index").unwrap().value, "3");
        assert_eq!(g.node("s:a/value/b").unwrap().op, "clock.beats");
        let band = g.node("s:b/value").unwrap();
        assert_eq!(band.prop("bus").unwrap().value, "\"Master\"");
        assert_eq!(band.prop("band").unwrap().value, "Mid");
    }

    #[test]
    fn moving_writes_only_the_attribute() {
        let moved = edit(CLUB, GraphEdit::Move { node: "s:kick".into(), x: 120.4, y: -40.0 });
        assert!(moved.contains("@node(120, -40)\n    signal kick"));
        assert_eq!(moved.matches("@node").count(), 1);
        // A member without position gets one, keeping its doc comment above.
        let moved = edit(CLUB, GraphEdit::Move { node: "s:swell".into(), x: 10.0, y: 20.0 });
        assert!(moved.contains("    @node(10, 20)\n    signal swell"), "{moved}");
        // An expression node moves its member.
        let g = graph(CLUB);
        let follow = g.node("s:kick/value").unwrap().pos;
        let moved = edit(CLUB, GraphEdit::Move { node: "s:kick/value".into(), x: follow[0] + 50.0, y: follow[1] });
        assert!(moved.contains("@node(450, 0)"));
        // Comments and the rest stay as they are.
        assert!(moved.starts_with("// The club.\n@persistent\n"));
        assert!(moved.contains("    /// Kick: low band.\n"));
    }

    #[test]
    fn constants_change_in_place_or_as_named_arguments() {
        let changed = edit(CLUB, GraphEdit::SetValue { node: "s:kick/value".into(), pin: "release".into(), value: "200ms".into() });
        assert!(changed.contains(".follow(attack: 5ms, release: 200ms)"));
        let changed = edit(CLUB, GraphEdit::SetValue { node: "s:kick/value/in".into(), pin: "band".into(), value: "High".into() });
        assert!(changed.contains("audio.bus(\"Music\").band(High)"));
        let changed = edit(CLUB, GraphEdit::SetValue { node: "s:swell/value/in".into(), pin: "phase".into(), value: "0.25".into() });
        assert!(changed.contains("lfo(sine, period: 4.0, phase: 0.25)"), "{changed}");
        let changed = edit(CLUB, GraphEdit::SetValue { node: "b:0".into(), pin: "target".into(), value: "Light(\"Back\").intensity".into() });
        assert!(changed.contains("bind Light(\"Back\").intensity <- kick"));
        let changed = edit(CLUB, GraphEdit::SetValue { node: "f:gain".into(), pin: "default".into(), value: "2.0".into() });
        assert!(changed.contains("gain: float = 2.0"));
        assert!(apply(CLUB, None, &GraphEdit::SetValue { node: "s:kick/value".into(), pin: "release".into(), value: "1 +".into() }).is_err());
        assert!(apply(CLUB, None, &GraphEdit::SetValue { node: "c:0".into(), pin: "x".into(), value: "1".into() }).is_err());
    }

    #[test]
    fn connecting_writes_names_and_shares_expressions_as_signals() {
        // A signal into a pin: its name.
        let changed = edit(CLUB, GraphEdit::Connect { from: "s:swell".into(), to: "s:kick/value".into(), pin: "release".into() });
        assert!(changed.contains("release: swell)"));
        // A signal reads only earlier signals: `swell` moves before `kick`.
        assert!(changed.find("signal swell").unwrap() < changed.find("signal kick").unwrap(), "{changed}");
        let module = parse(FileId(0), &lex(FileId(0), &changed)).module;
        let checked = crate::checker::check_module(&module, &Default::default());
        assert!(checked.diagnostics.iter().all(|d| !(d.code == "T0222" && d.message.contains("swell"))), "{:?}", checked.diagnostics);
        // Signals that would read each other are refused.
        assert!(apply(&changed, None, &GraphEdit::Connect { from: "s:kick".into(), to: "s:swell/value".into(), pin: "min".into() }).is_err());
        // Into an operand: parentheses when needed.
        let changed = edit(CLUB, GraphEdit::Connect { from: "s:knob".into(), to: "b:1/value".into(), pin: "b".into() });
        assert!(changed.contains("<- swell * knob * knob"), "{changed}");
        // An expression read in a second place becomes a signal.
        let outcome = apply(CLUB, None, &GraphEdit::Connect { from: "s:kick/value/in".into(), to: "b:1/value/a".into(), pin: "b".into() }).unwrap();
        assert_eq!(outcome.node.as_deref(), Some("s:band1"));
        assert!(outcome.text.contains("signal kick = band1.follow("), "{}", outcome.text);
        assert!(outcome.text.contains("signal band1 = audio.bus(\"Music\").band(Low)"));
        assert!(outcome.text.contains("<- swell * band1 * gain"));
        // Not into itself, not from a bind.
        assert!(apply(CLUB, None, &GraphEdit::Connect { from: "s:kick/value".into(), to: "s:kick/value/in".into(), pin: "bus".into() }).is_err());
        assert!(apply(CLUB, None, &GraphEdit::Connect { from: "b:0".into(), to: "s:kick".into(), pin: "value".into() }).is_err());
        // Constants are not pins.
        assert!(apply(CLUB, None, &GraphEdit::Connect { from: "s:knob".into(), to: "s:kick/value/in".into(), pin: "bus".into() }).is_err());
    }

    #[test]
    fn disconnecting_and_removing() {
        let changed = edit(CLUB, GraphEdit::Disconnect { node: "b:1/value".into(), pin: "b".into() });
        assert!(changed.contains("<- swell * knob * 1.0"), "{changed}");
        // Bypass a filter: its input takes its place.
        let changed = edit(CLUB, GraphEdit::Remove { node: "b:0/value".into() });
        assert!(changed.contains("<- kick.range(0.0, 8000.0)\n"), "{changed}");
        // Remove a signal: its lines and doc go, readers get a constant.
        let changed = edit(CLUB, GraphEdit::Remove { node: "s:kick".into() });
        assert!(!changed.contains("signal kick"));
        assert!(!changed.contains("Kick: low band"));
        assert!(changed.contains("<- 0.0.range(0.0, 8000.0)") || changed.contains("<- (0.0).range"), "{changed}");
        assert!(graph_of(&changed, None).is_some());
        // A bind goes with its line.
        let changed = edit(CLUB, GraphEdit::Remove { node: "b:1".into() });
        assert!(!changed.contains("height_fog"));
        assert!(apply(CLUB, None, &GraphEdit::Remove { node: "c:0".into() }).is_err());
    }

    #[test]
    fn adding_nodes() {
        let outcome = apply(CLUB, None, &GraphEdit::Add { op: "lfo".into(), x: -300.0, y: 500.0, name: None, into: None, from: None }).unwrap();
        assert_eq!(outcome.node.as_deref(), Some("s:lfo1/value"));
        assert!(outcome.text.contains("    @node(-300, 500)\n    signal lfo1 = lfo(sine, period: 1.0)\n}"), "{}", outcome.text);
        let g = graph(&outcome.text);
        assert_eq!(g.node("s:lfo1/value").unwrap().op, "lfo");
        // Into a pin: the old expression becomes the first input.
        let outcome = apply(CLUB, None, &GraphEdit::Add { op: ".smooth".into(), x: 0.0, y: 0.0, name: None, into: Some(("s:knob".into(), "value".into())), from: None }).unwrap();
        assert!(outcome.text.contains("signal knob = midi.cc(channel: 1, number: 21).smooth(0.1)"), "{}", outcome.text);
        // From an output: wraps the expression.
        let outcome = apply(CLUB, None, &GraphEdit::Add { op: ".invert".into(), x: 0.0, y: 0.0, name: None, into: None, from: Some("b:1/value".into()) }).unwrap();
        assert!(outcome.text.contains("<- (swell * knob * gain).invert()"), "{}", outcome.text);
        // From a signal: a new signal reading it.
        let outcome = apply(CLUB, None, &GraphEdit::Add { op: "add".into(), x: 0.0, y: 0.0, name: Some("both".into()), into: None, from: Some("s:kick".into()) }).unwrap();
        assert!(outcome.text.contains("signal both = kick + 0.0"), "{}", outcome.text);
        // Members.
        let outcome = apply(CLUB, None, &GraphEdit::Add { op: "bind".into(), x: 10.0, y: 10.0, name: None, into: None, from: Some("s:kick".into()) }).unwrap();
        assert_eq!(outcome.node.as_deref(), Some("b:2"));
        assert!(outcome.text.contains("bind Light(\"Light\").intensity <- kick"));
        assert!(apply(CLUB, None, &GraphEdit::Add { op: "signal".into(), x: 0.0, y: 0.0, name: Some("kick".into()), into: None, from: None }).is_err());
        assert!(apply(CLUB, None, &GraphEdit::Add { op: "nope".into(), x: 0.0, y: 0.0, name: None, into: None, from: None }).is_err());
    }

    #[test]
    fn renaming_follows_every_reader() {
        let changed = edit(CLUB, GraphEdit::Rename { node: "f:gain".into(), name: "level".into() });
        assert!(changed.contains("level: float = 1.0"));
        assert!(changed.contains("* knob * level"));
        assert!(changed.contains("        level = 1.0"));
        assert!(!changed.contains("gain"));
        assert!(apply(CLUB, None, &GraphEdit::Rename { node: "s:kick".into(), name: "swell".into() }).is_err());
        assert!(apply(CLUB, None, &GraphEdit::Rename { node: "s:kick".into(), name: "2x".into() }).is_err());
    }

    #[test]
    fn every_library_node_compiles_in_a_patch() {
        for def in LIBRARY.iter().filter(|def| !def.kind.is_member()) {
            let code = fill_template(def, &BTreeMap::new());
            let source = format!("patch P {{\n    signal x = {code}\n}}\n");
            let module = parse_source(&source);
            let patch = find_patch(&module, Some("P")).unwrap_or_else(|| panic!("{}: {source}", def.op));
            let (_, diagnostics) = crate::live::compile_patch(patch);
            assert!(diagnostics.is_empty(), "{}: {source} {diagnostics:?}", def.op);
            // And the graph reads it back as the same node (`-0.0` is a constant).
            if parse_value(&code).is_some_and(|expr| is_literal(&expr)) {
                continue;
            }
            let g = PatchGraph::build(&source, patch);
            let node = g.node("s:x/value").unwrap_or_else(|| panic!("{}: no node", def.op));
            assert_eq!(node.op, def.op, "{source}");
        }
    }

    #[test]
    fn edits_that_break_the_text_are_refused() {
        // A keyword as a name would not parse.
        assert!(apply(CLUB, None, &GraphEdit::Rename { node: "s:kick".into(), name: "signal".into() }).is_err());
        assert!(apply("signal x = 1", None, &GraphEdit::Move { node: "s:x".into(), x: 0.0, y: 0.0 }).is_err());
    }
}
