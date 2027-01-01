//! The window of a procedural graph (`.oxproc`, `docs/procedural.md`): the nodes on the shared
//! canvas, and beside them what is chosen. Every change is written to the file at once, and the
//! level follows; under each node there is how many points come out of it there.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point as ScreenPoint, Render, ScrollEvent, ScrollHandle, SharedString, Subscription, Window, canvas, div, point, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dock::{BasePanel, PanelEvent};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use oxide_procedural::nodes::{self, Initial, NodeDef, PinDef, PinType, PropDef};
use oxide_procedural::{Comment, Graph, Node, NodeId, PinRef, Problem, Value, WeightedModel};
use oxide_project::AssetKind;
use oxide_protocol::icon_colors::PROCEDURAL;
use oxide_protocol::procedural::{ProceduralState, ShowPoints, methods};

use crate::brp::BrpClient;
use crate::i18n::{tr, tr_dyn, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions, format_number};
use crate::node_canvas::{self, Camera, Decoration, Hit, MenuItem, Overlay, Point, Scene, SceneComment, SceneNode, ScenePin, SceneWire, SearchMenu};
use crate::panels::content_browser::DraggedAsset;
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use crate::{actions, icons};

pub const PANEL_NAME: &str = "oxide.procedural_editor";

/// How often the game is asked what the graph made.
const REFRESH: Duration = Duration::from_millis(400);
/// A drag starts after this many pixels.
const DRAG_THRESHOLD: f32 = 3.;
const WIDTH: f32 = 210.;
/// How many steps can be undone.
const UNDO_LIMIT: usize = 200;

/// What a field changes in the graph.
type Change = Rc<dyn Fn(&mut Graph, &FieldEdit)>;

/// The colour of the title of the nodes of a category.
fn category_color(category: &str) -> u32 {
    match category {
        "Points" => 0x3f7d4f,
        "Choose" => 0x8a7430,
        "Change" => 0x4f5f9a,
        "Shapes" => 0x2f7683,
        "Numbers" => 0x6a4f8a,
        _ => 0xa5533b,
    }
}

fn pin_color(ty: PinType) -> u32 {
    match ty {
        PinType::Points => 0x9fd68a,
        PinType::Shape => 0x6cc3d5,
        PinType::Number => 0xb59ae0,
    }
}

/// What the canvas calls a node: where one property says it all, that.
fn title_of(node: &Node, def: &NodeDef) -> SharedString {
    let own = match def.kind {
        "layer" => node.text("layer"),
        nodes::PARAMETER => node.text("name"),
        _ => String::new(),
    };
    match def.kind {
        _ if own.is_empty() => tr(def.title),
        "layer" if node.number("from") <= 0. && node.number("to") < 0.6 => trf("Not on {layer}", &[("layer", &own)]).into(),
        "layer" => trf("On {layer}", &[("layer", &own)]).into(),
        _ => own.into(),
    }
}

/// A value as it is read on a node.
fn told(value: &Value) -> SharedString {
    match value {
        Value::Number(number) => format_number(f64::from(*number)).into(),
        Value::Flag(true) => tr("yes"),
        Value::Flag(false) => tr("no"),
        Value::Text(text) if text.is_empty() => "–".into(),
        Value::Text(text) => tr_dyn(text),
        Value::Models(models) => match &models[..] {
            [] => tr("none"),
            [model] => crate::asset_picker::display_name(&model.model).to_owned().into(),
            [first, others @ ..] => format!("{} +{}", crate::asset_picker::display_name(&first.model), others.len()).into(),
        },
    }
}

fn count_told(count: usize) -> String {
    let digits = count.to_string();
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|group| std::str::from_utf8(group).unwrap_or_default()).collect();
    groups.join(",")
}

fn size_of(kind: &str) -> Point {
    let rows = nodes::find(kind).map_or(1, |def| def.inputs.len().max(def.outputs.len()) + def.props.len());
    [WIDTH, node_canvas::HEADER + rows.max(1) as f32 * node_canvas::ROW + node_canvas::PADDING]
}

/// What the level made of the graph: all the objects that use it together.
#[derive(Default, PartialEq)]
struct InLevel {
    /// The objects: number, name, models, squares that are being made.
    objects: Vec<(u64, String, usize, usize)>,
    points: HashMap<u64, usize>,
    ms: HashMap<u64, f32>,
    problems: Vec<(Option<u64>, String)>,
    splines: Vec<String>,
    layers: Vec<String>,
}

impl InLevel {
    fn of(state: ProceduralState, path: &str) -> Self {
        let mut level = Self { splines: state.splines, layers: state.layers, ..Default::default() };
        for content in state.contents.into_iter().filter(|content| content.graph == path) {
            level.objects.push((content.entity, content.name, content.models, content.waiting));
            for node in content.nodes {
                *level.points.entry(node.node).or_default() += node.points;
                *level.ms.entry(node.node).or_default() += node.ms;
            }
            for problem in content.problems {
                let problem = (problem.node, problem.text);
                if !level.problems.contains(&problem) {
                    level.problems.push(problem);
                }
            }
        }
        level
    }
}

enum Drag {
    Pan { from: ScreenPoint<Pixels>, pan: [f32; 2], moved: bool, button: MouseButton },
    /// The nodes and comments that move, from where they were.
    Move { from: Point, places: Vec<(NodeId, Point)>, moved: bool },
    Resize { from: Point, comment: NodeId, size: Point },
    /// A wire pulled from an output or an input; `taken`: the input it was taken from.
    Wire { node: NodeId, pin: String, output: bool, mouse: Point, taken: Option<PinRef> },
    Select { from: Point, to: Point, before: Vec<NodeId> },
}

struct NodeMenu {
    at: ScreenPoint<Pixels>,
    graph: Point,
    /// The pin it was pulled from: a node, its pin, whether it is an output.
    pulled: Option<(NodeId, String, bool)>,
    search: Entity<InputState>,
    query: String,
    selected: usize,
    _subscription: Subscription,
}

pub struct ProceduralPanel {
    focus: FocusHandle,
    path: String,
    graph: Result<Graph, String>,
    /// The text of the file as it was read or written here.
    text: String,
    fields: Fields<Change>,
    /// The graph when a drag began.
    before: Option<Graph>,
    undo: Vec<Graph>,
    redo: Vec<Graph>,
    camera: Camera,
    framed: bool,
    selection: Vec<NodeId>,
    drag: Option<Drag>,
    menu: Option<NodeMenu>,
    /// What is wrong with it in any level.
    problems: Vec<Problem>,
    level: InLevel,
    /// The points of the selected node are drawn in the level.
    shows_points: bool,
    scroll: ScrollHandle,
    _project: Subscription,
}

impl ProceduralPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            // The game that draws points for this window, and those.
            let mut showing: Option<(Arc<BrpClient>, ShowPoints)> = None;
            loop {
                let asked = this.update(cx, |this: &mut Self, cx| (Session::global(cx).read(cx).client(), this.points_to_show()));
                let Ok((client, points)) = asked else {
                    // The window was closed: its points go with it.
                    if let Some((client, points)) = showing {
                        cx.background_executor().spawn(async move { show(&client, ShowPoints { node: None, ..points }) }).await;
                    }
                    return;
                };
                let before = std::mem::replace(&mut showing, client.clone().zip(points));
                // Again and again: a game that was compiled in the meantime does not know.
                let told = showing.clone().or(before.map(|(client, points)| (client, ShowPoints { node: None, ..points })));
                if let Some((client, points)) = told {
                    cx.background_executor().spawn(async move { show(&client, points) }).await;
                }
                let state = match client {
                    Some(client) => cx.background_executor().spawn(async move { client.call(methods::STATE, None) }).await.ok(),
                    None => None,
                };
                let state = state.and_then(|state| serde_json::from_value::<ProceduralState>(state).ok()).unwrap_or_default();
                let told = this.update(cx, |this, cx| {
                    let level = InLevel::of(state, &this.path);
                    if level != this.level {
                        this.level = level;
                        cx.notify();
                    }
                });
                if told.is_err() {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        })
        .detach();
        // Somebody else can write the file: the control API, git, a text editor.
        let project = cx.observe(&ProjectState::global(cx), |this, _, cx| this.read(cx));
        let mut panel = Self {
            focus: cx.focus_handle(),
            path,
            graph: Ok(Graph::default()),
            text: String::new(),
            fields: Fields::default(),
            before: None,
            undo: Vec::new(),
            redo: Vec::new(),
            camera: Camera::default(),
            framed: false,
            selection: Vec::new(),
            drag: None,
            menu: None,
            problems: Vec::new(),
            level: InLevel::default(),
            shows_points: false,
            scroll: ScrollHandle::new(),
            _project: project,
        };
        panel.read(cx);
        panel
    }

    /// Which points the level shows, when it does.
    fn points_to_show(&self) -> Option<ShowPoints> {
        self.shows_points.then(|| ShowPoints { graph: self.path.clone(), node: self.selection.last().map(|node| node.0) })
    }

    fn toggle_points(&mut self, cx: &mut Context<Self>) {
        self.shows_points = !self.shows_points;
        cx.notify();
    }

    /// Takes what is in the file, if it is not what is here.
    fn read(&mut self, cx: &mut Context<Self>) {
        let text = match crate::control_procedural::read_text(&self.path, cx) {
            Ok(text) if text == self.text => return,
            Ok(text) => text,
            // While the file is being replaced, or after it went away, what is here stays.
            Err(_) if !self.text.is_empty() => return,
            Err(error) => {
                self.graph = Err(format!("{error:#}"));
                return;
            }
        };
        let graph = Graph::from_ron(&text).map_err(|error| error.to_string());
        if let (Ok(now), Ok(_)) = (&self.graph, &graph)
            && !self.text.is_empty()
        {
            self.undo.push(now.clone());
            self.redo.clear();
        }
        self.text = text;
        self.graph = graph;
        self.look_again();
        cx.notify();
    }

    fn look_again(&mut self) {
        let Ok(graph) = &self.graph else { return };
        self.problems = graph.check();
        let is_there = |id: &NodeId| graph.node(*id).is_some() || graph.comments.iter().any(|comment| comment.id == *id);
        self.selection.retain(is_there);
    }

    /// Changes the graph. During a drag (`live`) it is not written yet.
    fn change(&mut self, live: bool, cx: &mut Context<Self>, change: impl FnOnce(&mut Graph)) {
        let Ok(graph) = &mut self.graph else { return };
        let old = (!live && self.before.is_none()).then(|| graph.clone());
        change(graph);
        if !live && let Some(before) = self.before.take().or(old) {
            self.settle(before, cx);
        }
        cx.notify();
    }

    /// What was before can be undone from here on, and the file has what there is now.
    fn settle(&mut self, before: Graph, cx: &mut Context<Self>) {
        if let Ok(graph) = &mut self.graph {
            graph.mend_parameters(&before);
        }
        if self.graph.as_ref().is_ok_and(|graph| *graph == before) {
            return;
        }
        self.undo.push(before);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.look_again();
        self.save(cx);
    }

    /// Steps back, or forward again.
    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let Ok(graph) = &mut self.graph else { return };
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(other) = from.pop() {
            to.push(std::mem::replace(graph, other));
            self.look_again();
            self.save(cx);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Ok(graph) = &self.graph else { return };
        match crate::control_procedural::write(&self.path, graph, cx) {
            Ok(text) => self.text = text,
            Err(error) => {
                crate::toasts::Toast::error(trf("Cannot save {path}", &[("path", &self.path)])).text(format!("{error:#}")).show(cx);
            }
        }
    }

    // ----- what is drawn --------------------------------------------------------

    fn scene(&self) -> Scene {
        let Ok(graph) = &self.graph else { return Scene::default() };
        let connected: HashSet<(NodeId, &str, bool)> =
            graph.links.iter().flat_map(|link| [(link.from.node, link.from.pin.as_str(), true), (link.to.node, link.to.pin.as_str(), false)]).collect();
        let nodes = graph.nodes.iter().map(|node| self.scene_node(node, &connected));
        let wires = graph.links.iter().map(|link| {
            let ty = graph.node(link.from.node).and_then(|node| nodes::find(&node.kind)).and_then(|def| def.outputs.first()).map(|pin| pin.ty);
            SceneWire {
                from: (link.from.node.0, link.from.pin.clone()),
                to: (link.to.node.0, link.to.pin.clone()),
                color: ty.map_or(0x9a9a9a, pin_color),
                selected: self.selection.contains(&link.from.node) || self.selection.contains(&link.to.node),
                scope: None,
            }
        });
        let comments = graph.comments.iter().map(|comment| SceneComment {
            id: comment.id.0,
            pos: comment.pos,
            size: comment.size,
            title: comment.title.clone().into(),
            color: [0.35, 0.4, 0.45],
            selected: self.selection.contains(&comment.id),
        });
        Scene { nodes: nodes.collect(), wires: wires.collect(), comments: comments.collect(), ..Default::default() }
    }

    fn scene_node(&self, node: &Node, connected: &HashSet<(NodeId, &str, bool)>) -> SceneNode {
        let def = nodes::find(&node.kind);
        let wrong = self.wrong_with(node.id).is_some();
        let mut scene = SceneNode {
            id: node.id.0,
            pos: node.pos,
            size: size_of(&node.kind),
            title: def.map_or_else(|| node.kind.clone().into(), |def| title_of(node, def)),
            header: def.map_or(0x7a3a3a, |def| category_color(def.category)),
            selected: self.selection.contains(&node.id),
            error: wrong,
            note: (!node.note.is_empty()).then(|| node.note.clone().into()),
            ..Default::default()
        };
        if let Some(count) = self.level.points.get(&node.id.0) {
            scene.badge = Some((count_told(*count).into(), 0xd8e8d0));
        }
        let Some(def) = def else { return scene };
        for (row, pin) in def.inputs.iter().enumerate() {
            let is_connected = connected.contains(&(node.id, pin.name, false));
            let hint = match pin.initial {
                _ if is_connected => None,
                Initial::Required => Some((tr("connect it"), 0xd08050)),
                Initial::Nothing if pin.ty == PinType::Shape => Some((tr("everywhere"), 0x6a6a6a)),
                Initial::Nothing => None,
                _ => node.value(pin.name).map(|value| (told(&value), if node.set.contains_key(pin.name) { 0xd8c27a } else { 0x8a8a8a })),
            };
            scene.inputs.push(ScenePin { name: pin.name.into(), label: tr(pin.label), color: pin_color(pin.ty), connected: is_connected, row, hint });
        }
        for (row, pin) in def.outputs.iter().enumerate() {
            let is_connected = connected.contains(&(node.id, pin.name, true));
            scene.outputs.push(ScenePin { name: pin.name.into(), label: tr(pin.label), color: pin_color(pin.ty), connected: is_connected, row, hint: None });
        }
        let first = def.inputs.len().max(def.outputs.len());
        for (index, prop) in def.props.iter().enumerate() {
            let Some(value) = node.value(prop.name) else { continue };
            let color = if node.set.contains_key(prop.name) { 0xd8c27a } else { 0x8a8a8a };
            scene.decorations.push(Decoration::Row { row: first + index, label: tr(prop.label), value: told(&value), color });
        }
        scene
    }

    /// What is wrong with a node: with the graph itself, or in this level.
    fn wrong_with(&self, node: NodeId) -> Option<&str> {
        let here = self.problems.iter().find(|problem| problem.node == Some(node)).map(|problem| problem.text.as_str());
        here.or_else(|| self.level.problems.iter().find(|(of, _)| *of == Some(node.0)).map(|(_, text)| text.as_str()))
    }

    fn frame(&mut self) {
        let ids: Vec<u64> = self.selection.iter().map(|id| id.0).collect();
        if let Some((origin, extent)) = self.scene().bounds(&ids) {
            self.framed = self.camera.frame(origin, extent, 0.35, 1.2);
        }
    }

    // ----- nodes ------------------------------------------------------------------

    /// The nodes that the menu offers: those that fit the pin it was pulled from.
    fn offered(&self, menu: &NodeMenu) -> Vec<&'static NodeDef> {
        let ty = menu.pulled.as_ref().and_then(|(node, pin, output)| self.type_of(*node, pin, *output));
        let fits = |def: &&NodeDef| match (&menu.pulled, ty) {
            (Some((_, _, true)), Some(ty)) => def.inputs.iter().any(|pin| pin.ty == ty),
            (Some((_, _, false)), Some(ty)) => def.outputs.iter().any(|pin| pin.ty == ty),
            _ => true,
        };
        let words = |def: &&NodeDef| menu.query.trim().is_empty() || node_canvas::matches_words(&menu.query, &format!("{} {} {}", tr(def.title), def.title, def.keywords));
        nodes::all().iter().filter(fits).filter(words).collect()
    }

    fn type_of(&self, node: NodeId, pin: &str, output: bool) -> Option<PinType> {
        let def = nodes::find(&self.graph.as_ref().ok()?.node(node)?.kind)?;
        if output { &def.outputs } else { &def.inputs }.iter().find(|other| other.name == pin).map(|pin| pin.ty)
    }

    fn open_menu(&mut self, at: ScreenPoint<Pixels>, pulled: Option<(NodeId, String, bool)>, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder(tr("Search nodes…"), window, cx);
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
        let graph = self.camera.to_graph(at);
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
        let Some(def) = self.offered(&menu).get(index).copied() else { return };
        let ty = menu.pulled.as_ref().and_then(|(node, pin, output)| self.type_of(*node, pin, *output));
        let mut new = None;
        self.change(false, cx, |graph| {
            let node = graph.add(def.kind, menu.graph.map(f32::round));
            match &menu.pulled {
                Some((from, output, true)) => {
                    if let Some(pin) = def.inputs.iter().find(|pin| Some(pin.ty) == ty) {
                        graph.link((*from, output), (node, pin.name));
                    }
                }
                Some((to, input, false)) => {
                    if let Some(pin) = def.outputs.iter().find(|pin| Some(pin.ty) == ty) {
                        graph.link((node, pin.name), (*to, input));
                    }
                }
                None => {}
            }
            new = Some(node);
        });
        self.selection = new.into_iter().collect();
        self.focus.focus(window, cx);
    }

    fn remove_selection(&mut self, cx: &mut Context<Self>) {
        let gone = std::mem::take(&mut self.selection);
        self.change(false, cx, |graph| gone.into_iter().for_each(|id| graph.remove(id)));
    }

    /// The nodes that are chosen, with the links between them, as the text of a graph.
    fn copy(&self, cx: &mut Context<Self>) {
        let Ok(graph) = &self.graph else { return };
        let is_chosen = |id: NodeId| self.selection.contains(&id);
        let mut copy = graph.clone();
        copy.description.clear();
        copy.nodes.retain(|node| is_chosen(node.id));
        copy.comments.retain(|comment| is_chosen(comment.id));
        copy.links.retain(|link| is_chosen(link.from.node) && is_chosen(link.to.node));
        if !copy.nodes.is_empty() || !copy.comments.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.to_ron()));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let Some(other) = text.and_then(|text| Graph::from_ron(&text).ok()) else { return };
        let view = self.camera.view_size();
        let origin = self.camera.bounds.get().origin;
        let middle = self.camera.to_graph(point(origin.x + px(view[0] / 2.), origin.y + px(view[1] / 2.)));
        let mut new = Vec::new();
        self.change(false, cx, |graph| new = insert(graph, other, middle));
        self.selection = new;
    }

    /// A box around what is chosen.
    fn add_comment(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.selection.iter().map(|id| id.0).collect();
        let Some((origin, extent)) = (!ids.is_empty()).then(|| self.scene().bounds(&ids)).flatten() else { return };
        let mut new = None;
        self.change(false, cx, |graph| {
            let id = graph.free_id();
            let pos = [origin[0] - 20., origin[1] - 20. - node_canvas::COMMENT_TITLE];
            graph.comments.push(Comment { id, title: tr("Comment").to_string(), pos, size: [extent[0] + 40., extent[1] + 40. + node_canvas::COMMENT_TITLE] });
            new = Some(id);
        });
        self.selection = new.into_iter().collect();
    }

    // ----- mouse and keys ---------------------------------------------------------

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.close_menu(window, cx);
        let p = self.camera.to_graph(event.position);
        if event.button != MouseButton::Left {
            self.drag = Some(Drag::Pan { from: event.position, pan: self.camera.pan, moved: false, button: event.button });
            return;
        }
        let additive = event.modifiers.control || event.modifiers.shift;
        let hit = self.scene().hit_test(p);
        let Ok(graph) = &self.graph else { return };
        match hit {
            Hit::Pin { node, pin, output } => {
                let node = NodeId(node);
                let source = (!output).then(|| graph.source_of(node, &pin).cloned()).flatten();
                match source {
                    Some(_) if event.modifiers.alt => self.change(false, cx, |graph| graph.unlink(&PinRef::new(node, &pin))),
                    // The link of a connected input is taken off, to be put elsewhere.
                    Some(source) => self.drag = Some(Drag::Wire { node: source.node, pin: source.pin, output: true, mouse: p, taken: Some(PinRef::new(node, &pin)) }),
                    None => self.drag = Some(Drag::Wire { node, pin, output, mouse: p, taken: None }),
                }
            }
            Hit::Node(id) | Hit::Hot(id) | Hit::CommentTitle(id) => {
                let id = NodeId(id);
                match self.selection.iter().position(|other| *other == id) {
                    Some(at) if additive => _ = self.selection.remove(at),
                    None if additive => self.selection.push(id),
                    None => self.selection = vec![id],
                    Some(_) => {}
                }
                self.drag = Some(Drag::Move { from: p, places: self.moving(), moved: false });
            }
            Hit::CommentResize(id) => {
                let size = graph.comments.iter().find(|comment| comment.id.0 == id).map(|comment| comment.size);
                self.selection = vec![NodeId(id)];
                self.drag = size.map(|size| Drag::Resize { from: p, comment: NodeId(id), size });
            }
            Hit::Wire(index) if event.modifiers.alt => {
                let to = graph.links.get(index).map(|link| link.to.clone());
                self.change(false, cx, |graph| to.iter().for_each(|to| graph.unlink(to)));
            }
            Hit::Wire(_) | Hit::Arrow(_) | Hit::Empty => {
                let before = if additive { self.selection.clone() } else { Vec::new() };
                self.selection = before.clone();
                self.drag = Some(Drag::Select { from: p, to: p, before });
            }
        }
        cx.notify();
    }

    /// What moves with the selection: a comment takes along what is inside it.
    fn moving(&self) -> Vec<(NodeId, Point)> {
        let Ok(graph) = &self.graph else { return Vec::new() };
        let chosen: Vec<&Comment> = graph.comments.iter().filter(|comment| self.selection.contains(&comment.id)).collect();
        let is_inside = |node: &Node| chosen.iter().any(|comment| node_canvas::inside(node.pos, comment.pos, comment.size));
        let nodes = graph.nodes.iter().filter(|node| self.selection.contains(&node.id) || is_inside(node)).map(|node| (node.id, node.pos));
        nodes.chain(chosen.iter().map(|comment| (comment.id, comment.pos))).collect()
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
                }
            }
            Some(Drag::Move { from, places, moved }) => {
                let by = [p[0] - from[0], p[1] - from[1]];
                let begins = !*moved && by[0].abs().max(by[1].abs()) * zoom >= DRAG_THRESHOLD;
                *moved |= begins;
                if !*moved {
                    return;
                }
                let places = places.clone();
                if begins {
                    self.before = self.graph.as_ref().ok().cloned();
                }
                self.change(true, cx, |graph| {
                    for (id, at) in places {
                        let to = [snap(at[0] + by[0]), snap(at[1] + by[1])];
                        if let Some(node) = graph.node_mut(id) {
                            node.pos = to;
                        } else if let Some(comment) = graph.comments.iter_mut().find(|comment| comment.id == id) {
                            comment.pos = to;
                        }
                    }
                });
            }
            Some(Drag::Resize { from, comment, size }) => {
                let (id, to) = (*comment, [snap(size[0] + p[0] - from[0]).max(120.), snap(size[1] + p[1] - from[1]).max(60.)]);
                if self.before.is_none() {
                    self.before = self.graph.as_ref().ok().cloned();
                }
                self.change(true, cx, |graph| graph.comments.iter_mut().filter(|comment| comment.id == id).for_each(|comment| comment.size = to));
            }
            Some(Drag::Wire { mouse, .. }) => *mouse = p,
            Some(Drag::Select { from, to, before }) => {
                *to = p;
                let (from, before) = (*from, before.clone());
                let inside = self.scene().nodes_in_rect(from, p).into_iter().map(NodeId).filter(|id| !before.contains(id));
                self.selection = before.iter().copied().chain(inside).collect();
            }
        }
        cx.notify();
    }

    fn drag_end(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(Drag::Pan { from, pan, moved, button }) if button != event.button => self.drag = Some(Drag::Pan { from, pan, moved, button }),
            Some(Drag::Pan { moved: false, button: MouseButton::Right, .. }) => self.open_menu(event.position, None, window, cx),
            Some(Drag::Move { .. } | Drag::Resize { .. }) => {
                if let Some(before) = self.before.take() {
                    self.settle(before, cx);
                }
            }
            Some(Drag::Wire { node, pin, output, taken, .. }) => self.drop_wire((node, pin, output), taken, event.position, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn drop_wire(&mut self, (node, pin, output): (NodeId, String, bool), taken: Option<PinRef>, at: ScreenPoint<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let hit = self.scene().hit_test(self.camera.to_graph(at));
        let Ok(graph) = &self.graph else { return };
        // On the title or the body of a node it goes to the first of its pins that fits.
        let target = match hit {
            Hit::Pin { node: other, ref pin, output: other_output } if other_output != output => Some(PinRef::new(NodeId(other), pin)),
            Hit::Node(other) if NodeId(other) != node => self.first_that_fits(node, &pin, output, NodeId(other)),
            _ => None,
        };
        let Some(target) = target else {
            match taken {
                // Taken off and dropped nowhere: it is not connected any more.
                Some(taken) if !matches!(hit, Hit::Pin { .. }) => self.change(false, cx, |graph| graph.unlink(&taken)),
                None if matches!(hit, Hit::Empty | Hit::Wire(_)) => self.open_menu(at, Some((node, pin, output)), window, cx),
                _ => {}
            }
            return;
        };
        let start = PinRef::new(node, &pin);
        let (from, to) = if output { (start, target) } else { (target, start) };
        if taken.as_ref() == Some(&to) {
            return;
        }
        match graph.can_link((from.node, &from.pin), (to.node, &to.pin)) {
            Ok(()) => self.change(false, cx, |graph| {
                taken.iter().for_each(|taken| graph.unlink(taken));
                graph.link((from.node, &from.pin), (to.node, &to.pin));
            }),
            Err(why) => {
                crate::toasts::Toast::info(tr("These cannot be connected")).text(tr(why)).show(cx);
            }
        }
    }

    fn first_that_fits(&self, node: NodeId, pin: &str, output: bool, other: NodeId) -> Option<PinRef> {
        let ty = self.type_of(node, pin, output)?;
        let graph = self.graph.as_ref().ok()?;
        let def = nodes::find(&graph.node(other)?.kind)?;
        let pins = if output { &def.inputs } else { &def.outputs };
        let fitting = || pins.iter().filter(|pin| pin.ty == ty);
        let free = fitting().find(|pin| !output || graph.source_of(other, pin.name).is_none());
        free.or_else(|| fitting().next()).map(|pin| PinRef::new(other, pin.name))
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if let Some(menu) = &self.menu {
            let count = self.offered(menu).len().max(1);
            match keys.key.as_str() {
                "escape" => self.close_menu(window, cx),
                "down" | "up" => {
                    let menu = self.menu.as_mut().unwrap();
                    menu.selected = (menu.selected + if keys.key == "down" { 1 } else { count - 1 }) % count;
                    cx.notify();
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        // Typing in a field of the panel is not for the canvas.
        if !self.focus.is_focused(window) {
            return;
        }
        match (keys.modifiers.control, keys.key.as_str()) {
            (false, "delete" | "backspace") => self.remove_selection(cx),
            (false, "f") => self.frame(),
            (false, "c") => self.add_comment(cx),
            (false, "p") => self.toggle_points(cx),
            (false, "escape") => self.selection.clear(),
            (true, "a") => self.selection = self.graph.as_ref().map(|graph| graph.nodes.iter().map(|node| node.id).collect()).unwrap_or_default(),
            (true, "c") => self.copy(cx),
            (true, "x") => {
                self.copy(cx);
                self.remove_selection(cx);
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

    /// Models dropped on the canvas: a node that places them, or the one under them takes them.
    fn drop_model(&mut self, asset: &DraggedAsset, window: &mut Window, cx: &mut Context<Self>) {
        if asset.kind != AssetKind::Gltf {
            return;
        }
        let p = self.camera.to_graph(window.mouse_position());
        let under = match self.scene().hit_test(p) {
            Hit::Node(id) | Hit::Hot(id) => Some(NodeId(id)),
            _ => None,
        };
        let model = WeightedModel { model: asset.path.clone(), weight: 1.0 };
        let mut on = None;
        self.change(false, cx, |graph| {
            let places = |id: &NodeId| graph.node(*id).is_some_and(|node| node.kind == "models");
            let node = under.filter(places).unwrap_or_else(|| graph.add("models", p.map(f32::round)));
            let mut models = models_of(graph, node);
            models.push(model);
            graph.set(node, "models", Value::Models(models));
            on = Some(node);
        });
        self.selection = on.into_iter().collect();
    }

    // ----- what is chosen ---------------------------------------------------------

    fn number(&mut self, key: String, value: f32, options: NumberOptions, set: impl Fn(&mut Graph, f32) + 'static, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let change: Change = Rc::new(move |graph, edit| {
            if let FieldEdit::Number(value) = edit {
                set(graph, *value as f32);
            }
        });
        fields::number_field(self, &key, f64::from(value), None, options, change, window, cx)
    }

    fn text(&mut self, key: String, value: &str, placeholder: &str, set: impl Fn(&mut Graph, String) + 'static, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let change: Change = Rc::new(move |graph, edit| {
            if let FieldEdit::Text(text) = edit {
                set(graph, text.clone());
            }
        });
        fields::text_field(self, &key, value, placeholder, change, window, cx)
    }

    /// A list to choose a text from.
    fn choices(&self, id: String, label: SharedString, choices: Vec<(SharedString, String)>, now: &str, set: impl Fn(&mut Graph, String) + 'static, cx: &mut Context<Self>) -> AnyElement {
        let (this, set, now) = (cx.entity().downgrade(), Rc::new(set), now.to_owned());
        Button::new(SharedString::from(id))
            .label(SharedString::from(format!("{label} ▾")))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, value) in choices.clone() {
                    let (this, set) = (this.clone(), set.clone());
                    menu = menu.item(PopupMenuItem::new(label).checked(value == now).on_click(move |_, _, cx| {
                        let (set, value) = (set.clone(), value.clone());
                        this.update(cx, |this, cx| this.change(false, cx, move |graph| set(graph, value))).ok();
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// The row of an input that is not connected: its number.
    fn input_row(&mut self, node: &Node, pin: &'static PinDef, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = node.id;
        let label = ui::property_label(tr(pin.label), 0);
        if let Some(source) = self.graph.as_ref().ok()?.source_of(id, pin.name) {
            let from = self.graph.as_ref().ok()?.node(source.node).and_then(|node| nodes::find(&node.kind)).map_or_else(|| "?".into(), |def| tr(def.title));
            let off = icon_action(format!("off-{id}-{}", pin.name), "trash", tr("Disconnect (Alt+Click on the pin)"), cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.change(false, cx, |graph| graph.unlink(&PinRef::new(id, pin.name)));
            }));
            let told = div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_xs().text_color(rgb(pin_color(pin.ty))).child(format!("← {from}"));
            return Some(ui::property_row(label, div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(told).child(off)).into_any_element());
        }
        let Initial::Number(initial) = pin.initial else { return None };
        let value = node.number(pin.name);
        let mut options = NumberOptions { no_bar: true, ..Default::default() };
        if pin.label.contains("(0–1)") {
            options = NumberOptions::range(0., 1.);
        } else if pin.label.contains("(°)") {
            options.angle = true;
        }
        let field = self.number(format!("{id}-{}", pin.name), value, options, move |graph, value| graph.set(id, pin.name, Value::Number(value)), window, cx);
        Some(ui::property_row(label, with_reset(id, pin.name, node.set.contains_key(pin.name), value != initial, field, cx)).into_any_element())
    }

    fn prop_row(&mut self, node: &Node, prop: &'static PropDef, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let id = node.id;
        let label = || ui::property_label(tr(prop.label), 0);
        let key = format!("{id}-{}", prop.name);
        let field = match node.value(prop.name) {
            Some(Value::Number(value)) => {
                let options = NumberOptions { no_bar: true, ..Default::default() };
                self.number(key, value, options, move |graph, value| graph.set(id, prop.name, Value::Number(value)), window, cx)
            }
            Some(Value::Flag(on)) => {
                let toggle = cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| this.change(false, cx, |graph| graph.set(id, prop.name, Value::Flag(!on))));
                ui::checkbox(SharedString::from(key), on).on_click(toggle).into_any_element()
            }
            Some(Value::Text(text)) if !prop.choices.is_empty() => {
                let choices = prop.choices.iter().map(|choice| (tr(choice), (*choice).to_owned())).collect();
                self.choices(key, tr_dyn(&text), choices, &text, move |graph, text| graph.set(id, prop.name, Value::Text(text)), cx)
            }
            Some(Value::Text(text)) => {
                let set = move |graph: &mut Graph, text: String| graph.set(id, prop.name, Value::Text(text));
                let own = tr("The object's own");
                let field = self.text(key.clone(), &text, if prop.name == "spline" { &own } else { "" }, set, window, cx);
                // What the level has with that name.
                let (first, known) = match prop.name {
                    "spline" => (Some((own, String::new())), self.level.splines.clone()),
                    "layer" => (None, self.level.layers.clone()),
                    _ => (None, Vec::new()),
                };
                let choices: Vec<(SharedString, String)> = first.into_iter().chain(known.into_iter().map(|name| (name.clone().into(), name))).collect();
                let menu = (!choices.is_empty()).then(|| self.choices(format!("{key}-known"), "".into(), choices, &text, set, cx));
                div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(field).children(menu).into_any_element()
            }
            Some(Value::Models(models)) => return self.models_rows(id, &models, window, cx),
            None => return Vec::new(),
        };
        vec![ui::property_row(label(), field).into_any_element()]
    }

    /// The models of a node, each with how often it is taken.
    fn models_rows(&mut self, id: NodeId, models: &[WeightedModel], window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        for (index, model) in models.iter().enumerate() {
            let key = format!("{id}-model-{index}");
            let this = cx.entity().downgrade();
            let picked = move |path: String, _: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    this.change(false, cx, |graph| {
                        change_models(graph, id, |models| if let Some(model) = models.get_mut(index) { model.model = path });
                    });
                })
                .ok();
            };
            let field = crate::asset_picker::field(format!("{key}-{}", cx.entity_id()), &model.model, vec![AssetKind::Gltf], picked, cx);
            let options = NumberOptions { min: Some(0.), ..Default::default() }.slider(0., 5., 1.);
            let set = move |graph: &mut Graph, weight| change_models(graph, id, |models| if let Some(model) = models.get_mut(index) { model.weight = weight });
            let weight = self.number(format!("{key}-weight"), model.weight, options, set, window, cx);
            let remove = icon_action(format!("{key}-remove"), "trash", tr("Remove"), cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                this.change(false, cx, |graph| change_models(graph, id, |models| drop(models.remove(index))));
            }));
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(ui::ROW_LINE))
                    .child(div().flex().items_center().gap_1().child(div().flex_1().min_w(px(0.)).child(field)).child(remove))
                    .child(
                        div()
                            .id(SharedString::from(format!("{key}-share")))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(70.)).flex_none().text_xs().text_color(rgb(ui::LABEL)).child(tr("How often")))
                            .child(weight)
                            .tooltip(ui::tooltip(tr("Compared with the others: at 2 it is taken twice as often as one at 1"))),
                    )
                    .into_any_element(),
            );
        }
        let add = Button::new(SharedString::from(format!("{id}-add-model"))).label(tr("Add a Model")).icon(icons::component("mesh")).small().on_click(cx.listener(move |this, _, _, cx| {
            this.change(false, cx, |graph| change_models(graph, id, |models| models.push(WeightedModel { model: String::new(), weight: 1.0 })));
        }));
        let hint = tr("Models can also be dragged here from the Content Browser");
        rows.push(div().id(SharedString::from(format!("{id}-add-model-tip"))).px_2().py_2().child(add).tooltip(ui::tooltip(hint)).into_any_element());
        rows
    }

    fn details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Ok(graph) = &self.graph else { return div().into_any_element() };
        let mut rows: Vec<AnyElement> = Vec::new();
        let quiet = |text: SharedString| div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element();
        let wrong = |text: SharedString| div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(text).into_any_element();
        match &self.selection[..] {
            [id] if let Some(node) = graph.node(*id).cloned() => {
                let id = *id;
                let def = nodes::find(&node.kind);
                rows.push(ui::section_title(def.map_or_else(|| node.kind.clone().into(), |def| tr(def.title))).into_any_element());
                rows.extend(self.wrong_with(id).map(|text| wrong(tr_dyn(text))));
                let Some(def) = def else { return column(rows, &self.scroll) };
                rows.push(quiet(tr(def.description)));
                if let Some(points) = self.level.points.get(&id.0) {
                    let ms = format!("{:.1}", self.level.ms.get(&id.0).copied().unwrap_or_default());
                    rows.push(quiet(trf("In this level: {count} points, {ms} ms", &[("count", &count_told(*points)), ("ms", &ms)]).into()));
                }
                for pin in &def.inputs {
                    rows.extend(self.input_row(&node, pin, window, cx));
                }
                for prop in &def.props {
                    rows.extend(self.prop_row(&node, prop, window, cx));
                }
                let set = move |graph: &mut Graph, note| if let Some(node) = graph.node_mut(id) { node.note = note };
                let note = self.text(format!("{id}-note"), &node.note, &tr("Written above the node"), set, window, cx);
                rows.push(ui::property_row(ui::property_label(tr("Note"), 0), note).into_any_element());
            }
            [id] if let Some(comment) = graph.comments.iter().find(|comment| comment.id == *id).cloned() => {
                let id = *id;
                rows.push(ui::section_title(tr("Comment")).into_any_element());
                let set = move |graph: &mut Graph, title: String| graph.comments.iter_mut().filter(|comment| comment.id == id).for_each(|comment| comment.title.clone_from(&title));
                let title = self.text(format!("{id}-title"), &comment.title, "", set, window, cx);
                rows.push(ui::property_row(ui::property_label(tr("Title"), 0), title).into_any_element());
            }
            [] => rows = self.graph_rows(graph.clone(), window, cx),
            several => rows.push(quiet(trf("{count} nodes selected", &[("count", &several.len())]).into())),
        }
        column(rows, &self.scroll)
    }

    /// The graph itself: what it is for, its parameters, where it is used.
    fn graph_rows(&mut self, graph: Graph, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let quiet = |text: SharedString| div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element();
        let mut rows = vec![ui::section_title(tr("Graph")).into_any_element()];
        let description = self.text("description".to_owned(), &graph.description, &tr("What it makes"), |graph, text| graph.description = text, window, cx);
        rows.push(div().flex().px_2().py_1().child(description).into_any_element());
        let whole = self.problems.iter().filter(|problem| problem.node.is_none()).map(|problem| problem.text.clone());
        let here = self.level.problems.iter().filter(|(node, _)| node.is_none()).map(|(_, text)| text.clone());
        let mut problems: Vec<String> = whole.chain(here).collect();
        problems.sort();
        problems.dedup();
        rows.extend(problems.iter().map(|text| div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(tr_dyn(text)).into_any_element()));
        let parameters = graph.parameters();
        rows.push(ui::section_title(tr("Parameters")).into_any_element());
        if parameters.is_empty() {
            rows.push(quiet(tr("Add a Parameter node for a number to choose on each object that uses this graph.")));
        }
        for parameter in parameters {
            let label = ui::property_label(parameter.name.clone(), 0);
            let told = trf("{value}, from {min} to {max}", &[
                ("value", &format_number(f64::from(parameter.default))),
                ("min", &format_number(f64::from(parameter.min))),
                ("max", &format_number(f64::from(parameter.max))),
            ]);
            rows.push(ui::property_row(label, div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(told)).into_any_element());
        }
        rows.push(ui::section_title(tr("In This Level")).into_any_element());
        if self.level.objects.is_empty() {
            rows.push(quiet(tr("No object uses this graph yet: put one in the level, or drag the graph into the viewport.")));
        }
        for (entity, name, models, waiting) in &self.level.objects {
            let entity = *entity;
            let told = if *waiting > 0 {
                trf("{count} models, {waiting} parts to go", &[("count", &count_told(*models)), ("waiting", waiting)])
            } else {
                trf("{count} models", &[("count", &count_told(*models))])
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("procedural-object-{entity}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(26.))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(ui::ROW_HOVER)))
                    .child(icons::icon("procedural-graph", PROCEDURAL, 14.))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_xs().child(name.clone()))
                    .child(div().flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(told))
                    .tooltip(ui::tooltip(tr("Select it in the level")))
                    .on_click(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.select(Some(entity), cx)))
                    .into_any_element(),
            );
        }
        rows
    }

    fn menu_element(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let items: Vec<MenuItem> = self
            .offered(menu)
            .into_iter()
            .map(|def| MenuItem {
                title: def.title.into(),
                category: def.category.into(),
                color: category_color(def.category) | 0x303030,
                description: def.description.into(),
                icon: None,
                shortcut: None,
            })
            .collect();
        let header = menu.pulled.as_ref().map(|(_, _, output)| if *output { tr("Nodes that take this") } else { tr("Nodes that give this") });
        let search =
            SearchMenu { id: "procedural-menu", at: menu.at, view: self.camera.view_size(), header, input: &menu.search, items: &items, searching: !menu.query.trim().is_empty(), selected: menu.selected };
        Some(node_canvas::search_menu(search, cx, |this: &mut Self, index, window, cx| this.pick(index, window, cx), |this: &mut Self, window, cx| this.close_menu(window, cx)))
    }

    fn canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let scene = self.scene();
        let overlay = Overlay {
            wire: match &self.drag {
                Some(Drag::Wire { node, pin, output, mouse, .. }) => node_canvas::pulled_wire(&scene, node.0, pin, *output, *mouse),
                _ => None,
            },
            rubber: match &self.drag {
                Some(Drag::Select { from, to, .. }) => Some((*from, *to)),
                _ => None,
            },
        };
        let hint = tr("Right-click to add a node · Drag from a pin to connect · Wheel to zoom · Right-drag to pan · F to see all · C for a comment");
        div()
            .id("procedural-canvas")
            .relative()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_hidden()
            .bg(rgb(0x1a1a1a))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if this.camera.scroll(event) {
                    cx.notify();
                }
            }))
            .drag_over::<DraggedAsset>(|style, asset, _, _| if asset.kind == AssetKind::Gltf { style.border_2().border_color(rgb(ui::ACCENT)) } else { style })
            .on_drop(cx.listener(|this, asset: &DraggedAsset, window, cx| this.drop_model(asset, window, cx)))
            .child(div().absolute().top_0().left_0().size_full().child(node_canvas::render(&scene, &self.camera, &overlay)))
            .child(node_canvas::empty_hint(hint))
            .children(self.menu_element(cx))
            .into_any_element()
    }

    fn bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let undo = icon_action("procedural-undo".into(), "undo", actions::tip(&tr("Undo"), "edit.undo", cx), cx.listener(|this, _, _, cx| this.step(true, cx)));
        let redo = icon_action("procedural-redo".into(), "redo", actions::tip(&tr("Redo"), "edit.redo", cx), cx.listener(|this, _, _, cx| this.step(false, cx)));
        let points = ui::icon_button("procedural-points", "show-points", None, self.shows_points, cx.listener(|this, _, _, cx| this.toggle_points(cx)))
            .tooltip(ui::tooltip(tr("Show Points: the points that come out of the selected node are drawn in the level, around where the camera looks (P)")));
        let place = Button::new("procedural-place")
            .label(tr("Put in the Level"))
            .icon(icons::component("procedural-graph"))
            .ghost()
            .small()
            .on_click(cx.listener(|this, _, _, cx| crate::control_procedural::place(&this.path, cx)));
        let name = self.path.rsplit('/').next().unwrap_or(&self.path).to_owned();
        let models: usize = self.level.objects.iter().map(|(_, _, models, _)| models).sum();
        let waiting: usize = self.level.objects.iter().map(|(.., waiting)| waiting).sum();
        let made = if waiting > 0 { trf("{count} models, still working…", &[("count", &count_told(models))]) } else { trf("{count} models", &[("count", &count_told(models))]) };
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
            .child(icons::icon("procedural-graph", PROCEDURAL, 18.))
            .child(div().flex_1().min_w(px(60.)).overflow_hidden().whitespace_nowrap().text_sm().child(name))
            .when(!self.level.objects.is_empty(), |bar| bar.child(div().flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(made)))
            .child(points)
            .child(undo)
            .child(redo)
            .child(ui::with_tooltip("procedural-place-tip", place, tr("Adds an object that uses this graph, in the middle of the view. Its size is the area that is filled")))
            .into_any_element()
    }
}

fn show(client: &BrpClient, points: ShowPoints) {
    // The game that is started now does not answer yet: it is asked again.
    let _ = client.call(methods::SHOW, serde_json::to_value(points).ok());
}

/// Nodes from another graph, around a place, with numbers of their own.
fn insert(graph: &mut Graph, other: Graph, middle: Point) -> Vec<NodeId> {
    let places = || other.nodes.iter().map(|node| (node.pos, size_of(&node.kind))).chain(other.comments.iter().map(|comment| (comment.pos, comment.size)));
    let low = places().fold([f32::MAX; 2], |low, (pos, _)| [low[0].min(pos[0]), low[1].min(pos[1])]);
    let high = places().fold([f32::MIN; 2], |high, (pos, size)| [high[0].max(pos[0] + size[0]), high[1].max(pos[1] + size[1])]);
    let by = [0, 1].map(|axis| ((middle[axis] - (low[axis] + high[axis]) / 2.) / 10.).round() * 10.);
    let first = graph.free_id().0;
    let ids: Vec<NodeId> = other.nodes.iter().map(|node| node.id).chain(other.comments.iter().map(|comment| comment.id)).collect();
    let new = |id: NodeId| ids.iter().position(|other| *other == id).map(|index| NodeId(first + index as u64));
    let moved = |pos: Point| [pos[0] + by[0], pos[1] + by[1]];
    graph.nodes.extend(other.nodes.iter().filter_map(|node| Some(Node { id: new(node.id)?, pos: moved(node.pos), ..node.clone() })));
    graph.comments.extend(other.comments.iter().filter_map(|comment| Some(Comment { id: new(comment.id)?, pos: moved(comment.pos), ..comment.clone() })));
    for link in &other.links {
        if let (Some(from), Some(to)) = (new(link.from.node), new(link.to.node)) {
            graph.link((from, &link.from.pin), (to, &link.to.pin));
        }
    }
    ids.iter().copied().filter_map(new).collect()
}

fn models_of(graph: &Graph, node: NodeId) -> Vec<WeightedModel> {
    match graph.node(node).and_then(|node| node.value("models")) {
        Some(Value::Models(models)) => models,
        _ => Vec::new(),
    }
}

fn change_models(graph: &mut Graph, node: NodeId, change: impl FnOnce(&mut Vec<WeightedModel>)) {
    let mut models = models_of(graph, node);
    change(&mut models);
    graph.set(node, "models", Value::Models(models));
}

/// A field with the button that gives it back its first value, when it has another.
fn with_reset(node: NodeId, name: &'static str, is_set: bool, is_other: bool, field: AnyElement, cx: &mut Context<ProceduralPanel>) -> AnyElement {
    let reset = (is_set && is_other).then(|| {
        ui::reset_button(SharedString::from(format!("reset-{node}-{name}")), tr("Back to the default value")).on_click(cx.listener(move |this, _, _, cx| {
            this.change(false, cx, |graph| {
                if let Some(node) = graph.node_mut(node) {
                    node.set.remove(name);
                }
            });
        }))
    });
    div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(field).children(reset).into_any_element()
}

fn column(rows: Vec<AnyElement>, scroll: &ScrollHandle) -> AnyElement {
    div()
        .w(px(320.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(rgb(ui::PANEL_BG))
        .border_l_1()
        .border_color(rgb(ui::BORDER))
        .child(ui::scroll_column("procedural-details", scroll, move |column| column.children(rows)))
        .into_any_element()
}

/// A button with only an icon: the tooltip says what it does.
fn icon_action(id: String, icon: &str, tip: impl Into<SharedString>, act: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    ui::icon_button(SharedString::from(id), icon, None, false, act).tooltip(ui::tooltip(tip)).into_any_element()
}

impl FieldHost for ProceduralPanel {
    type Target = Change;

    fn fields(&mut self) -> &mut Fields<Change> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Change, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let target = target.clone();
        self.change(live, cx, move |graph| target(graph, &edit));
    }

    fn begin_scrub(&mut self, _: &Change, _: &mut Context<Self>) {
        self.before = self.graph.as_ref().ok().cloned();
    }
}

impl EventEmitter<PanelEvent> for ProceduralPanel {}

impl Focusable for ProceduralPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl gpui_component::dock::Panel for ProceduralPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("Procedural Graph"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("Procedural Graph")
    }
}

impl BasePanel for ProceduralPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for ProceduralPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div()
            .track_focus(&self.focus)
            .key_context("ProceduralEditor")
            .size_full()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| this.save(cx)));
        if let Err(error) = &self.graph {
            return base
                .p_3()
                .gap_2()
                .child(div().text_sm().text_color(rgb(ui::ERROR)).child(trf("Cannot open {path}", &[("path", &self.path)])))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(error.clone()));
        }
        if !self.framed {
            self.frame();
        }
        let view = cx.entity().downgrade();
        // During a drag the mouse is followed in the whole window.
        let follow = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| this.drag_move(event, cx));
                    }
                });
                let released = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.drag_end(event, window, cx));
                    }
                });
            },
        );
        let details = self.details(window, cx);
        base.child(self.bar(cx))
            .child(div().flex_1().min_h(px(0.)).flex().child(self.canvas(cx)).child(details))
            .child(follow.absolute().size_0())
            .child(fields::scrub_listeners(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_pasted_has_numbers_of_its_own() {
        let mut graph = Graph::example();
        let mut copy = graph.clone();
        copy.comments.push(Comment { id: NodeId(9), title: "Trees".into(), pos: [-20., -40.], size: [900., 200.] });
        let new = insert(&mut graph, copy, [2000., 0.]);
        assert_eq!(new.iter().map(|id| id.0).collect::<Vec<_>>(), [5, 6, 7, 8, 9]);
        assert_eq!((graph.nodes.len(), graph.links.len(), graph.comments.len()), (8, 6, 1));
        assert_eq!(graph.source_of(NodeId(8), "points"), Some(&PinRef::new(NodeId(7), "points")));
        let gap = |a: u64, b: u64| graph.node(NodeId(b)).unwrap().pos[0] - graph.node(NodeId(a)).unwrap().pos[0];
        assert_eq!((gap(5, 6), gap(1, 2)), (260., 260.));
        assert!(graph.node(NodeId(5)).unwrap().pos[0] > 1000.);
    }

    #[test]
    fn numbers_are_read_at_a_glance() {
        assert_eq!([0, 12, 999, 1000, 1234567].map(count_told), ["0", "12", "999", "1,000", "1,234,567"]);
        assert_eq!(told(&Value::Number(2.50)), "2.5");
        let model = |name: &str| WeightedModel { model: format!("models/{name}.glb"), weight: 1.0 };
        assert_eq!(told(&Value::Models(vec![model("oak"), model("pine"), model("birch")])), "oak +2");
    }

    #[test]
    fn every_node_has_room_for_its_rows() {
        for def in nodes::all() {
            let rows = def.inputs.len().max(def.outputs.len()) + def.props.len();
            assert!(size_of(def.kind)[1] >= node_canvas::HEADER + rows as f32 * node_canvas::ROW, "{}", def.kind);
            assert!(nodes::CATEGORIES.contains(&def.category));
        }
    }
}
