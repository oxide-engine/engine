//! The patch graph: the signals and binds of a Tarsia `patch` as nodes and
//! wires, drawn on the shared node canvas (`crate::node_canvas`).
//!
//! The graph is a view of the text (`oxide_tarsia::patch_graph`): it is
//! rebuilt from the text whenever the text changes, and every edit made here
//! goes through [`crate::patch_doc`], which rewrites only the spans it
//! changes. Inputs, functions and operators are the expression nodes,
//! signals and fields the shared values, binds the destinations; code
//! members (`state`, `on`, `fn`) are closed nodes, edited as text.
//!
//! While the game runs the same version of the patch, every node shows its
//! value of this frame and every wire a small oscilloscope
//! (`oxide.live.patch.values`, polled while the view is drawn).

use gpui_component::scroll::ScrollableElement as _;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, DispatchPhase, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point as ScreenPoint, ScrollEvent, SharedString, Subscription, Window, canvas, div, point, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_protocol::live::{PatchValues, PatchValuesQuery, methods as live_methods};
use oxide_tarsia::live::compile_patch_with_spans;
use oxide_tarsia::patch_graph::{self, GraphEdit, GraphNode, LIBRARY, NodeKind, PatchGraph};

use crate::i18n::{tr, tr_dyn, trf};
use crate::node_canvas::{self, Camera, Decoration, Hit, MenuItem, Overlay, Point, Scene, SceneNode, ScenePin, SceneWire, SearchMenu};
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;

/// How often the live values are read while the view is drawn.
const VALUES_REFRESH: Duration = Duration::from_millis(66);
/// Samples kept for the oscilloscopes of the wires.
const SCOPE_SAMPLES: usize = 48;
/// A drag starts after this many pixels.
const DRAG_THRESHOLD: f32 = 3.;

/// The header colour of a kind of node.
pub fn kind_color(kind: NodeKind) -> u32 {
    match kind {
        NodeKind::Signal => 0x2e7d5b,
        NodeKind::Bind => 0x8a5a2b,
        NodeKind::Field => 0x5d6d3a,
        NodeKind::Code => 0x444444,
        NodeKind::Input => 0x3b6ea5,
        NodeKind::Generator => 0x6a4f8a,
        NodeKind::Math => 0x4f5f9a,
        NodeKind::Mapping => 0x4f7f8a,
        NodeKind::Filter => 0x7a5ba5,
        NodeKind::Color => 0xa5533b,
        NodeKind::Operator => 0x56606a,
        NodeKind::Expression => 0x555555,
    }
}

/// The value of a node as a short text.
fn value_text(value: &[f32]) -> String {
    match value {
        [] => String::new(),
        [x] => format!("{x:.3}"),
        many => many.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(" "),
    }
}

enum Drag {
    Pan { start_mouse: ScreenPoint<Pixels>, start_pan: [f32; 2], moved: bool, button: MouseButton },
    /// Members being moved (with the nodes they own), from where they were.
    Nodes { start: Point, owners: Vec<(String, Point)>, delta: Point, moved: bool },
    /// A wire pulled from an output (`output`) or an input (`node`, `pin`).
    /// `detach`: the input it was taken from (the wire is moved elsewhere).
    Wire { node: String, pin: String, output: bool, mouse: Point, detach: Option<(String, String)> },
    Select { start: Point, current: Point, add: bool },
}

/// The node search, open on the canvas.
struct NodeMenu {
    at: ScreenPoint<Pixels>,
    graph: Point,
    /// Pulled from an output (`from`) or from an input (`into`).
    from: Option<String>,
    into: Option<(String, String)>,
    search: Entity<InputState>,
    query: String,
    selected: usize,
    _subscription: Subscription,
}

/// A text field of the selected node (a constant, a property, the name).
struct Field {
    label: SharedString,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// The values of the running patch, read from the game.
#[derive(Default)]
struct LiveValues {
    /// Program node of every graph node with a value.
    program: HashMap<String, u32>,
    shape: u64,
    values: Vec<Vec<f32>>,
    history: HashMap<u32, VecDeque<f32>>,
    /// The game runs this patch and its program matches the text.
    matches: bool,
    running: bool,
    in_flight: bool,
    last: Option<Instant>,
}

pub struct PatchView {
    path: String,
    focus: FocusHandle,
    text: String,
    graphs: Vec<PatchGraph>,
    /// The patch shown (its name).
    patch: Option<String>,
    camera: Camera,
    framed: bool,
    selection: Vec<String>,
    drag: Option<Drag>,
    menu: Option<NodeMenu>,
    fields: Vec<Field>,
    /// The node and text the fields were made for.
    fields_for: Option<(String, String)>,
    live: LiveValues,
}

impl PatchView {
    pub fn new(path: String, text: String, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            path,
            focus: cx.focus_handle(),
            text: String::new(),
            graphs: Vec::new(),
            patch: None,
            camera: Camera::default(),
            framed: false,
            selection: Vec::new(),
            drag: None,
            menu: None,
            fields: Vec::new(),
            fields_for: None,
            live: LiveValues::default(),
        };
        view.set_text(text, cx);
        view
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The text changed (typed, or after a graph edit): the graph follows it.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.text && !self.graphs.is_empty() {
            return;
        }
        self.text = text;
        self.graphs = PatchGraph::build_all(&self.text);
        if self.patch.as_ref().is_none_or(|name| !self.graphs.iter().any(|g| &g.patch == name)) {
            self.patch = self.graphs.first().map(|g| g.patch.clone());
            self.framed = false;
        }
        let graph = self.graph().cloned();
        self.selection.retain(|id| graph.as_ref().is_some_and(|g| g.node(id).is_some()));
        self.map_program();
        cx.notify();
    }

    fn graph(&self) -> Option<&PatchGraph> {
        let name = self.patch.as_ref()?;
        self.graphs.iter().find(|g| &g.patch == name)
    }

    pub fn patch_names(&self) -> Vec<String> {
        self.graphs.iter().map(|g| g.patch.clone()).collect()
    }

    pub fn current_patch(&self) -> Option<String> {
        self.patch.clone()
    }

    pub fn show_patch(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.graphs.iter().any(|g| g.patch == name) {
            self.patch = Some(name.to_owned());
            self.selection.clear();
            self.framed = false;
            self.map_program();
            cx.notify();
        }
    }

    /// Which program node computes each graph node (by the span of its
    /// expression), from the editor's own compile of the text.
    fn map_program(&mut self) {
        self.live.program.clear();
        self.live.matches = false;
        let Some(graph) = self.graph() else { return };
        let module = patch_graph::parse_source(&self.text);
        let Some(decl) = module.items.iter().find_map(|item| match item {
            oxide_tarsia::ast::Item::Patch(p) if p.name.name == graph.patch => Some(p),
            _ => None,
        }) else {
            return;
        };
        let (program, _, spans) = compile_patch_with_spans(decl);
        let mut program_of = HashMap::new();
        for node in &graph.nodes {
            let span = match node.kind {
                NodeKind::Signal | NodeKind::Bind => node.value_span,
                NodeKind::Field | NodeKind::Code => None,
                _ => Some(node.span),
            };
            if let Some(span) = span
                && let Some((_, id)) = spans.iter().rev().find(|(s, _)| *s == span)
            {
                program_of.insert(node.id.clone(), *id);
            }
        }
        self.live.program = program_of;
        self.live.shape = program.shape();
    }

    // ----- live values ------------------------------------------------------

    fn refresh_values(&mut self, cx: &mut Context<Self>) {
        let Some(patch) = self.patch.clone() else { return };
        if self.live.in_flight || self.live.last.is_some_and(|t| t.elapsed() < VALUES_REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.live.running = false;
            self.live.matches = false;
            return;
        };
        self.live.in_flight = true;
        self.live.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(live_methods::PATCH_VALUES, Some(serde_json::to_value(PatchValuesQuery { patch })?))?;
                    Ok::<PatchValues, anyhow::Error>(serde_json::from_value(value)?)
                })
                .await;
            this.update(cx, |this, cx| {
                this.live.in_flight = false;
                match result {
                    Ok(values) => {
                        this.live.running = values.running;
                        this.live.matches = values.shape == this.live.shape && Some(&values.patch) == this.patch.as_ref();
                        if this.live.matches {
                            for (id, value) in values.values.iter().enumerate() {
                                let history = this.live.history.entry(id as u32).or_default();
                                history.push_back(value.first().copied().unwrap_or(0.));
                                while history.len() > SCOPE_SAMPLES {
                                    history.pop_front();
                                }
                            }
                            this.live.values = values.values;
                        } else {
                            this.live.history.clear();
                        }
                    }
                    Err(_) => {
                        this.live.running = false;
                        this.live.matches = false;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        // Drawn again for the next reading, as long as the view is shown.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(VALUES_REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn live_value(&self, node: &str) -> Option<&Vec<f32>> {
        if !self.live.matches {
            return None;
        }
        self.live.program.get(node).and_then(|id| self.live.values.get(*id as usize))
    }

    // ----- scene ------------------------------------------------------------

    /// Nodes are numbered from 1 in the order of the graph.
    fn scene(&self) -> Scene {
        let Some(graph) = self.graph() else { return Scene::default() };
        let index: HashMap<&str, u64> = graph.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i as u64 + 1)).collect();
        let (moving, delta): (HashSet<&str>, Point) = match &self.drag {
            Some(Drag::Nodes { owners, delta, moved: true, .. }) => (owners.iter().map(|(id, _)| id.as_str()).collect(), *delta),
            _ => (HashSet::new(), [0., 0.]),
        };
        let mut scene = Scene::default();
        for node in &graph.nodes {
            let offset = if moving.contains(node.owner.as_str()) { delta } else { [0., 0.] };
            scene.nodes.push(self.scene_node(node, index[node.id.as_str()], [node.pos[0] + offset[0], node.pos[1] + offset[1]]));
        }
        for link in &graph.links {
            let (Some(from), Some(to)) = (index.get(link.from.as_str()), index.get(link.to.as_str())) else { continue };
            let source = graph.node(&link.from);
            let scope = self
                .live
                .program
                .get(&link.from)
                .and_then(|id| self.live.history.get(id))
                .filter(|_| self.live.matches && self.live.running)
                .map(|h| h.iter().copied().collect());
            scene.wires.push(SceneWire {
                from: (*from, "out".to_owned()),
                to: (*to, link.pin.clone()),
                color: source.map_or(0x9a9a9a, |n| wire_color(n.kind)),
                selected: self.selection.contains(&link.from) || self.selection.contains(&link.to),
                scope,
            });
        }
        scene
    }

    fn scene_node(&self, node: &GraphNode, id: u64, pos: Point) -> SceneNode {
        let mut scene_node = SceneNode {
            id,
            pos,
            size: node.size(),
            title: SharedString::from(match node.kind {
                NodeKind::Signal => format!("signal {}", node.title),
                NodeKind::Field => format!("field {}", node.title),
                NodeKind::Bind => format!("→ {}", node.title),
                _ => node.title.clone(),
            }),
            header: kind_color(node.kind),
            selected: self.selection.contains(&node.id),
            dim: node.kind == NodeKind::Code,
            note: node.doc.as_ref().map(|d| SharedString::from(d.lines().next().unwrap_or_default().to_owned())),
            ..Default::default()
        };
        for (row, pin) in node.inputs.iter().enumerate() {
            let hint = if pin.source.is_some() {
                None
            } else {
                match (&pin.value, &pin.default) {
                    (Some(value), _) => Some((SharedString::from(value.clone()), 0xb0b0b0)),
                    (None, Some(default)) => Some((SharedString::from(default.clone()), 0x6a6a6a)),
                    (None, None) => None,
                }
            };
            scene_node.inputs.push(ScenePin {
                name: pin.name.clone(),
                label: SharedString::from(if pin.name == "in" || pin.name == "value" { String::new() } else { pin.name.clone() }),
                color: 0x9a9a9a,
                connected: pin.source.is_some(),
                row,
                hint,
            });
        }
        for (j, prop) in node.props.iter().enumerate() {
            let value = if prop.value.is_empty() { prop.default.clone().unwrap_or_default() } else { prop.value.clone() };
            scene_node.decorations.push(Decoration::Row {
                row: node.inputs.len() + j,
                label: SharedString::from(prop.name.clone()),
                value: SharedString::from(value),
                color: if prop.value.is_empty() { 0x6a6a6a } else { 0xd8c27a },
            });
        }
        if node.output {
            scene_node.outputs.push(ScenePin { name: "out".into(), label: SharedString::default(), color: wire_color(node.kind), connected: true, row: 0, hint: None });
        }
        if node.kind == NodeKind::Code {
            scene_node.decorations.push(Decoration::Text { origin: [node_canvas::PADDING, node_canvas::HEADER + 2.], text: SharedString::from(node.text.clone()), color: 0x9a9a9a });
            scene_node.badge = Some((tr("code"), 0x9a9a9a));
        }
        if let Some(value) = self.live_value(&node.id) {
            let x = value.first().copied().unwrap_or(0.);
            let color = if value.len() >= 3 {
                let c = |v: f32| (v.clamp(0., 1.) * 255.) as u32;
                (c(value[0]) << 16) | (c(value[1]) << 8) | c(value[2])
            } else {
                0x56d4dd
            };
            let fraction = if value.len() >= 3 { 1. } else { x.abs().min(1.) };
            scene_node.decorations.push(Decoration::Meter { fraction, label: SharedString::default(), color });
            scene_node.badge = Some((SharedString::from(value_text(value)), if self.live.running { 0x9fe0a8 } else { 0x7a7a7a }));
        }
        scene_node
    }

    fn node_at_scene_id(&self, id: u64) -> Option<&GraphNode> {
        self.graph().and_then(|g| g.nodes.get(id as usize - 1))
    }

    // ----- editing ----------------------------------------------------------

    fn apply(&mut self, edits: Vec<GraphEdit>, cx: &mut Context<Self>) -> Option<String> {
        let patch = self.patch.clone();
        let path = self.path.clone();
        let result = crate::patch_doc::edit(&path, patch.as_deref(), &edits, cx);
        match result {
            Ok(outcome) => {
                if let Some(text) = crate::patch_doc::text(&self.path, cx) {
                    self.set_text(text, cx);
                }
                outcome.node
            }
            Err(problem) => {
                Toast::error(tr("The graph cannot do that")).text(problem).show(cx);
                None
            }
        }
    }

    pub fn undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let path = self.path.clone();
        match crate::patch_doc::undo(&path, redo, cx) {
            Ok(_) => {
                if let Some(text) = crate::patch_doc::text(&self.path, cx) {
                    self.set_text(text, cx);
                }
            }
            Err(problem) => {
                Toast::info(tr("Nothing to undo in the graph")).text(problem).show(cx);
            }
        }
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let Some(graph) = self.graph() else { return };
        // Expression nodes first (deepest first), then members: ids stay valid.
        let mut ids: Vec<String> = self.selection.iter().filter(|id| graph.node(id).is_some_and(|n| n.kind != NodeKind::Code)).cloned().collect();
        ids.sort_by_key(|id| std::cmp::Reverse(id.matches('/').count()));
        if ids.is_empty() {
            return;
        }
        // Each removal changes the text: one at a time, as one undo step.
        let edits = ids.into_iter().map(|node| GraphEdit::Remove { node }).collect();
        self.selection.clear();
        self.apply(edits, cx);
    }

    pub fn frame(&mut self) {
        let scene = self.scene();
        let ids: Vec<u64> = match self.graph() {
            Some(graph) if !self.selection.is_empty() => {
                graph.nodes.iter().enumerate().filter(|(_, n)| self.selection.contains(&n.id)).map(|(i, _)| i as u64 + 1).collect()
            }
            _ => Vec::new(),
        };
        if let Some((origin, extent)) = scene.bounds(&ids) {
            self.framed = self.camera.frame(origin, extent, 0.35, 1.2);
        }
    }

    // ----- menu ---------------------------------------------------------------

    fn menu_items(&self, query: &str) -> Vec<&'static patch_graph::OpDef> {
        let mut items: Vec<&'static patch_graph::OpDef> = LIBRARY
            .iter()
            .filter(|def| query.is_empty() || node_canvas::matches_words(query, &format!("{} {} {} {}", def.title, def.op, def.kind.category(), def.description)))
            .collect();
        if query.is_empty() {
            items.sort_by_key(|def| def.kind.category());
        }
        items
    }

    fn open_menu(&mut self, at: ScreenPoint<Pixels>, from: Option<String>, into: Option<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder(tr("Search nodes…"), window, cx);
            state
        });
        let subscription = cx.subscribe_in(&search, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if let Some(menu) = this.menu.as_mut() {
                    menu.query = text;
                    menu.selected = 0;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let selected = this.menu.as_ref().map_or(0, |m| m.selected);
                this.pick(selected, window, cx);
            }
            _ => {}
        });
        let origin = self.camera.bounds.get().origin;
        let graph = self.camera.to_graph(point(origin.x + at.x, origin.y + at.y));
        search.update(cx, |input, cx| input.focus(window, cx));
        self.menu = Some(NodeMenu { at, graph, from, into, search, query: String::new(), selected: 0, _subscription: subscription });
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
        let items = self.menu_items(&menu.query);
        let Some(def) = items.get(index.min(items.len().saturating_sub(1))) else { return };
        let edit = GraphEdit::Add { op: def.op.to_owned(), x: menu.graph[0].round(), y: menu.graph[1].round(), name: None, into: menu.into, from: menu.from };
        if let Some(node) = self.apply(vec![edit], cx) {
            self.selection = vec![node];
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn move_menu_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_ref() else { return };
        let count = self.menu_items(&menu.query).len();
        if let Some(menu) = self.menu.as_mut()
            && count > 0
        {
            menu.selected = (menu.selected as i32 + delta).rem_euclid(count as i32) as usize;
            cx.notify();
        }
    }

    // ----- mouse ------------------------------------------------------------

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.menu.is_some() {
            self.close_menu(window, cx);
        }
        let p = self.camera.to_graph(event.position);
        if matches!(event.button, MouseButton::Right | MouseButton::Middle) {
            self.drag = Some(Drag::Pan { start_mouse: event.position, start_pan: self.camera.pan, moved: false, button: event.button });
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let additive = event.modifiers.control || event.modifiers.shift;
        let scene = self.scene();
        let Some(graph) = self.graph().cloned() else { return };
        match scene.hit_test(p) {
            Hit::Pin { node, pin, output } => {
                let Some(graph_node) = self.node_at_scene_id(node).cloned() else { return };
                if output {
                    self.drag = Some(Drag::Wire { node: graph_node.id, pin, output: true, mouse: p, detach: None });
                } else if let Some(source) = graph_node.pin(&pin).and_then(|pin| pin.source.clone()) {
                    if event.modifiers.alt {
                        self.apply(vec![GraphEdit::Disconnect { node: graph_node.id, pin }], cx);
                    } else {
                        // A connected input: its wire is taken and moved elsewhere.
                        self.drag = Some(Drag::Wire { node: source, pin: "out".into(), output: true, mouse: p, detach: Some((graph_node.id, pin)) });
                    }
                } else {
                    self.drag = Some(Drag::Wire { node: graph_node.id, pin, output: false, mouse: p, detach: None });
                }
            }
            Hit::Node(id) | Hit::Hot(id) => {
                let Some(graph_node) = self.node_at_scene_id(id).cloned() else { return };
                if additive {
                    if let Some(i) = self.selection.iter().position(|s| *s == graph_node.id) {
                        self.selection.remove(i);
                    } else {
                        self.selection.push(graph_node.id.clone());
                    }
                } else if !self.selection.contains(&graph_node.id) {
                    self.selection = vec![graph_node.id.clone()];
                }
                if event.click_count >= 2 {
                    self.reveal_in_text(&graph_node, cx);
                    return;
                }
                // The members of the selection move, with the nodes they own.
                let mut owners: Vec<(String, Point)> = Vec::new();
                for id in &self.selection {
                    let Some(node) = graph.node(id) else { continue };
                    let Some(owner) = graph.node(&node.owner) else { continue };
                    if owner.kind != NodeKind::Code && !owners.iter().any(|(o, _)| *o == owner.id) {
                        owners.push((owner.id.clone(), owner.pos));
                    }
                }
                self.drag = Some(Drag::Nodes { start: p, owners, delta: [0., 0.], moved: false });
            }
            Hit::Wire(index) => {
                if event.modifiers.alt
                    && let Some(link) = graph.links.get(index)
                {
                    self.apply(vec![GraphEdit::Disconnect { node: link.to.clone(), pin: link.pin.clone() }], cx);
                }
            }
            Hit::CommentTitle(_) | Hit::CommentResize(_) | Hit::Arrow(_) | Hit::Empty => {
                if !additive {
                    self.selection.clear();
                }
                self.drag = Some(Drag::Select { start: p, current: p, add: additive });
            }
        }
        cx.notify();
    }

    fn drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else { return };
        let p = self.camera.to_graph(event.position);
        let zoom = self.camera.zoom;
        match drag {
            Drag::Pan { start_mouse, start_pan, moved, .. } => {
                let (dx, dy) = (f32::from(event.position.x - start_mouse.x), f32::from(event.position.y - start_mouse.y));
                if !*moved && dx.abs().max(dy.abs()) < DRAG_THRESHOLD {
                    return;
                }
                *moved = true;
                self.camera.pan = [start_pan[0] + dx, start_pan[1] + dy];
            }
            Drag::Nodes { start, delta, moved, .. } => {
                let d = [p[0] - start[0], p[1] - start[1]];
                if !*moved && d[0].abs().max(d[1].abs()) * zoom < DRAG_THRESHOLD {
                    return;
                }
                *moved = true;
                // Positions are whole numbers in the text; snapped to 10 without Ctrl.
                let snap = |v: f32| if event.modifiers.control { v.round() } else { (v / 10.).round() * 10. };
                *delta = [snap(d[0]), snap(d[1])];
            }
            Drag::Wire { mouse, .. } => *mouse = p,
            Drag::Select { current, .. } => *current = p,
        }
        cx.notify();
    }

    fn drag_end(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        let p = self.camera.to_graph(event.position);
        match drag {
            Drag::Pan { moved, button, start_mouse, start_pan } => {
                if button != event.button {
                    self.drag = Some(Drag::Pan { start_mouse, start_pan, moved, button });
                    return;
                }
                if !moved && button == MouseButton::Right {
                    let origin = self.camera.bounds.get().origin;
                    self.open_menu(point(event.position.x - origin.x, event.position.y - origin.y), None, None, window, cx);
                }
            }
            Drag::Nodes { owners, delta, moved, .. } => {
                if moved && (delta[0] != 0. || delta[1] != 0.) {
                    let edits = owners.into_iter().map(|(node, at)| GraphEdit::Move { node, x: at[0] + delta[0], y: at[1] + delta[1] }).collect();
                    self.apply(edits, cx);
                }
            }
            Drag::Wire { node, pin, output, detach, .. } => {
                let scene = self.scene();
                match scene.hit_test(p) {
                    Hit::Pin { node: target, pin: target_pin, output: target_output } if target_output != output => {
                        let Some(target) = self.node_at_scene_id(target).map(|n| n.id.clone()) else { return };
                        let (from, to, to_pin) = if output { (node, target, target_pin) } else { (target, node, pin) };
                        let mut edits = Vec::new();
                        if let Some((old, old_pin)) = detach.filter(|(old, old_pin)| *old != to || *old_pin != to_pin) {
                            edits.push(GraphEdit::Disconnect { node: old, pin: old_pin });
                        }
                        edits.push(GraphEdit::Connect { from, to, pin: to_pin });
                        self.apply(edits, cx);
                    }
                    Hit::Empty | Hit::Wire(_) | Hit::Arrow(_) => {
                        if let Some((old, old_pin)) = detach {
                            // A wire taken off and dropped: the input goes back to its default.
                            self.apply(vec![GraphEdit::Disconnect { node: old, pin: old_pin }], cx);
                        } else {
                            let origin = self.camera.bounds.get().origin;
                            let at = point(event.position.x - origin.x, event.position.y - origin.y);
                            if output {
                                self.open_menu(at, Some(node), None, window, cx);
                            } else {
                                self.open_menu(at, None, Some((node, pin)), window, cx);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Drag::Select { start, current, add } => {
                let scene = self.scene();
                let ids = scene.nodes_in_rect(start, current);
                if (start[0] - current[0]).abs() + (start[1] - current[1]).abs() > 2. {
                    let picked: Vec<String> = ids.into_iter().filter_map(|id| self.node_at_scene_id(id).map(|n| n.id.clone())).collect();
                    if !add {
                        self.selection.clear();
                    }
                    for id in picked {
                        if !self.selection.contains(&id) {
                            self.selection.push(id);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if self.camera.scroll(event) {
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        if self.menu.is_some() {
            match keys.key.as_str() {
                "escape" => self.close_menu(window, cx),
                "down" => self.move_menu_selection(1, cx),
                "up" => self.move_menu_selection(-1, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let control = keys.modifiers.control;
        match keys.key.as_str() {
            "delete" | "backspace" if !control => self.delete_selection(cx),
            "z" if control && keys.modifiers.shift => self.undo(true, cx),
            "z" if control => self.undo(false, cx),
            "y" if control => self.undo(true, cx),
            "f" if !control => self.frame(),
            "a" if control => {
                self.selection = self.graph().map(|g| g.nodes.iter().map(|n| n.id.clone()).collect()).unwrap_or_default();
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Double click: the text view at the node.
    fn reveal_in_text(&mut self, node: &GraphNode, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let line = node.line;
        cx.defer(move |cx| {
            if let Some(panel) = crate::patch_doc::panel_for(&path, cx) {
                panel.update(cx, |panel, cx| panel.show_text_at(line, cx));
            }
        });
    }

    // ----- details ------------------------------------------------------------

    /// The text fields of the selected node, made again when the selection
    /// or the text changes.
    fn ensure_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = (self.selection.len() == 1).then(|| self.selection[0].clone());
        let wanted = selected.clone().map(|id| (id, self.text.clone()));
        if wanted == self.fields_for {
            return;
        }
        self.fields_for = wanted;
        self.fields.clear();
        let Some(node) = selected.and_then(|id| self.graph().and_then(|g| g.node(&id)).cloned()) else { return };
        if node.kind == NodeKind::Code {
            return;
        }
        let mut specs: Vec<(Option<String>, SharedString, String, Option<String>)> = Vec::new();
        if matches!(node.kind, NodeKind::Signal | NodeKind::Field) {
            specs.push((None, tr("Name"), node.title.clone(), None));
        }
        for pin in node.inputs.iter().filter(|pin| pin.source.is_none()) {
            specs.push((Some(pin.name.clone()), SharedString::from(pin.name.clone()), pin.value.clone().unwrap_or_default(), pin.default.clone()));
        }
        for prop in &node.props {
            specs.push((Some(prop.name.clone()), SharedString::from(prop.name.clone()), prop.value.clone(), prop.default.clone()));
        }
        for (key, label, value, placeholder) in specs {
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(value.clone(), window, cx);
                if let Some(placeholder) = &placeholder {
                    state.set_placeholder(placeholder.clone(), window, cx);
                }
                state
            });
            let node_id = node.id.clone();
            let field_key = key;
            let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                    let text = input.read(cx).value().trim().to_string();
                    let current = this.graph().and_then(|g| g.node(&node_id)).cloned();
                    let Some(current) = current else { return };
                    let edit = match &field_key {
                        None if text != current.title && !text.is_empty() => GraphEdit::Rename { node: node_id.clone(), name: text },
                        Some(key) => {
                            let now = current.pin(key).and_then(|p| p.value.clone()).or_else(|| current.prop(key).map(|p| p.value.clone())).unwrap_or_default();
                            if text == now || text.is_empty() {
                                return;
                            }
                            GraphEdit::SetValue { node: node_id.clone(), pin: key.clone(), value: text }
                        }
                        None => return,
                    };
                    let renamed = matches!(edit, GraphEdit::Rename { .. });
                    this.apply(vec![edit], cx);
                    if renamed
                        && let Some(graph) = this.graph()
                    {
                        // The node's id follows its name.
                        let name = input.read(cx).value().trim().to_string();
                        let prefix = if node_id.starts_with("f:") { "f:" } else { "s:" };
                        let id = format!("{prefix}{name}");
                        if graph.node(&id).is_some() {
                            this.selection = vec![id];
                        }
                    }
                }
            });
            self.fields.push(Field { label, input, _subscription: subscription });
        }
    }

    fn details(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = div().id("patch-details").w(px(240.)).flex_none().h_full().flex().flex_col().gap_1().p_2().bg(rgb(ui::PANEL_BG)).border_l_1().border_color(rgb(ui::BORDER)).overflow_y_scrollbar();
        let Some(graph) = self.graph() else { return panel.into_any_element() };
        let selected = (self.selection.len() == 1).then(|| self.selection[0].clone()).and_then(|id| graph.node(&id).cloned());
        let Some(node) = selected else {
            let text: SharedString = if self.selection.len() > 1 {
                trf("{count} nodes selected", &[("count", &self.selection.len().to_string())]).into()
            } else {
                tr("Select a node to edit its values.")
            };
            return panel.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text)).into_any_element();
        };
        panel = panel
            .child(div().text_sm().text_color(rgb(kind_color(node.kind) | 0x404040)).child(match node.kind {
                NodeKind::Bind => format!("→ {}", node.title),
                _ => node.title.clone(),
            }))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{} · {}", tr_dyn(node.kind.category()), trf("line {line}", &[("line", &node.line.to_string())]))));
        if let Some(def) = patch_graph::find_op(&node.op) {
            panel = panel.child(div().text_xs().text_color(rgb(0x9a9a9a)).child(def.description));
        }
        if let Some(doc) = &node.doc {
            panel = panel.child(div().text_xs().text_color(rgb(0x8fb08f)).child(doc.clone()));
        }
        if node.kind == NodeKind::Code {
            panel = panel
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Code is edited as text: double-click the node to open it.")))
                .child(div().p_1().rounded(px(3.)).bg(rgb(0x1e1e1e)).text_xs().font_family("monospace").text_color(rgb(0xc8c8c8)).child(node.text.clone()));
            return panel.into_any_element();
        }
        for field in &self.fields {
            panel = panel.child(div().flex().flex_col().gap(px(2.)).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(field.label.clone())).child(Input::new(&field.input).xsmall()));
        }
        for pin in node.inputs.iter().filter(|pin| pin.source.is_some()) {
            let source = pin.source.as_deref().and_then(|s| graph.node(s)).map(|n| n.title.clone()).unwrap_or_default();
            let (node_id, pin_name) = (node.id.clone(), pin.name.clone());
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{} ← {source}", pin.name)))
                    .child(
                        ui::tool_button(SharedString::from(format!("patch-disconnect-{}", pin.name)), tr("Disconnect"), false, cx.listener(move |this, _, _, cx| {
                            this.apply(vec![GraphEdit::Disconnect { node: node_id.clone(), pin: pin_name.clone() }], cx);
                        }))
                        .tooltip(ui::tooltip(tr("The pin goes back to its default value (Alt+click on the pin)"))),
                    ),
            );
        }
        if let Some(value) = self.live_value(&node.id) {
            panel = panel.child(div().text_xs().text_color(rgb(0x9fe0a8)).child(trf("Now: {value}", &[("value", &value_text(value))])));
        }
        panel.into_any_element()
    }

    fn render_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.menu.as_ref() else { return div().into_any_element() };
        let items: Vec<MenuItem> = self
            .menu_items(&menu.query)
            .into_iter()
            .map(|def| MenuItem { title: def.title.into(), category: def.kind.category().into(), color: kind_color(def.kind), description: def.description.into(), icon: None, shortcut: None })
            .collect();
        let header = if menu.from.is_some() {
            Some(tr("Nodes that read this value"))
        } else if let Some((_, pin)) = &menu.into {
            Some(trf("Nodes that feed '{pin}'", &[("pin", pin)]).into())
        } else {
            None
        };
        let search = SearchMenu {
            id: "patch-menu",
            at: menu.at,
            view: self.camera.view_size(),
            header,
            input: &menu.search,
            items: &items,
            searching: !menu.query.is_empty(),
            selected: menu.selected,
        };
        node_canvas::search_menu(search, cx, |this: &mut Self, index, window, cx| this.pick(index, window, cx), |this: &mut Self, window, cx| this.close_menu(window, cx))
    }

    fn overlay(&self, scene: &Scene) -> Overlay {
        let index = |id: &str| self.graph().and_then(|g| g.nodes.iter().position(|n| n.id == id)).map(|i| i as u64 + 1);
        Overlay {
            wire: match &self.drag {
                Some(Drag::Wire { node, pin, output, mouse, .. }) => index(node).and_then(|id| node_canvas::pulled_wire(scene, id, pin, *output, *mouse)),
                _ => None,
            },
            rubber: match &self.drag {
                Some(Drag::Select { start, current, .. }) => Some((*start, *current)),
                _ => None,
            },
        }
    }
}

fn wire_color(kind: NodeKind) -> u32 {
    kind_color(kind) | 0x303030
}

impl gpui::Render for PatchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_values(cx);
        self.ensure_fields(window, cx);
        if !self.framed && self.graph().is_some() {
            self.frame();
        }
        let scene = self.scene();
        let overlay = self.overlay(&scene);
        let mut layer = div().absolute().top_0().left_0().size_full().child(node_canvas::render(&scene, &self.camera, &overlay));
        if self.menu.is_some() {
            layer = layer.child(self.render_menu(cx));
        }
        let status: Option<(SharedString, u32)> = if self.graphs.is_empty() {
            Some((tr("No patch in this file: write `patch Name { … }` in the text view."), ui::TEXT_DIM))
        } else if Session::global(cx).read(cx).client().is_none() {
            None
        } else if !self.live.running && self.live.last.is_some() && self.live.matches {
            Some((tr("This patch does not run now (switched off, or not in this level)."), 0xb0a070))
        } else if !self.live.matches && self.live.last.is_some() {
            Some((tr("Live values appear when the game runs this version: save to reload it."), ui::TEXT_DIM))
        } else {
            None
        };
        if let Some((text, color)) = status {
            layer = layer.child(div().absolute().left(px(12.)).top(px(8.)).text_xs().text_color(rgb(color)).child(text));
        }
        if self.graph().is_some_and(|g| g.nodes.len() <= 1) && self.menu.is_none() {
            layer = layer.child(node_canvas::empty_hint(tr("Right-click to add nodes · drag from a pin to connect · wheel to zoom · right-drag to pan")));
        }
        let view = cx.entity().downgrade();
        div()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .id("patch-canvas")
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .overflow_hidden()
                    .bg(rgb(0x1a1a1a))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.scroll(event, cx)))
                    .child(layer),
            )
            .child(self.details(cx))
            // During a drag the mouse is followed in the whole window.
            .child(
                canvas(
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
                )
                .absolute()
                .size_0(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_colour_and_values_read_well() {
        for def in LIBRARY {
            assert_ne!(kind_color(def.kind), 0, "{}", def.op);
        }
        assert_eq!(value_text(&[0.5]), "0.500");
        assert_eq!(value_text(&[1.0, 0.5, 0.0]), "1.00 0.50 0.00");
        assert_eq!(value_text(&[]), "");
    }
}
