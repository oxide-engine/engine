//! The drawing of an animation graph (`.oxanim`): the nodes that make the pose, the
//! states of a machine with their transitions, the plane of a blend space. A double
//! click goes into a state machine, a state or a blend space; the trail above goes
//! back.
//!
//! While the animation plays it shows what happens: how much each node counts, the
//! current state, the transition that has just fired, the point of the blend space.
//! It is the character of the preview, or one of the level.
//!
//! What is chosen is the selection of the [`AnimSession`], shared with the tables
//! (`anim_document.rs`) and with the Inspector (`anim_inspector.rs`).

use super::anim_document::{AnimSession, CANVAS_NAME, Selection, anim_panel};
use super::anim_edit::{self, Inside, NewNode, Place};
use crate::i18n::{tr, tr_dyn, trf};
use crate::node_canvas::{self, Camera, Decoration, HEADER, Hit, MenuItem, Overlay, PADDING, Point, ROW, Scene, SceneArrow, SceneComment, SceneNode, ScenePin, SceneWire, SearchMenu};
use crate::{actions, icons, ui};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels,
    Point as ScreenPoint, Render, ScrollEvent, SharedString, Subscription, Window, canvas, div, point, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use oxide_protocol::animation::{
    ANY_STATE, AnimGraphDef, AnimatorState, GraphComment, IkTarget, MachineState, Motion, NodeKind, PoseGraph, PoseNode, StateMachineDef, TransitionBlend, arrange, path_text,
};
use serde_json::json;
use std::collections::BTreeMap;

const DRAG_THRESHOLD: f32 = 3.;
const WIDTH: f32 = 196.;
const COLUMN: f32 = 244.;
const LINE: f32 = 150.;
/// The box on the right that takes the pose of the graph.
const OUTPUT: u64 = 1 << 40;
/// The box a transition from any state leaves.
const ANY: u64 = OUTPUT + 1;
const ENTRY: u64 = OUTPUT + 2;
const COMMENTS: u64 = 1 << 32;
/// Seconds a transition that fired stays lit.
const GLOW: f32 = 1.2;

const POSE: u32 = 0xd0d4da;
const MACHINE: u32 = 0x7a5ba5;
const STATE: u32 = 0x4a5563;

/// The colour of the title of a node.
pub fn kind_color(kind: &NodeKind) -> u32 {
    match kind {
        NodeKind::Play(_) => 0x3f7d4f,
        NodeKind::StateMachine(_) => MACHINE,
        NodeKind::RestPose => 0x5d6d3a,
        NodeKind::MotionMatching(_) => 0x2f8f7a,
        NodeKind::SavedPose(_) => 0x4f7f8a,
        NodeKind::Blend(_) | NodeKind::Additive(_) | NodeKind::Inertialization(_) => 0x3b6ea5,
        NodeKind::TwoBoneIk(_) | NodeKind::LookAt(_) | NodeKind::FootIk(_) => 0xa5693b,
    }
}

fn category_color(category: &str) -> u32 {
    match category {
        "Poses" | "Clips" => 0x3f7d4f,
        "Mix" => 0x3b6ea5,
        "Correct" => 0xa5693b,
        "States" => MACHINE,
        _ => 0x4f7f8a,
    }
}

/// What a state or a clip node plays, in a few words.
pub fn motion_label(motion: &Motion) -> String {
    match motion {
        Motion::Clip(clip) => clip.clone(),
        Motion::BlendSpace1D { param, points } => trf("{count} clips by {param}", &[("count", &points.len()), ("param", param)]),
        Motion::BlendSpace2D { x, y, points } => trf("{count} clips by {x} and {y}", &[("count", &points.len()), ("x", x), ("y", y)]),
        Motion::Graph(graph) if graph.nodes.len() == 1 => tr("Graph of one node").to_string(),
        Motion::Graph(graph) => trf("Graph of {count} nodes", &[("count", &graph.nodes.len())]),
    }
}

/// `color` as bright as `k` (0–1).
fn faded(color: u32, k: f32) -> u32 {
    let k = 0.35 + 0.65 * k.clamp(0., 1.);
    [16, 8, 0].iter().map(|shift| (((color >> shift) & 0xff) as f32 * k) as u32).fold(0, |sum, c| (sum << 8) | c)
}

fn percent(weight: f32) -> SharedString {
    format!("{:.0}%", weight * 100.).into()
}

/// The places of the states that have none: the starting one, then those it leads to.
pub fn state_places(machine: &StateMachineDef) -> BTreeMap<String, (f32, f32)> {
    let mut column: BTreeMap<&str, usize> = BTreeMap::new();
    let mut open = vec![(machine.default_state.as_str(), 0)];
    while !open.is_empty() {
        let (name, depth) = open.remove(0);
        if column.contains_key(name) || machine.state(name).is_none() {
            continue;
        }
        column.insert(name, depth);
        open.extend(machine.transitions.iter().filter(|t| t.from == name).map(|t| (t.to.as_str(), depth + 1)));
    }
    let last = column.values().copied().max().unwrap_or(0) + 1;
    let mut used: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for state in &machine.states {
        let depth = column.get(state.name.as_str()).copied().unwrap_or(last);
        let row = used.entry(depth).or_default();
        // Every other column lower: an arrow that skips one does not cross its box.
        let place = (depth as f32 * COLUMN, *row as f32 * 130. + if depth % 2 == 1 { 95. } else { 0. });
        *row += 1;
        out.insert(state.name.clone(), state.at.unwrap_or(place));
    }
    out
}

/// Writes the places the editor found: from the first change made by hand the nodes
/// stay where they are seen.
fn fix_places(def: &mut AnimGraphDef, place: &Place) {
    if let Some(graph) = place.graph_mut(def) {
        let places = arrange(graph, COLUMN, LINE);
        graph.nodes.iter_mut().for_each(|node| node.at = node.at.or(places.get(&node.name).copied()));
    } else if let (Inside::Machine(_), Some(machine)) = (&place.inside, place.states_mut(def)) {
        let places = state_places(machine);
        machine.states.iter_mut().for_each(|state| state.at = state.at.or(places.get(&state.name).copied()));
    }
}

/// What the preview, or the character of the level, says about the animation.
struct Live<'a> {
    state: Option<&'a AnimatorState>,
}

impl Live<'_> {
    fn weight(&self, path: &str) -> Option<f32> {
        self.state?.nodes.iter().find(|(p, _)| p == path).map(|(_, w)| *w)
    }

    fn machine(&self, path: &str) -> Option<&MachineState> {
        self.state?.machines.iter().find(|m| m.path == path)
    }

    fn param(&self, name: &str) -> Option<f32> {
        self.state?.params.iter().find(|p| p.name == name)?.value.as_f64().map(|v| v as f32)
    }
}

/// The two parts of a value row of a node.
fn row(row: usize, label: impl Into<SharedString>, value: impl Into<SharedString>) -> Decoration {
    Decoration::Row { row, label: label.into(), value: value.into(), color: 0xc8c8c8 }
}

/// What is written on a node, under its pins.
fn node_rows(node: &PoseNode, live: Option<&MachineState>) -> Vec<(SharedString, SharedString)> {
    let weight = |weight: f32, by: &str| -> (SharedString, SharedString) {
        let told = match (by.is_empty(), weight == 1.0) {
            (true, _) => format!("{weight:.2}"),
            (false, true) => by.to_owned(),
            (false, false) => format!("{by} × {weight:.2}"),
        };
        (tr("Weight"), told.into())
    };
    let mask = |mask: &[String], exclude: &[String]| {
        let without = exclude.iter().map(|bone| format!("−{bone}"));
        let told: Vec<String> = mask.iter().cloned().chain(without).collect();
        (!told.is_empty()).then(|| (tr("Bones"), SharedString::from(told.join(", "))))
    };
    match &node.node {
        NodeKind::RestPose => Vec::new(),
        NodeKind::Play(play) => vec![(tr("Plays"), motion_label(&play.motion).into())],
        NodeKind::StateMachine(machine) => vec![match live {
            Some(live) => (tr("State"), live.state.clone().into()),
            None => (tr("Starts in"), machine.default_state.clone().into()),
        }],
        NodeKind::Blend(blend) => std::iter::once(weight(blend.weight, &blend.weight_by)).chain(mask(&blend.mask, &blend.mask_exclude)).collect(),
        NodeKind::Additive(additive) => std::iter::once(weight(additive.weight, &additive.weight_by)).chain(mask(&additive.mask, &additive.mask_exclude)).collect(),
        NodeKind::Inertialization(inertia) => vec![(tr("Absorbs in"), format!("{:.2} s", inertia.duration).into())],
        NodeKind::SavedPose(saved) => vec![(tr("Pose of"), saved.node.clone().into())],
        NodeKind::MotionMatching(matching) => vec![(tr("Set"), matching.set.clone().into())],
        NodeKind::TwoBoneIk(ik) => vec![
            (tr("Chain"), ik.tip.clone().into()),
            (tr("Target"), match &ik.target {
                IkTarget::Param(param) => param.clone().into(),
                IkTarget::Bone { bone, .. } => bone.clone().into(),
            }),
        ],
        NodeKind::LookAt(look) => vec![(tr("Target"), look.target.clone().into())],
        NodeKind::FootIk(feet) => vec![(tr("Pelvis"), feet.pelvis.clone().into())],
    }
}

fn node_size(pins: usize, rows: usize) -> Point {
    [WIDTH, HEADER + (pins + rows).max(1) as f32 * ROW + PADDING]
}

fn pin(name: &str, label: SharedString, row: usize, color: u32, connected: bool) -> ScenePin {
    let hint = (!connected).then(|| (tr("connect it"), 0xd08050));
    ScenePin { name: name.to_owned(), label, color, connected, row, hint }
}

/// The nodes of a graph, with the box of the output.
fn graph_scene(def: &AnimGraphDef, place: &Place, graph: &PoseGraph, selection: &Selection, live: &Live) -> Scene {
    let places = arrange(graph, COLUMN, LINE);
    let chosen = |name: &str| matches!(selection, Selection::Nodes(names) if names.iter().any(|n| n == name));
    let index = |name: &str| graph.nodes.iter().position(|n| n.name == name).map(|i| i as u64);
    let weight = |name: &str| live.weight(&path_text(&place.path, name));
    let used: Vec<&str> = graph.order_from(&graph.output).unwrap_or_default().iter().map(|n| n.name.as_str()).collect();
    let errors = def.validate();
    let mut scene = Scene::default();
    for (i, node) in graph.nodes.iter().enumerate() {
        let (x, y) = places.get(&node.name).copied().unwrap_or_default();
        let path = path_text(&place.path, &node.name);
        let inputs = node.node.inputs();
        let rows = node_rows(node, live.machine(&path));
        let counts = weight(&node.name);
        let title = if node.name == node.node.title() { node.name.clone() } else { format!("{} · {}", node.name, tr_dyn(node.node.title())) };
        let mut drawn = SceneNode {
            id: i as u64,
            pos: [x, y],
            size: node_size(inputs.len(), rows.len()),
            title: title.into(),
            header: kind_color(&node.node),
            selected: chosen(&node.name),
            error: errors.iter().any(|e| e.contains(&format!("\"{path}\""))),
            // Nothing takes it, or it does not count now.
            dim: !used.contains(&node.name.as_str()) || counts == Some(0.0),
            badge: counts.filter(|w| *w > 0.0).map(|w| (percent(w), 0xe8f0e8)),
            ..Default::default()
        };
        let taken = used.contains(&node.name.as_str()) || graph.nodes.iter().any(|n| n.node.inputs().iter().any(|(_, from)| *from == node.name));
        drawn.outputs.push(ScenePin { hint: None, ..pin("out", "".into(), 0, POSE, taken) });
        for (r, (name, from)) in inputs.iter().enumerate() {
            let label = if *name == "base" { tr("Base") } else { tr("Pose") };
            drawn.inputs.push(pin(name, label, r, POSE, index(from).is_some()));
            if let Some(from_index) = index(from) {
                let color = faded(POSE, weight(from).unwrap_or(1.0).min(counts.unwrap_or(1.0)));
                let selected = drawn.selected || chosen(from);
                scene.wires.push(SceneWire { from: (from_index, "out".into()), to: (i as u64, (*name).to_owned()), color, selected, scope: None });
            }
        }
        // Beside the output, when no pose goes in.
        let first = inputs.len();
        drawn.decorations = rows.into_iter().enumerate().map(|(r, (label, value))| row(first + r, label, value)).collect();
        scene.nodes.push(drawn);
    }
    // The pose that comes out.
    if let Some(output) = index(&graph.output) {
        let (x, y) = places.get(&graph.output).copied().unwrap_or_default();
        let title = if place.path.is_empty() { tr("Final Pose") } else { tr("Pose of the State") };
        scene.nodes.push(SceneNode {
            id: OUTPUT,
            pos: [x + COLUMN, y],
            size: [150., HEADER + ROW + PADDING],
            title,
            header: 0x8a5a2b,
            inputs: vec![pin("pose", tr("Pose"), 0, POSE, true)],
            ..Default::default()
        });
        scene.wires.push(SceneWire { from: (output, "out".into()), to: (OUTPUT, "pose".into()), color: POSE, selected: false, scope: None });
    }
    scene.comments = graph
        .comments
        .iter()
        .enumerate()
        .map(|(i, comment)| SceneComment {
            id: COMMENTS + i as u64,
            pos: [comment.at.0, comment.at.1],
            size: [comment.size.0, comment.size.1],
            title: comment.title.clone().into(),
            color: [comment.color.0, comment.color.1, comment.color.2],
            selected: *selection == Selection::Comment(i),
        })
        .collect();
    scene
}

/// The states of a machine and the arrows between them.
fn machine_scene(place: &Place, machine: &StateMachineDef, selection: &Selection, live: &Live) -> Scene {
    let places = state_places(machine);
    let Inside::Machine(name) = &place.inside else { return Scene::default() };
    let now = live.machine(&path_text(&place.path, name));
    let index = |name: &str| if name == ANY_STATE { Some(ANY) } else { machine.states.iter().position(|s| s.name == name).map(|i| i as u64) };
    let mut scene = Scene::default();
    let out = |color| vec![ScenePin { name: "out".into(), color, connected: true, ..Default::default() }];
    for (i, state) in machine.states.iter().enumerate() {
        let (x, y) = places.get(&state.name).copied().unwrap_or_default();
        let current = now.filter(|now| now.state == state.name);
        let fading = now.and_then(|now| now.fading.iter().find(|(n, _)| *n == state.name).map(|(_, w)| *w));
        let mut drawn = SceneNode {
            id: i as u64,
            pos: [x, y],
            size: [180., HEADER + ROW + PADDING],
            title: state.name.clone().into(),
            header: if current.is_some() { 0x2f7d4a } else if fading.is_some() { 0x6b6a35 } else { STATE },
            selected: matches!(selection, Selection::States(names) if names.contains(&state.name)),
            outputs: out(0x9aa4b0),
            decorations: vec![row(0, "", motion_label(&state.motion))],
            ..Default::default()
        };
        if let Some(current) = current {
            let left: f32 = current.fading.iter().map(|(_, w)| *w).sum();
            drawn.badge = Some((percent(1.0 - left), 0xe8f0e8));
            drawn.decorations.push(Decoration::Meter { fraction: current.normalized_time, label: "".into(), color: 0x6fd08a });
        } else if let Some(weight) = fading {
            drawn.badge = Some((percent(weight), 0xe8e0b0));
        }
        scene.nodes.push(drawn);
    }
    let corner = places.values().fold([f32::MAX; 2], |low, p| [low[0].min(p.0), low[1].min(p.1)]);
    scene.nodes.push(SceneNode { id: ANY, pos: [corner[0] + 10., corner[1] - 110.], size: [130., HEADER + ROW], title: tr("Any State"), header: 0x5a4a35, outputs: out(0xc0a070), ..Default::default() });
    if let Some(first) = places.get(&machine.default_state) {
        scene.nodes.push(SceneNode { id: ENTRY, pos: [first.0 - 160., first.1 + 12.], size: [90., HEADER], title: tr("Entry"), header: 0x35603f, ..Default::default() });
    }
    for (i, transition) in machine.transitions.iter().enumerate() {
        let (Some(from), Some(to)) = (index(&transition.from), index(&transition.to)) else { continue };
        let ago = now.and_then(|now| now.transition).filter(|(t, _)| *t == i).map(|(_, ago)| ago);
        let glow = ago.map_or(0.0, |ago| (1.0 - ago / GLOW).max(0.0));
        let color = if glow > 0.0 {
            0x6fd08a
        } else if transition.blend == TransitionBlend::Inertial {
            0xb59ae0
        } else {
            0x9aa4b0
        };
        scene.arrows.push(SceneArrow { from, to, color, selected: *selection == Selection::Transition(i), glow });
    }
    if let Some(first) = index(&machine.default_state) {
        scene.arrows.push(SceneArrow { from: ENTRY, to: first, color: 0x5f9f6f, ..Default::default() });
    }
    scene
}

// ---------------------------------------------------------------------------
// The plane of a blend space

/// A blend space as points on a plane; on a line `y` is always 0.
struct Space {
    flat: bool,
    axes: [String; 2],
    points: Vec<(Point, String)>,
}

impl Space {
    fn of(motion: &Motion) -> Option<Self> {
        match motion {
            Motion::BlendSpace1D { param, points } => {
                Some(Self { flat: true, axes: [param.clone(), String::new()], points: points.iter().map(|(x, clip)| ([*x, 0.], clip.clone())).collect() })
            }
            Motion::BlendSpace2D { x, y, points } => {
                Some(Self { flat: false, axes: [x.clone(), y.clone()], points: points.iter().map(|((x, y), clip)| ([*x, *y], clip.clone())).collect() })
            }
            _ => None,
        }
    }

    /// The range of the axes: the points, with room around them.
    fn range(&self) -> (Point, Point) {
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        for (p, _) in &self.points {
            for axis in 0..2 {
                low[axis] = low[axis].min(p[axis]);
                high[axis] = high[axis].max(p[axis]);
            }
        }
        for axis in 0..2 {
            if low[axis] > high[axis] {
                (low[axis], high[axis]) = (0., 1.);
            }
            let room = ((high[axis] - low[axis]) * 0.15).max(0.1);
            (low[axis], high[axis]) = (low[axis] - room, high[axis] + room);
        }
        (low, high)
    }
}

/// Values a person would choose for the lines of an axis.
fn ticks(low: f32, high: f32) -> Vec<f32> {
    let raw = ((high - low) / 6.).max(1e-6);
    let power = 10f32.powf(raw.log10().floor());
    let step = [1., 2., 5., 10.].iter().map(|k| k * power).find(|step| *step >= raw).unwrap_or(raw);
    let first = (low / step).ceil() as i32;
    (first..).map(|i| i as f32 * step).take_while(|v| *v <= high + step * 1e-3).collect()
}

/// A point of a blend space in its motion.
pub fn set_point(motion: &mut Motion, index: usize, to: Point) {
    match motion {
        Motion::BlendSpace1D { points, .. } => points.get_mut(index).into_iter().for_each(|p| p.0 = to[0]),
        Motion::BlendSpace2D { points, .. } => points.get_mut(index).into_iter().for_each(|p| p.0 = (to[0], to[1])),
        _ => {}
    }
}

pub fn add_point(motion: &mut Motion, clip: &str, at: Point) -> Option<usize> {
    match motion {
        Motion::BlendSpace1D { points, .. } => {
            points.push((at[0], clip.to_owned()));
            Some(points.len() - 1)
        }
        Motion::BlendSpace2D { points, .. } => {
            points.push(((at[0], at[1]), clip.to_owned()));
            Some(points.len() - 1)
        }
        _ => None,
    }
}

pub fn remove_point(motion: &mut Motion, index: usize) -> Result<(), String> {
    let count = match motion {
        Motion::BlendSpace1D { points, .. } => points.len(),
        Motion::BlendSpace2D { points, .. } => points.len(),
        _ => 0,
    };
    if count <= 1 {
        return Err("A blend space needs at least one clip.".into());
    }
    match motion {
        Motion::BlendSpace1D { points, .. } if index < count => drop(points.remove(index)),
        Motion::BlendSpace2D { points, .. } if index < count => drop(points.remove(index)),
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The panel

enum Drag {
    Pan { from: ScreenPoint<Pixels>, pan: [f32; 2], moved: bool, button: MouseButton },
    /// The boxes that move, from where they were.
    Move { from: Point, places: Vec<(u64, Point)>, moved: bool },
    Resize { from: Point, comment: usize, size: Point },
    /// A wire (or the arrow of a new transition); `taken`: the input it was taken from.
    Wire { node: u64, pin: String, output: bool, mouse: Point, taken: Option<(u64, String)> },
    Select { from: Point, to: Point, before: Vec<String> },
    /// A clip of the blend space, or the point where it is now (`None`).
    Point { index: Option<usize>, range: (Point, Point) },
}

/// What the menu can add.
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Node(NewNode),
    ClipNode(String),
    Saved(String),
    State(&'static str),
    ClipState(String),
    Point(String),
}

struct NodeMenu {
    at: ScreenPoint<Pixels>,
    graph: Point,
    /// The pin it was pulled from: a box, its pin, whether it is an output.
    pulled: Option<(u64, String, bool)>,
    search: Entity<InputState>,
    query: String,
    selected: usize,
    _subscription: Subscription,
}

pub struct AnimCanvasPanel {
    pub(super) focus: FocusHandle,
    pub(super) session: Entity<AnimSession>,
    camera: Camera,
    /// The place the camera was put on, and how large the canvas was. Until the user moves
    /// it, it follows the size of the panel.
    framed: Option<(Place, [f32; 2])>,
    moved: bool,
    drag: Option<Drag>,
    menu: Option<NodeMenu>,
    _observe: Subscription,
}

anim_panel!(AnimCanvasPanel, CANVAS_NAME, "Graph");

impl AnimCanvasPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, camera: Camera::default(), framed: None, moved: false, drag: None, menu: None, _observe: observe }
    }

    fn place(&self, cx: &App) -> Place {
        self.session.read(cx).place.clone()
    }

    fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.go(place, cx));
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.select(selection, cx));
    }

    /// Changes the definition, after the nodes were given the places they are seen in.
    fn edit<R>(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AnimGraphDef, &Place) -> Result<R, String>) -> Option<R> {
        let place = self.place(cx);
        self.session.update(cx, |s, cx| {
            s.try_edit(
                |def| {
                    fix_places(def, &place);
                    change(def, &place)
                },
                cx,
            )
        })
    }

    fn drag_edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AnimGraphDef, &Place)) {
        let place = self.place(cx);
        self.session.update(cx, |s, cx| {
            s.drag_edit(
                |def| {
                    fix_places(def, &place);
                    change(def, &place);
                },
                cx,
            )
        });
    }

    fn scene(&self, cx: &App) -> Scene {
        let session = self.session.read(cx);
        let Some(def) = session.def() else { return Scene::default() };
        let live = Live { state: session.state() };
        match &session.place.inside {
            Inside::Graph => session.place.graph(def).map(|graph| graph_scene(def, &session.place, graph, &session.selection, &live)),
            Inside::Machine(_) => session.place.states(def).map(|machine| machine_scene(&session.place, machine, &session.selection, &live)),
            Inside::Space { .. } => None,
        }
        .unwrap_or_default()
    }

    /// The name of a box: a node or a state.
    fn name_of(&self, id: u64, cx: &App) -> Option<String> {
        let session = self.session.read(cx);
        let (def, place) = (session.def()?, &session.place);
        match &place.inside {
            Inside::Graph => place.graph(def)?.nodes.get(usize::try_from(id).ok()?).map(|n| n.name.clone()),
            Inside::Machine(_) if id == ANY => Some(ANY_STATE.to_owned()),
            Inside::Machine(_) => place.states(def)?.states.get(usize::try_from(id).ok()?).map(|s| s.name.clone()),
            Inside::Space { .. } => None,
        }
    }

    fn chosen(&self, cx: &App) -> Vec<String> {
        match &self.session.read(cx).selection {
            Selection::Nodes(names) | Selection::States(names) => names.clone(),
            _ => Vec::new(),
        }
    }

    fn choose(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        let selection = match &self.session.read(cx).place.inside {
            _ if names.is_empty() => Selection::Nothing,
            Inside::Machine(_) => Selection::States(names),
            _ => Selection::Nodes(names),
        };
        self.select(selection, cx);
    }

    fn frame(&mut self, whole: bool, cx: &App) -> bool {
        let scene = self.scene(cx);
        let ids: Vec<u64> = if whole { Vec::new() } else { scene.nodes.iter().filter(|n| n.selected).map(|n| n.id).collect() };
        scene.bounds(&ids).is_some_and(|(origin, extent)| self.camera.frame(origin, extent, 0.35, 1.1))
    }

    // ----- the menu -------------------------------------------------------------

    fn offered(&self, menu: &NodeMenu, cx: &App) -> Vec<Entry> {
        let session = self.session.read(cx);
        let Some(def) = session.def() else { return Vec::new() };
        let clips = || def.clips.iter().map(|clip| clip.name.clone());
        let all: Vec<Entry> = match &session.place.inside {
            Inside::Graph => {
                // Pulled from an output: only what takes a pose.
                let takes = menu.pulled.as_ref().is_some_and(|(_, _, output)| *output);
                let nodes = NewNode::ALL.into_iter().filter(|n| *n != NewNode::Clip && (!takes || n.takes_a_pose())).map(Entry::Node);
                let saved = if session.place.path.is_empty() || takes { Vec::new() } else { def.graph.nodes.iter().map(|n| Entry::Saved(n.name.clone())).collect() };
                nodes.chain(clips().filter(|_| !takes).map(Entry::ClipNode)).chain(saved).collect()
            }
            Inside::Machine(_) => ["Animation", "Blend Space", "Graph"].into_iter().map(Entry::State).chain(clips().map(Entry::ClipState)).collect(),
            Inside::Space { .. } => clips().map(Entry::Point).collect(),
        };
        all.into_iter().filter(|entry| menu.query.trim().is_empty() || node_canvas::matches_words(&menu.query, &format!("{} {}", entry.title(), entry.description()))).collect()
    }

    fn open_menu(&mut self, at: ScreenPoint<Pixels>, pulled: Option<(u64, String, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.read(cx).is_graph {
            return;
        }
        let search = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder(tr("Search…"), window, cx);
            state
        });
        let subscription = cx.subscribe_in(&search, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if let Some(menu) = this.menu.as_mut() {
                    (menu.query, menu.selected) = (text, 0);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let selected = this.menu.as_ref().map_or(0, |menu| menu.selected);
                this.pick(selected, window, cx);
            }
            _ => {}
        });
        let graph = if matches!(self.session.read(cx).place.inside, Inside::Space { .. }) { self.value_at(at, None, cx).unwrap_or_default() } else { self.camera.to_graph(at) };
        let origin = self.camera.bounds.get().origin;
        search.update(cx, |input, cx| input.focus(window, cx));
        let at = point(at.x - origin.x, at.y - origin.y);
        self.menu = Some(NodeMenu { at, graph, pulled, search, query: String::new(), selected: 0, _subscription: subscription });
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        self.focus.focus(window, cx);
        let Some(entry) = self.offered(&menu, cx).get(index).cloned() else { return };
        let at = (menu.graph[0].round(), menu.graph[1].round());
        let bones: Vec<String> = self.session.read(cx).info.as_ref().map(|info| info.bones.iter().map(|(name, _)| name.clone()).collect()).unwrap_or_default();
        let pulled = menu.pulled.as_ref().and_then(|(id, pin, output)| Some((if *id == OUTPUT { String::new() } else { self.name_of(*id, cx)? }, pin.clone(), *output)));
        if let Entry::Point(clip) = &entry {
            let point = self.edit(cx, |def, place| place.motion_mut(def).and_then(|motion| add_point(motion, clip, menu.graph)).ok_or_else(String::new));
            if let Some(index) = point {
                self.select(Selection::Point(index), cx);
            }
            return;
        }
        let name = self.edit(cx, |def, place| {
            let first = def.clips.first().map(|clip| clip.name.clone()).unwrap_or_default();
            let gone = || "This graph is not there any more.".to_owned();
            let state = |def: &mut AnimGraphDef, name: &str, motion: Motion| {
                let machine = place.states_mut(def).ok_or_else(gone)?;
                let name = anim_edit::add_state(machine, name, motion, Some(at));
                if let Some((from, _, true)) = &pulled {
                    anim_edit::add_transition(machine, from, &name)?;
                }
                Ok(name)
            };
            let node = match &entry {
                Entry::Node(new) => anim_edit::add_node(def, place, *new, at, &bones),
                Entry::ClipNode(clip) => anim_edit::add_clip_node(def, place, clip, at),
                Entry::Saved(node) => anim_edit::add_saved_node(def, place, node, at),
                Entry::ClipState(clip) => return state(def, clip, Motion::Clip(clip.clone())),
                Entry::State(kind) => {
                    let motion = anim_edit::motion_of_kind(def, kind, &first);
                    return state(def, "New State", motion);
                }
                Entry::Point(_) => None,
            }
            .ok_or_else(gone)?;
            let graph = place.graph_mut(def).ok_or_else(gone)?;
            match &pulled {
                Some((from, _, true)) => {
                    let pin = graph.node(&node).and_then(|n| n.node.inputs().first().map(|(pin, _)| *pin));
                    if let Some(pin) = pin {
                        anim_edit::connect(graph, from, &node, pin)?;
                    }
                }
                Some((to, pin, false)) => anim_edit::connect(graph, &node, to, pin)?,
                None => {}
            }
            Ok(node)
        });
        if let Some(name) = name {
            self.choose(vec![name], cx);
        }
    }

    // ----- mouse and keys ---------------------------------------------------------

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.close_menu(window, cx);
        if event.button != MouseButton::Left {
            self.drag = Some(Drag::Pan { from: event.position, pan: self.camera.pan, moved: false, button: event.button });
            return;
        }
        if matches!(self.place(cx).inside, Inside::Space { .. }) {
            self.space_down(event, cx);
            return;
        }
        let p = self.camera.to_graph(event.position);
        let more = event.modifiers.control || event.modifiers.shift;
        let scene = self.scene(cx);
        match scene.hit_test(p) {
            Hit::Pin { node, pin, output } => {
                let source = scene.wires.iter().find(|w| !output && w.to == (node, pin.clone())).map(|w| w.from.0);
                match source {
                    Some(_) if event.modifiers.alt => self.unplug(node, &pin, cx),
                    // The wire of a connected input is taken off, to be put elsewhere.
                    Some(from) => self.drag = Some(Drag::Wire { node: from, pin: "out".into(), output: true, mouse: p, taken: Some((node, pin)) }),
                    None => self.drag = Some(Drag::Wire { node, pin, output, mouse: p, taken: None }),
                }
            }
            Hit::Node(id) | Hit::Hot(id) => {
                let Some(name) = self.name_of(id, cx).filter(|name| name != ANY_STATE) else {
                    self.drag = Some(Drag::Pan { from: event.position, pan: self.camera.pan, moved: false, button: MouseButton::Left });
                    return;
                };
                if event.click_count >= 2 {
                    self.enter(&name, cx);
                    return;
                }
                let mut names = self.chosen(cx);
                match names.iter().position(|other| *other == name) {
                    Some(at) if more => drop(names.remove(at)),
                    None if more => names.push(name),
                    None => names = vec![name],
                    Some(_) => {}
                }
                self.choose(names, cx);
                let scene = self.scene(cx);
                let places = scene.nodes.iter().filter(|n| n.selected).map(|n| (n.id, n.pos)).collect();
                self.drag = Some(Drag::Move { from: p, places, moved: false });
            }
            Hit::CommentTitle(id) => {
                let index = (id - COMMENTS) as usize;
                self.select(Selection::Comment(index), cx);
                // It takes along what is inside it.
                let Some(comment) = scene.comments.get(index) else { return };
                let inside = scene.nodes.iter().filter(|n| n.id < COMMENTS && node_canvas::inside(n.pos, comment.pos, comment.size)).map(|n| (n.id, n.pos));
                self.drag = Some(Drag::Move { from: p, places: inside.chain([(id, comment.pos)]).collect(), moved: false });
            }
            Hit::CommentResize(id) => {
                let index = (id - COMMENTS) as usize;
                self.select(Selection::Comment(index), cx);
                self.drag = scene.comments.get(index).map(|comment| Drag::Resize { from: p, comment: index, size: comment.size });
            }
            Hit::Arrow(index) => {
                let is_transition = self.with_machine(cx, |machine| index < machine.transitions.len()).unwrap_or(false);
                self.select(if is_transition { Selection::Transition(index) } else { Selection::Nothing }, cx);
            }
            Hit::Wire(index) if event.modifiers.alt => {
                if let Some((node, pin)) = scene.wires.get(index).map(|wire| wire.to.clone()) {
                    self.unplug(node, &pin, cx);
                }
            }
            Hit::Wire(_) | Hit::Empty => {
                if event.click_count >= 2 {
                    self.up(cx);
                    return;
                }
                let before = if more { self.chosen(cx) } else { Vec::new() };
                self.choose(before.clone(), cx);
                self.drag = Some(Drag::Select { from: p, to: p, before });
            }
        }
        cx.notify();
    }

    fn with_machine<R>(&self, cx: &App, f: impl FnOnce(&StateMachineDef) -> R) -> Option<R> {
        let session = self.session.read(cx);
        session.place.states(session.def()?).map(f)
    }

    /// Goes into a node or a state; one that only plays a clip shows it in the preview.
    fn enter(&mut self, name: &str, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(def) = session.def() else { return };
        if let Some(place) = session.place.enter(def, name) {
            self.go(place, cx);
            return;
        }
        let motion = match &session.place.inside {
            Inside::Machine(_) => session.place.states(def).and_then(|m| m.state(name)).map(|s| &s.motion),
            _ => session.place.graph(def).and_then(|g| g.node(name)).and_then(|n| match &n.node {
                NodeKind::Play(play) => Some(&play.motion),
                _ => None,
            }),
        };
        if let Some(Motion::Clip(clip)) = motion {
            let clip = clip.clone();
            self.session.update(cx, |s, cx| s.set(json!({ "clip": clip, "playing": true }), cx));
        }
    }

    /// One step back along the trail.
    fn up(&mut self, cx: &mut Context<Self>) {
        let trail = self.place(cx).trail();
        if trail.len() > 1 {
            let (from, _) = trail[trail.len() - 1].clone();
            let place = trail[trail.len() - 2].1.clone();
            self.go(place, cx);
            self.choose(vec![from], cx);
        }
    }

    fn unplug(&mut self, node: u64, pin: &str, cx: &mut Context<Self>) {
        let Some(name) = self.name_of(node, cx) else { return };
        self.edit(cx, |def, place| {
            if let Some(graph) = place.graph_mut(def) {
                anim_edit::disconnect(graph, &name, pin);
            }
            Ok(())
        });
    }

    fn drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let p = self.camera.to_graph(event.position);
        let zoom = self.camera.zoom;
        // On the grid of ten, without Ctrl.
        let snap = |v: f32| if event.modifiers.control { v.round() } else { (v / 10.).round() * 10. };
        match self.drag.as_mut() {
            None => return,
            Some(Drag::Pan { from, pan, moved, .. }) => {
                let (dx, dy) = (f32::from(event.position.x - from.x), f32::from(event.position.y - from.y));
                *moved |= dx.abs().max(dy.abs()) >= DRAG_THRESHOLD;
                if *moved {
                    self.camera.pan = [pan[0] + dx, pan[1] + dy];
                    self.moved = true;
                }
            }
            Some(Drag::Move { from, places, moved }) => {
                let by = [p[0] - from[0], p[1] - from[1]];
                *moved |= by[0].abs().max(by[1].abs()) * zoom >= DRAG_THRESHOLD;
                if !*moved {
                    return;
                }
                let places: Vec<(u64, (f32, f32))> = places.iter().map(|(id, at)| (*id, (snap(at[0] + by[0]), snap(at[1] + by[1])))).collect();
                self.drag_edit(cx, |def, place| {
                    for (id, to) in places {
                        let index = (id % COMMENTS) as usize;
                        if let Some(graph) = place.graph_mut(def) {
                            if id >= COMMENTS {
                                graph.comments.get_mut(index).into_iter().for_each(|c| c.at = to);
                            } else {
                                graph.nodes.get_mut(index).into_iter().for_each(|n| n.at = Some(to));
                            }
                        } else if let Some(machine) = place.states_mut(def) {
                            machine.states.get_mut(index).into_iter().for_each(|s| s.at = Some(to));
                        }
                    }
                });
            }
            Some(Drag::Resize { from, comment, size }) => {
                let (index, to) = (*comment, (snap(size[0] + p[0] - from[0]).max(120.), snap(size[1] + p[1] - from[1]).max(60.)));
                self.drag_edit(cx, |def, place| {
                    if let Some(comment) = place.graph_mut(def).and_then(|graph| graph.comments.get_mut(index)) {
                        comment.size = to;
                    }
                });
            }
            Some(Drag::Wire { mouse, .. }) => *mouse = p,
            Some(Drag::Select { from, to, before }) => {
                *to = p;
                let (from, mut names) = (*from, before.clone());
                for id in self.scene(cx).nodes_in_rect(from, p) {
                    if let Some(name) = self.name_of(id, cx).filter(|name| name != ANY_STATE && !names.contains(name)) {
                        names.push(name);
                    }
                }
                self.choose(names, cx);
            }
            Some(Drag::Point { index, range }) => {
                let (index, range) = (*index, *range);
                self.space_drag(index, range, event, cx);
            }
        }
        cx.notify();
    }

    fn drag_end(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(Drag::Pan { from, pan, moved, button }) if button != event.button => self.drag = Some(Drag::Pan { from, pan, moved, button }),
            Some(Drag::Pan { moved: false, button: MouseButton::Right, .. }) => self.open_menu(event.position, None, window, cx),
            Some(Drag::Move { .. } | Drag::Resize { .. } | Drag::Point { .. }) => self.session.update(cx, |s, cx| s.settle(cx)),
            Some(Drag::Wire { node, pin, output, taken, .. }) => self.drop_wire((node, pin, output), taken, event.position, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn drop_wire(&mut self, (node, pin, output): (u64, String, bool), taken: Option<(u64, String)>, at: ScreenPoint<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let scene = self.scene(cx);
        let hit = scene.hit_test(self.camera.to_graph(at));
        if matches!(self.place(cx).inside, Inside::Machine(_)) {
            let to = match hit {
                Hit::Node(id) | Hit::Pin { node: id, .. } if id != node && id < COMMENTS => id,
                Hit::Empty | Hit::Arrow(_) => return self.open_menu(at, Some((node, pin, true)), window, cx),
                _ => return,
            };
            let (Some(from), Some(to)) = (self.name_of(node, cx), self.name_of(to, cx)) else { return };
            let new = self.edit(cx, |def, place| anim_edit::add_transition(place.states_mut(def).ok_or_else(String::new)?, &from, &to));
            if let Some(index) = new {
                self.select(Selection::Transition(index), cx);
            }
            return;
        }
        // On the body of a node it goes to the first of its pins that is free.
        let target = match hit {
            Hit::Pin { node: other, ref pin, output: other_output } if other_output != output && other != node => Some((other, pin.clone())),
            Hit::Node(other) if other != node => scene.node(other).and_then(|n| {
                if !output {
                    return n.outputs.first().map(|pin| (other, pin.name.clone()));
                }
                n.inputs.iter().find(|pin| !pin.connected).or(n.inputs.first()).map(|pin| (other, pin.name.clone()))
            }),
            _ => None,
        };
        let Some((other, other_pin)) = target else {
            match taken {
                // Taken off and dropped nowhere: it is not connected any more.
                Some((node, pin)) if !matches!(hit, Hit::Pin { .. }) => self.unplug(node, &pin, cx),
                None if matches!(hit, Hit::Empty | Hit::Wire(_)) => self.open_menu(at, Some((node, pin, output)), window, cx),
                _ => {}
            }
            return;
        };
        let ((from, _), (to, to_pin)) = if output { ((node, pin), (other, other_pin)) } else { ((other, other_pin), (node, pin)) };
        let Some(from) = self.name_of(from, cx) else { return };
        let to_name = if to == OUTPUT { String::new() } else { self.name_of(to, cx).unwrap_or_default() };
        let off = taken.filter(|t| *t != (to, to_pin.clone())).and_then(|(id, pin)| Some((self.name_of(id, cx)?, pin)));
        self.edit(cx, |def, place| {
            let graph = place.graph_mut(def).ok_or_else(String::new)?;
            if let Some((name, pin)) = &off {
                anim_edit::disconnect(graph, name, pin);
            }
            anim_edit::connect(graph, &from, &to_name, &to_pin)
        });
    }

    pub(super) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.delete_selected(cx));
    }

    fn copy(&self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(graph) = session.def().and_then(|def| session.place.graph(def)) else { return };
        let mut copied = anim_edit::copy_nodes(graph, &self.chosen(cx));
        let places = arrange(graph, COLUMN, LINE);
        copied.nodes.iter_mut().for_each(|n| n.at = places.get(&n.name).copied());
        if copied.nodes.is_empty() {
            return;
        }
        let holder = AnimGraphDef { graph: copied, ..Default::default() };
        if let Ok(text) = holder.to_ron() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let Some(copied) = text.and_then(|text| AnimGraphDef::from_ron(&text).ok()).map(|def| def.graph).filter(|graph| !graph.nodes.is_empty()) else { return };
        let new = self.edit(cx, |def, place| place.graph_mut(def).map(|graph| anim_edit::paste_nodes(graph, &copied, (30., 30.))).ok_or_else(|| "Nodes are pasted in a graph.".to_owned()));
        if let Some(names) = new {
            self.choose(names, cx);
        }
    }

    /// A box around what is chosen.
    fn add_comment(&mut self, cx: &mut Context<Self>) {
        let scene = self.scene(cx);
        let ids: Vec<u64> = scene.nodes.iter().filter(|n| n.selected).map(|n| n.id).collect();
        let Some((origin, extent)) = (!ids.is_empty()).then(|| scene.bounds(&ids)).flatten() else { return };
        let title = node_canvas::COMMENT_TITLE;
        let new = self.edit(cx, |def, place| {
            let graph = place.graph_mut(def).ok_or_else(String::new)?;
            let at = (origin[0] - 20., origin[1] - 20. - title);
            graph.comments.push(GraphComment { title: tr("Comment").to_string(), at, size: (extent[0] + 40., extent[1] + 40. + title), color: (0.35, 0.4, 0.45) });
            Ok(graph.comments.len() - 1)
        });
        if let Some(index) = new {
            self.select(Selection::Comment(index), cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if let Some(menu) = &self.menu {
            let count = self.offered(menu, cx).len().max(1);
            match keys.key.as_str() {
                "escape" => self.close_menu(window, cx),
                "down" | "up" => {
                    let step = if keys.key == "down" { 1 } else { count - 1 };
                    self.menu.iter_mut().for_each(|menu| menu.selected = (menu.selected + step) % count);
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            return;
        }
        match (keys.modifiers.control, keys.key.as_str()) {
            (false, "delete") => self.delete_selected(cx),
            (false, "backspace") => self.up(cx),
            (false, "enter") => {
                if let [name] = &self.chosen(cx)[..] {
                    self.enter(name, cx);
                }
            }
            (false, "f") => drop(self.frame(self.chosen(cx).is_empty(), cx)),
            (false, "c") => self.add_comment(cx),
            (false, "escape") => self.choose(Vec::new(), cx),
            (true, "a") => {
                let names = self.scene(cx).nodes.iter().filter_map(|n| self.name_of(n.id, cx)).filter(|name| name != ANY_STATE).collect();
                self.choose(names, cx);
            }
            (true, "c") => self.copy(cx),
            (true, "x") => {
                self.copy(cx);
                self.delete_selected(cx);
            }
            (true, "v") => self.paste(cx),
            (true, "d") => {
                self.copy(cx);
                self.paste(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    // ----- the blend space --------------------------------------------------------

    fn space(&self, cx: &App) -> Option<Space> {
        let session = self.session.read(cx);
        Space::of(session.place.motion(session.def()?)?)
    }

    /// The part of the canvas that the axes take: corner and size, in pixels.
    fn plot(&self) -> (Point, Point) {
        let [width, height] = self.camera.view_size();
        ([70., 40.], [(width - 130.).max(50.), (height - 110.).max(50.)])
    }

    fn value_at(&self, at: ScreenPoint<Pixels>, range: Option<(Point, Point)>, cx: &App) -> Option<Point> {
        let space = self.space(cx)?;
        let (low, high) = range.unwrap_or_else(|| space.range());
        let (corner, size) = self.plot();
        let origin = self.camera.bounds.get().origin;
        let x = low[0] + (f32::from(at.x - origin.x) - corner[0]) / size[0] * (high[0] - low[0]);
        let y = high[1] - (f32::from(at.y - origin.y) - corner[1]) / size[1] * (high[1] - low[1]);
        Some([x, if space.flat { 0. } else { y }])
    }

    fn on_plot(&self, value: Point, (low, high): (Point, Point)) -> Point {
        let (corner, size) = self.plot();
        [corner[0] + (value[0] - low[0]) / (high[0] - low[0]) * size[0], corner[1] + (high[1] - value[1]) / (high[1] - low[1]) * size[1]]
    }

    /// Where the parameters are now.
    fn space_now(&self, space: &Space, cx: &App) -> Option<Point> {
        let live = Live { state: self.session.read(cx).state() };
        Some([live.param(&space.axes[0])?, if space.flat { 0. } else { live.param(&space.axes[1])? }])
    }

    fn space_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(space) = self.space(cx) else { return };
        let range = space.range();
        let origin = self.camera.bounds.get().origin;
        let mouse = [f32::from(event.position.x - origin.x), f32::from(event.position.y - origin.y)];
        let near = |value: Point| {
            let p = self.on_plot(value, range);
            (p[0] - mouse[0]).hypot(p[1] - mouse[1])
        };
        let clip = space.points.iter().enumerate().map(|(i, (p, _))| (i, near(*p))).filter(|(_, d)| *d < 12.).min_by(|a, b| a.1.total_cmp(&b.1));
        match clip {
            Some((index, _)) => {
                self.select(Selection::Point(index), cx);
                self.drag = Some(Drag::Point { index: Some(index), range });
            }
            None if event.click_count >= 2 => self.up(cx),
            None => {
                // Anywhere else moves the point of the moment: to try the blend.
                self.select(Selection::Nothing, cx);
                self.drag = Some(Drag::Point { index: None, range });
                self.try_values(event.position, range, cx);
            }
        }
        cx.notify();
    }

    fn try_values(&mut self, at: ScreenPoint<Pixels>, range: (Point, Point), cx: &mut Context<Self>) {
        let (Some(space), Some(value)) = (self.space(cx), self.value_at(at, Some(range), cx)) else { return };
        let mut params = serde_json::Map::new();
        for (axis, name) in space.axes.iter().enumerate().filter(|(_, name)| !name.is_empty()) {
            params.insert(name.clone(), json!(value[axis].clamp(range.0[axis], range.1[axis])));
        }
        self.session.update(cx, |s, cx| s.set_params(params, cx));
    }

    fn space_drag(&mut self, index: Option<usize>, range: (Point, Point), event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(index) = index else { return self.try_values(event.position, range, cx) };
        let Some(value) = self.value_at(event.position, Some(range), cx) else { return };
        // To a round number, without Ctrl.
        let to = [0, 1].map(|axis| {
            let step = (range.1[axis] - range.0[axis]) / 200.;
            let step = 10f32.powf(step.log10().ceil());
            if event.modifiers.control { value[axis] } else { (value[axis] / step).round() * step }
        });
        self.drag_edit(cx, |def, place| {
            if let Some(motion) = place.motion_mut(def) {
                set_point(motion, index, to);
            }
        });
    }

    fn space_element(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(space) = self.space(cx) else { return div().into_any_element() };
        let range = match &self.drag {
            Some(Drag::Point { range, .. }) => *range,
            _ => space.range(),
        };
        let session = self.session.read(cx);
        let selected = match session.selection {
            Selection::Point(index) => Some(index),
            _ => None,
        };
        // How much each clip counts now.
        let place = &session.place;
        let clips = match (&place.inside, session.state()) {
            (Inside::Space { node, state: Some(state) }, Some(live)) => {
                live.machines.iter().find(|m| m.path == path_text(&place.path, node) && m.state == *state).map(|m| m.clips.clone()).unwrap_or_default()
            }
            (_, Some(live)) => live.clips.clone(),
            _ => Vec::new(),
        };
        let weight = |clip: &str| clips.iter().filter(|c| c.clip == clip).map(|c| c.weight).fold(0.0, f32::max);
        let now = self.space_now(&space, cx).map(|now| {
            let inside = [0, 1].map(|axis| now[axis].clamp(range.0[axis], range.1[axis]));
            self.on_plot(inside, range)
        });
        let (corner, size) = self.plot();
        let lines: Vec<(Point, Point, u32)> = {
            let mut lines = Vec::new();
            for x in ticks(range.0[0], range.1[0]) {
                let p = self.on_plot([x, 0.], range)[0];
                lines.push(([p, corner[1]], [p, corner[1] + size[1]], 0x2b2b2b));
            }
            if space.flat {
                let y = self.on_plot([0., 0.], range)[1];
                lines.push(([corner[0], y], [corner[0] + size[0], y], 0x5a5a5a));
            } else {
                for y in ticks(range.0[1], range.1[1]) {
                    let p = self.on_plot([0., y], range)[1];
                    lines.push(([corner[0], p], [corner[0] + size[0], p], 0x2b2b2b));
                }
            }
            // From where it is now to the clips that make it.
            if let Some(now) = now {
                lines.extend(space.points.iter().filter(|(_, clip)| weight(clip) > 0.01).map(|(p, clip)| (now, self.on_plot(*p, range), faded(0x6fd08a, weight(clip)))));
            }
            lines
        };
        let bounds_cell = self.camera.bounds.clone();
        let background = canvas(
            move |bounds, _, _| bounds_cell.set(bounds),
            move |bounds: Bounds<Pixels>, (), window, _| {
                for (a, b, color) in &lines {
                    let at = |p: &Point| point(bounds.origin.x + px(p[0]), bounds.origin.y + px(p[1]));
                    let mut path = PathBuilder::stroke(px(if *color > 0x5a5a5a { 2. } else { 1. }));
                    path.move_to(at(a));
                    path.line_to(at(b));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(*color));
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let label = |text: String, x: f32, y: f32| div().absolute().left(px(x)).top(px(y)).text_xs().text_color(rgb(ui::TEXT_DIM)).whitespace_nowrap().child(SharedString::from(text));
        let short = |v: f32| format!("{}", (v * 1000.).round() / 1000.);
        let mut layer = div().absolute().top_0().left_0().size_full().child(background);
        for x in ticks(range.0[0], range.1[0]) {
            layer = layer.child(label(short(x), self.on_plot([x, 0.], range)[0] - 8., corner[1] + size[1] + 4.));
        }
        layer = layer.child(label(space.axes[0].clone(), corner[0] + size[0] / 2. - 20., corner[1] + size[1] + 22.).text_color(rgb(ui::TEXT)));
        if !space.flat {
            for y in ticks(range.0[1], range.1[1]) {
                layer = layer.child(label(short(y), 28., self.on_plot([0., y], range)[1] - 8.));
            }
            layer = layer.child(label(space.axes[1].clone(), 12., corner[1] - 24.).text_color(rgb(ui::TEXT)));
        }
        for (index, (p, clip)) in space.points.iter().enumerate() {
            let at = self.on_plot(*p, range);
            let w = weight(clip);
            let chosen = selected == Some(index);
            // The names of a line that is crowded go on more rows.
            let below = if space.flat { 12. + (index % 3) as f32 * 16. } else { 10. };
            layer = layer
                .child(
                    div()
                        .absolute()
                        .left(px(at[0] - 7.))
                        .top(px(at[1] - 7.))
                        .size(px(14.))
                        .rounded_full()
                        .border_2()
                        .border_color(rgb(if chosen { node_canvas::SELECTED } else { 0x101010 }))
                        .bg(rgb(faded(0x6fd08a, w))),
                )
                .child(label(if w > 0.005 { format!("{clip}  {:.0}%", w * 100.) } else { clip.clone() }, at[0] - 12., at[1] + below).text_color(rgb(if chosen || w > 0.005 { ui::TEXT } else { ui::TEXT_DIM })));
        }
        if let Some(now) = now {
            layer = layer.child(div().absolute().left(px(now[0] - 9.)).top(px(now[1] - 9.)).size(px(18.)).rounded_full().border_2().border_color(rgb(ui::ACCENT)).bg(ui::with_alpha(ui::ACCENT, 0.25)));
        }
        layer.into_any_element()
    }

    // ----- what is drawn --------------------------------------------------------

    fn menu_element(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let items: Vec<MenuItem> = self
            .offered(menu, cx)
            .iter()
            .map(|entry| MenuItem { title: entry.title(), category: tr_dyn(entry.category()), color: category_color(entry.category()) | 0x303030, description: entry.description(), icon: None, shortcut: None })
            .collect();
        let header = menu.pulled.as_ref().map(|(id, _, output)| match (output, *id) {
            _ if matches!(self.place(cx).inside, Inside::Machine(_)) => tr("A new state, with a transition to it"),
            (true, _) => tr("Nodes that take this pose"),
            (false, _) => tr("Nodes that give a pose"),
        });
        let search = SearchMenu { id: "anim-menu", at: menu.at, view: self.camera.view_size(), header, input: &menu.search, items: &items, searching: !menu.query.trim().is_empty(), selected: menu.selected };
        Some(node_canvas::search_menu(search, cx, |this: &mut Self, index, window, cx| this.pick(index, window, cx), |this: &mut Self, window, cx| this.close_menu(window, cx)))
    }

    fn trail(&self, cx: &mut Context<Self>) -> AnyElement {
        let place = self.place(cx);
        let mut bar = div().flex().flex_1().min_w(px(0.)).items_center().gap_1().overflow_hidden().text_sm();
        let trail = place.trail();
        let last = trail.len() - 1;
        for (index, (name, to)) in trail.into_iter().enumerate() {
            if index > 0 {
                bar = bar.child(div().flex_none().text_color(rgb(ui::TEXT_DIM)).child("›"));
            }
            let name: SharedString = if index == 0 { tr("Graph") } else { name.into() };
            bar = bar.child(
                div()
                    .id(("anim-trail", index))
                    .flex_none()
                    .px_1()
                    .rounded(px(3.))
                    .whitespace_nowrap()
                    .when(index == last, |d| d.font_weight(gpui::FontWeight::BOLD))
                    .when(index != last, |d| d.cursor_pointer().text_color(rgb(ui::TEXT_DIM)).hover(|d| d.bg(rgb(ui::ROW_HOVER))).tooltip(ui::tooltip(tr("Go back here (Backspace: one step)"))))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| this.go(to.clone(), cx))),
            );
        }
        bar.into_any_element()
    }

    /// Which character the live values are of.
    fn watch_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let now = session.watch;
        let others: Vec<(u64, String)> = session.characters.iter().map(|row| (row.entity, row.name.clone())).collect();
        let label = now.and_then(|entity| others.iter().find(|(e, _)| *e == entity).map(|(_, name)| name.clone())).map_or_else(|| tr("Preview"), SharedString::from);
        let session = self.session.clone();
        let button = Button::new("anim-watch").label(SharedString::from(format!("{label} ▾"))).icon(icons::component("visualize")).ghost().small().dropdown_menu(move |mut menu, _, _| {
            let choices = std::iter::once((None, tr("Preview"))).chain(others.iter().map(|(entity, name)| (Some(*entity), SharedString::from(name.clone()))));
            for (entity, name) in choices {
                let session = session.clone();
                menu = menu.item(PopupMenuItem::new(name).checked(entity == now).on_click(move |_, _, cx| session.update(cx, |s, cx| s.watch(entity, cx))));
            }
            menu.scrollable(true)
        });
        ui::with_tooltip("anim-watch-tip", button, tr("The character that the live values are of: the one of the preview, or one of the level that uses this graph")).into_any_element()
    }

    fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let (is_graph, dirty) = (session.is_graph, super::asset_document::is_dirty(&session.path));
        let (can_undo, can_redo) = (session.can_undo(), session.can_redo());
        let step = |id: &'static str, icon: &str, tip: String, on: bool, back: bool, cx: &mut Context<Self>| {
            let click = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.session.update(cx, |s, cx| if back { s.undo(cx) } else { s.redo(cx) }));
            ui::icon_button(id, icon, None, false, click).when(!on, |b| b.opacity(0.4)).tooltip(ui::tooltip(tip))
        };
        let undo = step("anim-canvas-undo", "undo", actions::tip(&tr("Undo"), "edit.undo", cx), can_undo, true, cx);
        let redo = step("anim-canvas-redo", "redo", actions::tip(&tr("Redo"), "edit.redo", cx), can_redo, false, cx);
        let save = ui::save_button("anim-canvas-save", tr("Save"), dirty, cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.save(cx))));
        let revert = Button::new("anim-canvas-revert").label(tr("Revert")).ghost().small().on_click(cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.revert(cx))));
        let here = match &self.session.read(cx).place.inside {
            Inside::Graph => "pose-graph",
            Inside::Machine(_) => "state-machine",
            Inside::Space { .. } => "blend-space",
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(icons::icon(here, 0x4fc3a1, 18.))
            .child(self.trail(cx))
            .child(self.watch_menu(cx))
            .when(is_graph, |bar| bar.child(undo).child(redo).when(dirty, |bar| bar.child(revert)).child(save))
            .into_any_element()
    }
}

impl Entry {
    fn title(&self) -> SharedString {
        match self {
            Self::Node(new) => tr_dyn(new.title()),
            Self::ClipNode(name) | Self::Saved(name) | Self::ClipState(name) | Self::Point(name) => name.clone().into(),
            Self::State(kind) => tr_dyn(kind),
        }
    }

    fn category(&self) -> &'static str {
        match self {
            Self::Node(new) => new.category(),
            Self::ClipNode(_) | Self::ClipState(_) | Self::Point(_) => "Clips",
            Self::Saved(_) => "Saved Poses",
            Self::State(_) => "States",
        }
    }

    fn description(&self) -> SharedString {
        match self {
            Self::Node(new) => tr_dyn(new.description()),
            Self::ClipNode(_) => tr("A node that plays this clip"),
            Self::ClipState(_) => tr("A state that plays this clip"),
            Self::Point(_) => tr("Puts this clip here"),
            Self::Saved(_) => tr("The pose of this node of the main graph"),
            Self::State("Blend Space") => tr("A state with animations mixed by a number"),
            Self::State("Graph") => tr("A state with a graph of its own: layers, IK, other state machines"),
            Self::State(_) => tr("A state that plays a clip"),
        }
    }
}

impl Render for AnimCanvasPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(window, cx));
        let place = self.place(cx);
        let loaded = self.session.read(cx).def().is_some();
        let space = matches!(place.inside, Inside::Space { .. });
        let size = self.camera.view_size();
        if space {
            self.framed = None;
        } else if loaded && self.framed.as_ref().is_none_or(|(at, of)| *at != place || (!self.moved && *of != size)) && self.frame(true, cx) {
            self.framed = Some((place.clone(), size));
            self.moved = false;
        }
        let refused = self.session.read(cx).refused.clone().filter(|text| !text.is_empty());
        let errors = self.session.read(cx).def().map(AnimGraphDef::validate).unwrap_or_default();
        let content = if space {
            self.space_element(cx)
        } else {
            let scene = self.scene(cx);
            let overlay = Overlay {
                wire: match &self.drag {
                    Some(Drag::Wire { node, pin, output, mouse, .. }) => node_canvas::pulled_wire(&scene, *node, pin, *output, *mouse),
                    _ => None,
                },
                rubber: match &self.drag {
                    Some(Drag::Select { from, to, .. }) => Some((*from, *to)),
                    _ => None,
                },
            };
            node_canvas::render(&scene, &self.camera, &overlay)
        };
        let hint = match &place.inside {
            Inside::Graph => tr("Right-click to add a node · Drag from a pin to connect · Double-click to go in · Backspace to go back · F to see all · C for a comment"),
            Inside::Machine(_) => tr("Right-click to add a state · Drag from the dot of a state to another for a transition · Double-click to go in · Backspace to go back"),
            Inside::Space { .. } => tr("Drag to try the blend · Drag a clip to move it · Right-click to add a clip · Backspace to go back"),
        };
        let this = cx.entity().downgrade();
        // A drag goes on outside the panel.
        let follow = canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let moved = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| if this.drag.is_some() { this.drag_move(event, cx) });
                    }
                });
                let released = this.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| if this.drag.is_some() { this.drag_end(event, window, cx) });
                    }
                });
            },
        )
        .absolute()
        .size_0();
        let told = |text: String, color: u32| div().px_2().py_1().text_xs().text_color(rgb(color)).child(tr_dyn(&text));
        div()
            .track_focus(&self.focus)
            .key_context("AnimCanvas")
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.session.update(cx, |s, cx| s.undo(cx))))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.session.update(cx, |s, cx| s.redo(cx))))
            .on_action(cx.listener(|this, _: &actions::Delete, _, cx| this.delete_selected(cx)))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| this.session.update(cx, |s, cx| s.save(cx))))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(self.bar(cx))
            .children(refused.map(|text| told(text, ui::WARN)))
            .children(errors.into_iter().take(3).map(|text| told(text, ui::ERROR)))
            .child(
                div()
                    .id("anim-canvas")
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .bg(rgb(0x1a1a1a))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                        if !space && this.camera.scroll(event) {
                            this.moved = true;
                            cx.notify();
                        }
                    }))
                    .child(content)
                    .child(follow)
                    .child(node_canvas::empty_hint(hint))
                    .children(self.menu_element(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"(
        parameters: [(name: "speed", default: Float(0.0)), (name: "wave", default: Bool(false))],
        clips: [(name: "idle", source: "m.glb#Idle"), (name: "walk", source: "m.glb#Walk")],
        graph: (
            nodes: [
                (name: "Body", node: StateMachine(
                    default_state: "Move",
                    states: [
                        (name: "Move", motion: BlendSpace1D(param: "speed", points: [(0.0, "idle"), (1.5, "walk")])),
                        (name: "Rest", motion: Clip("idle")),
                    ],
                    transitions: [
                        (from: "Move", to: "Rest", exit_time: Some(0.9)),
                        (from: "*", to: "Move", when: [(param: "wave", test: IsTrue)]),
                    ],
                )),
                (name: "Waving", node: Play(motion: Clip("walk"))),
                (name: "Arm", node: Blend(base: "Body", pose: "Waving", weight_by: "wave", mask: ["arm"])),
            ],
            output: "Arm",
        ),
    )"#;

    fn def() -> AnimGraphDef {
        AnimGraphDef::from_ron(TEXT).unwrap()
    }

    fn state() -> AnimatorState {
        let machine = MachineState { path: "Body".into(), weight: 1.0, state: "Rest".into(), fading: vec![("Move".into(), 0.25)], transition: Some((0, 0.3)), ..Default::default() };
        AnimatorState { machines: vec![machine], nodes: vec![("Body".into(), 1.0), ("Waving".into(), 0.0), ("Arm".into(), 1.0)], ..Default::default() }
    }

    #[test]
    fn a_graph_is_drawn_with_its_live_values() {
        let (def, state) = (def(), state());
        let place = Place::default();
        let scene = graph_scene(&def, &place, &def.graph, &Selection::Nodes(vec!["Arm".into()]), &Live { state: Some(&state) });
        assert_eq!(scene.nodes.len(), 4, "three nodes and the final pose");
        assert_eq!(scene.wires.len(), 3);
        assert!(scene.nodes[2].selected && !scene.nodes[2].error);
        assert!(scene.nodes[1].dim && scene.nodes[1].badge.is_none(), "it does not count now");
        assert_eq!(scene.nodes[0].badge.as_ref().unwrap().0, "100%");
        // Every wire ends on a pin that is there.
        assert!((0..3).all(|i| scene.wire_curve(i).is_some()));
        // The boxes do not cover each other.
        for (i, a) in scene.nodes.iter().enumerate() {
            for b in &scene.nodes[i + 1..] {
                let apart = (0..2).any(|axis| a.pos[axis] + a.size[axis] <= b.pos[axis] || b.pos[axis] + b.size[axis] <= a.pos[axis]);
                assert!(apart, "{} on {}", a.title, b.title);
            }
        }
    }

    #[test]
    fn a_state_machine_is_drawn_with_the_transition_that_fired() {
        let (def, state) = (def(), state());
        let place = Place::machine(Vec::new(), "Body");
        let scene = machine_scene(&place, def.graph.machine("Body").unwrap(), &Selection::Transition(1), &Live { state: Some(&state) });
        assert_eq!(scene.nodes.len(), 4, "two states, any state, the entry");
        assert_eq!(scene.arrows.len(), 3, "two transitions and the entry");
        assert!(scene.arrows[0].glow > 0.5 && scene.arrows[1].selected);
        assert_eq!((scene.nodes[1].badge.clone().unwrap().0, scene.nodes[0].badge.clone().unwrap().0), ("75%".into(), "25%".into()));
        assert!((0..3).all(|i| scene.arrow_line(i).is_some()));
    }

    #[test]
    fn places_are_kept_from_the_first_change() {
        let mut def = def();
        for place in [Place::default(), Place::machine(Vec::new(), "Body")] {
            fix_places(&mut def, &place);
        }
        assert!(def.graph.nodes.iter().all(|n| n.at.is_some()));
        assert!(def.graph.machine("Body").unwrap().states.iter().all(|s| s.at.is_some()));
    }

    #[test]
    fn a_blend_space_has_room_around_its_clips() {
        let mut def = def();
        let place = Place::find(&def, "Body/Move").unwrap();
        let space = Space::of(place.motion(&def).unwrap()).unwrap();
        let (low, high) = space.range();
        assert!(low[0] < 0. && high[0] > 1.5 && low[1] < high[1]);
        let motion = place.motion_mut(&mut def).unwrap();
        let new = add_point(motion, "idle", [3., 0.]).unwrap();
        set_point(motion, new, [4., 0.]);
        assert_eq!(*motion, Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.5, "walk".into()), (4.0, "idle".into())] });
        assert!(remove_point(motion, 0).is_ok() && remove_point(motion, 0).is_ok() && remove_point(motion, 0).is_err());
    }

    #[test]
    fn the_lines_of_an_axis_are_round_numbers() {
        assert_eq!(ticks(-0.2, 1.2), [0., 0.5, 1.]);
        assert_eq!(ticks(0., 8.25), [0., 2., 4., 6., 8.]);
        assert!(ticks(-90., 90.).contains(&0.));
    }
}
