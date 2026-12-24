//! The node editor of a material or a material function: canvas in the
//! centre, preview and details on the left, parameters / node library /
//! problems on the right. It lives inside a tab of the Asset Editor.
//!
//! Mouse on the canvas:
//! - left on a node: selects (Ctrl/Shift adds) and drags;
//! - left on a pin: pulls a wire; released on a pin it connects it,
//!   released on empty space it opens the search for compatible nodes (from
//!   an unconnected input, Promote to Parameter comes first, as in Unreal);
//! - a placement key held and left on empty space: places its node there
//!   (S a Scalar Parameter, M a Multiply…: see [`super::placement`]);
//! - left on empty space: selection rectangle;
//! - right or middle: pans the view; right without dragging: on a node or an
//!   input pin its context menu (Convert to Parameter, Promote to
//!   Parameter…), elsewhere the node search;
//! - while nodes, a wire or a selection rectangle are dragged: right or middle
//!   pans the view and the drag goes on, and the pointer near an edge of the
//!   canvas scrolls the view that way (as in Unreal);
//!   wheel: zoom on the cursor;
//! - Alt+click on a pin or a wire: disconnects it; double click on a wire: reroute.
//!
//! A texture dropped from the Content Browser becomes a Texture Sample where
//! it lands, a material function a call to it.

use gpui_component::scroll::ScrollableElement as _;
use super::document::Document;
use super::fields::{self, FieldEdit, FieldHost, Fields};
use super::layout::{self, Hit};
use super::picker::{ColorPicker, PickerEvent};
use crate::settings::Settings;
use super::preview::{self, Preview, PreviewHost, PreviewSource};
use crate::actions;
use crate::panels::content_browser::DraggedAsset;
use crate::i18n::{tr, tr_dyn, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, DispatchPhase, Entity, FocusHandle, Focusable, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Render, ScrollEvent, SharedString, Subscription, Window, canvas, div, point, prelude::*, px, rgb,
};
use gpui_component::input::{InputEvent, InputState};
use oxide_protocol::material as protocol;
use oxide_render::material_graph::core::codegen::Severity;
use oxide_render::material_graph::core::nodes::{self, NodeDef, PropKind};
use oxide_render::material_graph::core::{BlendMode, GraphKind, MaterialGraph, NodeId, PinRef, PinType, ShadingModel, Value, WeatherResponse};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const MIN_ZOOM: f32 = 0.15;
pub const MAX_ZOOM: f32 = 2.5;
/// Grid step the nodes snap to (Ctrl turns it off).
pub const SNAP: f32 = 10.;
/// Pixels of movement before a right click becomes a pan of the view.
const PAN_THRESHOLD: f32 = 4.;
/// Pixels from an edge of the canvas within which a drag scrolls the view.
const EDGE_PAN_MARGIN: f32 = 36.;
/// How fast a drag scrolls the view with the pointer on an edge, pixels per second.
const EDGE_PAN_SPEED: f32 = 900.;

/// How fast a drag with the pointer at `mouse` scrolls the view, added to `pan`
/// (pixels per second): nothing inside the canvas, faster the closer the pointer
/// is to an edge, and up to one and a half times [`EDGE_PAN_SPEED`] past it.
pub(super) fn edge_pan_velocity(bounds: Bounds<Pixels>, mouse: Point<Pixels>) -> [f32; 2] {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if width <= EDGE_PAN_MARGIN * 3. || height <= EDGE_PAN_MARGIN * 3. {
        return [0., 0.];
    }
    // Towards the left or top edge the graph moves right or down (pan grows).
    let axis = |at: f32, size: f32| {
        let depth = if at < EDGE_PAN_MARGIN {
            EDGE_PAN_MARGIN - at
        } else if at > size - EDGE_PAN_MARGIN {
            size - EDGE_PAN_MARGIN - at
        } else {
            0.
        };
        (depth / EDGE_PAN_MARGIN).clamp(-1.5, 1.5) * EDGE_PAN_SPEED
    };
    [axis(f32::from(mouse.x - bounds.origin.x), width), axis(f32::from(mouse.y - bounds.origin.y), height)]
}
/// At most this many node thumbnails (like the game).
const MAX_THUMBNAILS: usize = 64;

/// What a field of the side panels writes to.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Component `index` of property `name` of the node.
    Prop { node: NodeId, name: String, index: usize },
    /// Component `index` of the value of the unconnected input pin.
    Input { node: NodeId, pin: String, index: usize },
    Note(NodeId),
    CommentTitle(NodeId),
    /// The position (0..1) of stop `index` of a Smooth Ramp.
    RampPosition { node: NodeId, index: usize },
    /// The colour of stop `index` of a Smooth Ramp.
    RampColor { node: NodeId, index: usize },
    MaskThreshold,
    MaxWpoDisplacement,
    DisplacementMagnitude,
    DisplacementCenter,
    TessellationEdge,
    Description,
    PaletteSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideTab {
    Parameters,
    Palette,
    Problems,
}

pub(super) enum Drag {
    Pan { start_mouse: Point<Pixels>, start_pan: [f32; 2], moved: bool, button: MouseButton },
    Nodes { start: layout::Point, origins: BTreeMap<NodeId, layout::Point>, moved: bool },
    /// A wire pulled from `from` (an output if `output`), with the free end at `mouse`.
    Wire { from: PinRef, output: bool, mouse: layout::Point },
    Select { start: layout::Point, current: layout::Point, add: bool },
    ResizeComment { id: NodeId, start: layout::Point, size: layout::Point },
    Orbit { last: Point<Pixels> },
    /// A stop of a Smooth Ramp dragged along its gradient in Details.
    RampStop { node: NodeId, index: usize },
}

/// What the context menu of the canvas was opened on.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ContextTarget {
    Node(NodeId),
    /// An input pin.
    Pin { node: NodeId, pin: String },
}

/// The node search open on the canvas.
pub(super) struct NodeMenu {
    /// Where it sits, in pixels from the corner of the canvas.
    pub at: Point<Pixels>,
    /// Where the node is born, in the graph.
    pub graph: layout::Point,
    /// The pin the wire was pulled from: it filters the nodes and gets connected.
    pub wire: Option<(PinRef, bool)>,
    pub search: Entity<InputState>,
    pub query: String,
    pub selected: usize,
    _subscription: Subscription,
}

/// An entry of the node search.
#[derive(Clone)]
pub(super) enum MenuEntry {
    Node { def: &'static NodeDef, pin: Option<String> },
    Function { path: String, description: String },
    Comment,
    /// The wire comes from this unconnected input: a parameter with its value.
    Promote { node: NodeId, pin: String },
}

impl MenuEntry {
    pub fn title(&self) -> String {
        match self {
            Self::Node { def, .. } => def.title.to_owned(),
            Self::Function { path, .. } => crate::project::file_name(path).trim_end_matches(".oxmatfn").to_owned(),
            Self::Comment => "Comment".to_owned(),
            Self::Promote { .. } => "Promote to Parameter".to_owned(),
        }
    }

    pub fn category(&self) -> &str {
        match self {
            Self::Node { def, .. } => def.category,
            Self::Function { .. } => "Functions",
            Self::Comment => "Utility",
            Self::Promote { .. } => "Parameters",
        }
    }

    /// The placement shortcut of the node, for the lists ("S + Click").
    pub fn shortcut(&self) -> Option<String> {
        match self {
            Self::Node { def, .. } => super::placement::hint(def.kind),
            _ => None,
        }
    }

    pub fn icon(&self) -> Option<&'static str> {
        match self {
            Self::Node { def, .. } => super::canvas::node_icon(def.kind),
            Self::Function { .. } => Some("material-function"),
            Self::Promote { .. } => Some("promote-parameter"),
            Self::Comment => None,
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Node { def, .. } => def.description.to_owned(),
            Self::Function { path, description } => {
                if description.is_empty() {
                    path.clone()
                } else {
                    description.clone()
                }
            }
            Self::Comment => "A titled box that groups the nodes inside it.".to_owned(),
            Self::Promote { .. } => "A parameter with the pin's value, wired to it: instances can override it and the game can change it.".to_owned(),
        }
    }

    fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let haystack = match self {
            Self::Node { def, .. } => format!("{} {} {} {}", def.title, def.kind, def.category, def.keywords),
            Self::Function { path, description } => format!("{path} {description} function"),
            Self::Comment => "comment group box".to_owned(),
            Self::Promote { .. } => "promote to parameter expose".to_owned(),
        }
        .to_lowercase();
        query.to_lowercase().split_whitespace().all(|word| haystack.contains(word))
    }
}

pub struct MaterialEditor {
    pub(super) focus: FocusHandle,
    pub doc: Document,
    /// Screen = graph × zoom + pan (from the corner of the canvas).
    pub(super) pan: [f32; 2],
    pub(super) zoom: f32,
    pub(super) canvas: Rc<Cell<Bounds<Pixels>>>,
    pub(super) drag: Option<Drag>,
    /// Right or middle held during another drag: the button, where it was
    /// pressed and the pan then. The view follows it and the drag goes on.
    held_pan: Option<(MouseButton, Point<Pixels>, [f32; 2])>,
    /// Where the pointer is during a drag, with its modifiers: the view scrolls
    /// near the edges also while the mouse stands still.
    pointer: Option<(Point<Pixels>, gpui::Modifiers)>,
    /// The view is scrolling by itself towards an edge.
    edge_pan: bool,
    pub(super) menu: Option<NodeMenu>,
    /// The open context menu, where it sits in the window.
    context: Option<(Point<Pixels>, ContextTarget)>,
    /// The open colour picker and where it sits in the window.
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
    /// The version of the graph the preview knows.
    previewed: u64,
    /// The pressed swatch: if the node is not dragged, the picker opens.
    pressed_swatch: Option<NodeId>,
    fields: Fields<Target>,
    side_tab: SideTab,
    palette_query: String,
    pub(crate) preview: Preview,
    /// Edits go straight to the scene meshes that use the material.
    live: bool,
    /// The graph the game has in place of the file (RON).
    live_sent: Option<String>,
    live_pending: bool,
    toast: Option<(SharedString, bool, Instant)>,
    /// The view must be framed on the graph at the first draw.
    needs_frame: bool,
    /// The last mouse point on the canvas, in the graph (where pasting goes).
    pub(super) cursor: layout::Point,
    ron: (u64, String),
    window: Option<gpui::WindowId>,
    /// The selected stop of a Smooth Ramp in Details.
    pub(super) ramp_selected: Option<(NodeId, usize)>,
    /// Where the gradient of the ramp is in the window (for clicks and drags).
    pub(super) ramp_bar: Rc<Cell<Bounds<Pixels>>>,
    _observers: Vec<Subscription>,
}

impl MaterialEditor {
    pub fn new(doc: Document, cx: &mut Context<Self>) -> Self {
        let project = ProjectState::global(cx);
        let session = Session::global(cx);
        let observers = vec![
            // A reimport may have changed the functions called by the graph.
            cx.observe(&project, |this, _, cx| {
                this.doc.follow_file();
                this.doc.reload_functions();
                cx.notify();
            }),
            // The game restarted: the live version must be sent again.
            cx.observe(&session, |this, session, cx| {
                if session.read(cx).client().is_none() {
                    this.live_sent = None;
                } else {
                    this.push_live(cx);
                }
            }),
            // Every edit reaches the game, also with the document behind the
            // level (an edit from the control API, the last one before
            // changing tab): the game draws this graph and not the file.
            cx.observe_self(|this, cx| {
                super::set_dirty(&this.doc.path, this.doc.is_dirty(), cx);
                this.push_live(cx);
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            doc,
            pan: [0., 0.],
            zoom: 1.,
            canvas: Rc::new(Cell::new(Bounds::default())),
            drag: None,
            held_pan: None,
            pointer: None,
            edge_pan: false,
            menu: None,
            context: None,
            picker: None,
            previewed: 0,
            pressed_swatch: None,
            fields: Fields::default(),
            side_tab: SideTab::Parameters,
            palette_query: String::new(),
            preview: Preview::default(),
            live: true,
            live_sent: None,
            live_pending: false,
            toast: None,
            needs_frame: true,
            cursor: [0., 0.],
            ron: (u64::MAX, String::new()),
            window: None,
            ramp_selected: None,
            ramp_bar: Rc::new(Cell::new(Bounds::default())),
            _observers: observers,
        }
    }

    pub fn is_function(&self) -> bool {
        self.doc.graph.kind == GraphKind::Function
    }

    pub(super) fn toast(&mut self, text: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.toast = Some((text.into(), error, Instant::now()));
        cx.notify();
    }

    /// The RON text of the graph, recomputed only when it changes.
    fn graph_ron(&mut self) -> String {
        if self.ron.0 != self.doc.revision {
            self.ron = (self.doc.revision, self.doc.graph.to_ron());
        }
        self.ron.1.clone()
    }

    // ----- coordinates -----------------------------------------------------

    pub(super) fn to_graph(&self, position: Point<Pixels>) -> layout::Point {
        let origin = self.canvas.get().origin;
        [(f32::from(position.x - origin.x) - self.pan[0]) / self.zoom, (f32::from(position.y - origin.y) - self.pan[1]) / self.zoom]
    }

    pub(super) fn to_screen(&self, p: layout::Point) -> Point<Pixels> {
        point(px(p[0] * self.zoom + self.pan[0]), px(p[1] * self.zoom + self.pan[1]))
    }

    fn view_center(&self) -> layout::Point {
        let size = self.canvas.get().size;
        [(f32::from(size.width) * 0.5 - self.pan[0]) / self.zoom, (f32::from(size.height) * 0.5 - self.pan[1]) / self.zoom]
    }

    /// Frames the given nodes (all of them, if the set is empty).
    pub fn frame(&mut self, selection_only: bool) {
        let size = self.canvas.get().size;
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        if width < 50. || height < 50. {
            return;
        }
        let ids: Vec<NodeId> = if selection_only && !self.doc.selection.is_empty() {
            self.doc.selection.iter().copied().collect()
        } else {
            self.doc.graph.nodes.iter().map(|n| n.id).chain(self.doc.graph.comments.iter().map(|c| c.id)).collect()
        };
        let Some((origin, extent)) = layout::bounds_of(&self.doc.graph, &self.doc.pins, ids.into_iter()) else { return };
        let margin = 60.;
        let fit = ((width - margin * 2.) / extent[0].max(1.)).min((height - margin * 2.) / extent[1].max(1.));
        // The whole graph, but not so far away that the nodes can no longer be
        // read: a big graph opens readable, centred on Material Output.
        let zoom = fit.clamp(if selection_only { MIN_ZOOM } else { 0.5 }, 1.);
        let (origin, extent) = if zoom > fit + 0.001 && !selection_only {
            match self.doc.graph.output_node().map(|node| node.pos) {
                Some(pos) => ([pos[0] - (width / zoom) * 0.7, pos[1] - (height / zoom) * 0.4], [width / zoom, height / zoom]),
                None => (origin, extent),
            }
        } else {
            (origin, extent)
        };
        self.zoom = zoom;
        self.pan = [width * 0.5 - (origin[0] + extent[0] * 0.5) * zoom, height * 0.5 - (origin[1] + extent[1] * 0.5) * zoom];
        self.needs_frame = false;
    }

    /// Brings a node to the centre of the view (from the problems list).
    pub fn reveal(&mut self, node: NodeId, cx: &mut Context<Self>) {
        self.doc.select_only(node);
        self.frame(true);
        self.zoom = self.zoom.max(0.7).min(1.);
        if let Some(position) = self.doc.position_of(node) {
            let size = self.canvas.get().size;
            self.pan = [f32::from(size.width) * 0.5 - (position[0] + 90.) * self.zoom, f32::from(size.height) * 0.5 - (position[1] + 40.) * self.zoom];
        }
        cx.notify();
    }

    // ----- saving and live -------------------------------------------------

    /// Saves the graph to its file. `false` if the write fails.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        match self.doc.save() {
            Ok(()) => {
                super::set_dirty(&self.doc.path, false, cx);
                let errors = self.doc.errors();
                if errors > 0 {
                    self.toast(trf("Saved with {count} error(s): the game shows the error material", &[("count", &errors)]), true, cx);
                } else {
                    self.toast(tr("Saved"), false, cx);
                }
                // The project watcher reimports the file and the game reloads it.
                let path = self.doc.path.clone();
                ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
                true
            }
            Err(error) => {
                self.toast(trf("Cannot save: {error}", &[("error", &error)]), true, cx);
                false
            }
        }
    }

    /// Goes back to the file as of the last save (can be undone).
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.doc.revert();
        self.toast(tr("Reverted to the saved file"), false, cx);
    }

    /// Sends the game the graph as it is now, in place of the file (if "Live" is on).
    fn push_live(&mut self, cx: &mut Context<Self>) {
        if self.live_pending {
            return;
        }
        let wanted = self.live.then(|| self.graph_ron());
        if self.live_sent == wanted {
            return;
        }
        // A graph with errors is not sent: the scene keeps the last good version.
        if self.live && self.doc.errors() > 0 {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let request = protocol::SetLive { path: self.doc.path.clone(), graph: wanted.clone(), instance: None };
        self.live_pending = true;
        cx.spawn(async move |this, cx| {
            // One send at a time: edits that arrive meanwhile go out together afterwards.
            let result = cx
                .background_executor()
                .spawn(async move { client.call(protocol::methods::SET_LIVE, Some(serde_json::to_value(&request)?)).map(|_| ()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.live_pending = false;
                // After an error it is tried again at the next news from the game.
                if result.is_ok() {
                    this.live_sent = wanted;
                    // The graph may have changed again in the meantime.
                    this.push_live(cx);
                }
            });
        })
        .detach();
    }

    /// The tab is closed: the game goes back to the file.
    pub fn release_live(&mut self, cx: &mut App) {
        if self.live_sent.take().is_none() {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let request = protocol::SetLive { path: self.doc.path.clone(), graph: None, instance: None };
        cx.background_executor()
            .spawn(async move {
                if let Ok(params) = serde_json::to_value(&request) {
                    let _ = client.call(protocol::methods::SET_LIVE, Some(params));
                }
            })
            .detach();
    }

    /// Assigns the material to the entities selected in the scene.
    fn apply_to_selection(&mut self, cx: &mut Context<Self>) {
        let selection = Session::global(cx).read(cx).selection.clone();
        if selection.is_empty() {
            self.toast(tr("Select a mesh in the level first"), true, cx);
            return;
        }
        let path = self.doc.path.clone();
        Session::global(cx).update(cx, |session, cx| {
            for entity in selection {
                session.assign_material(entity, path.clone(), cx);
            }
        });
    }

    // ----- commands --------------------------------------------------------

    fn undo(&mut self, cx: &mut Context<Self>) {
        match self.doc.undo() {
            Some(label) => self.toast(trf("Undo: {label}", &[("label", &tr_dyn(&label))]), false, cx),
            None => cx.notify(),
        }
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        match self.doc.redo() {
            Some(label) => self.toast(trf("Redo: {label}", &[("label", &tr_dyn(&label))]), false, cx),
            None => cx.notify(),
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.doc.copy_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
        let at = self.cursor;
        if self.doc.paste_text(&text, Some(at)) == 0 {
            self.toast(tr("Nothing to paste: the clipboard has no nodes"), true, cx);
        }
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let had_output = self.doc.selection.iter().any(|id| self.doc.graph.node(*id).is_some_and(|n| n.kind == nodes::MATERIAL_OUTPUT));
        let removed = self.doc.delete_selection();
        if removed == 0 && had_output {
            self.toast(tr("Material Output cannot be deleted"), true, cx);
        }
        cx.notify();
    }

    /// Node Preview applies to all nodes of all graphs, and is remembered.
    fn toggle_node_previews(&mut self, cx: &mut Context<Self>) {
        crate::settings::update(cx, |settings| settings.material_node_previews ^= true);
        cx.notify();
    }

    // ----- node search -----------------------------------------------------

    /// The material functions of the project (not the open one: it would call itself).
    fn project_functions(&self, cx: &App) -> Vec<(String, String)> {
        let state = ProjectState::global(cx).read(cx);
        let Some(open) = state.current.as_ref() else { return Vec::new() };
        let content = open.content_dir();
        open.db
            .assets
            .values()
            .filter(|record| record.kind == oxide_project::AssetKind::MaterialFunction && record.path != self.doc.path)
            .map(|record| {
                let description = std::fs::read_to_string(content.join(&record.path))
                    .ok()
                    .and_then(|text| MaterialGraph::from_ron(&text).ok())
                    .map(|graph| graph.description)
                    .unwrap_or_default();
                (record.path.clone(), description)
            })
            .collect()
    }

    /// The search entries: filtered by text and, with a wire in hand, by type.
    pub(super) fn menu_entries(&self, query: &str, wire: Option<&(PinRef, bool)>, cx: &App) -> Vec<MenuEntry> {
        let mut entries: Vec<MenuEntry> = match wire {
            Some((pin, output)) => self.doc.compatible_nodes(pin, *output).into_iter().map(|(def, pin)| MenuEntry::Node { def, pin: Some(pin) }).collect(),
            None => {
                let function_graph = self.is_function();
                let mut entries: Vec<MenuEntry> = nodes::all()
                    .iter()
                    .filter(|def| def.kind != nodes::FUNCTION_CALL && def.kind != nodes::MATERIAL_OUTPUT)
                    // Function inputs and outputs only in functions.
                    .filter(|def| !def.hidden || (function_graph && def.kind != nodes::MATERIAL_OUTPUT))
                    .map(|def| MenuEntry::Node { def, pin: None })
                    .collect();
                entries.push(MenuEntry::Comment);
                entries
            }
        };
        if wire.is_none() || wire.is_some_and(|(_, output)| !output) {
            entries.extend(self.project_functions(cx).into_iter().map(|(path, description)| MenuEntry::Function { path, description }));
        }
        // From an unconnected input with a value: Promote to Parameter first, as in Unreal.
        if let Some((pin, false)) = wire {
            let mut probe = self.doc.graph.clone();
            if super::promote::promote_input(&mut probe, pin.node, &pin.pin, None).is_ok() {
                entries.insert(0, MenuEntry::Promote { node: pin.node, pin: pin.pin.clone() });
            }
        }
        entries.retain(|entry| entry.matches(query));
        // With a search: titles that start with the text come first.
        if !query.is_empty() {
            let query = query.to_lowercase();
            entries.sort_by_key(|entry| !entry.title().to_lowercase().starts_with(&query));
        }
        entries
    }

    pub(super) fn open_menu(&mut self, at: Point<Pixels>, wire: Option<(PinRef, bool)>, window: &mut Window, cx: &mut Context<Self>) {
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
            InputEvent::PressEnter { .. } => this.confirm_menu(window, cx),
            _ => {}
        });
        let origin = self.canvas.get().origin;
        let graph = self.to_graph(point(origin.x + at.x, origin.y + at.y));
        search.update(cx, |input, cx| input.focus(window, cx));
        self.menu = Some(NodeMenu { at, graph, wire, search, query: String::new(), selected: 0, _subscription: subscription });
        cx.notify();
    }

    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_ref() else { return };
        let entries = self.menu_entries(&menu.query, menu.wire.as_ref(), cx);
        if let Some(entry) = entries.get(menu.selected.min(entries.len().saturating_sub(1))).cloned() {
            self.pick_menu_entry(entry, window, cx);
        }
    }

    fn move_menu_selection(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.as_ref() else { return };
        let count = self.menu_entries(&menu.query, menu.wire.as_ref(), cx).len();
        if let Some(menu) = self.menu.as_mut()
            && count > 0
        {
            menu.selected = (menu.selected as i32 + delta).rem_euclid(count as i32) as usize;
            cx.notify();
        }
    }

    pub(super) fn pick_menu_entry(&mut self, entry: MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        self.focus.focus(window, cx);
        let at = menu.graph;
        let (node, pin) = match &entry {
            MenuEntry::Comment => {
                self.doc.add_comment(at);
                cx.notify();
                return;
            }
            MenuEntry::Promote { node, pin } => {
                // Born where the wire was dropped, already wired.
                let result = self.doc.promote_input_at(*node, pin, Some(at));
                self.after_parameter_change(&result, cx);
                return;
            }
            MenuEntry::Node { def, pin } => (self.doc.add_node(def.kind, at), pin.clone()),
            MenuEntry::Function { path, .. } => {
                let node = self.doc.add_function_call(path, at);
                // With a wire in hand it connects to the first output of the function.
                let pin = self.doc.pins.get(&node).and_then(|pins| pins.outputs.first()).map(|(name, _, _)| name.clone());
                (node, pin)
            }
        };
        if let (Some((wire, output)), Some(pin)) = (menu.wire, pin) {
            let result = if output { self.doc.connect(wire, PinRef::new(node, &pin)) } else { self.doc.connect(PinRef::new(node, &pin), wire) };
            if let Err(problem) = result {
                self.toast(tr_dyn(&problem), true, cx);
            }
            // The node is born with the connected pin under the cursor.
            if let Some(position) = self.doc.graph.node(node).and_then(|n| layout::pin_position(n, self.doc.pins.get(&node)?, &pin, !output)) {
                let node_pos = self.doc.position_of(node).unwrap_or(at);
                let offset = [at[0] - position[0], at[1] - position[1]];
                self.doc.edit_live(|graph| {
                    if let Some(node) = graph.node_mut(node) {
                        node.pos = [node_pos[0] + offset[0], node_pos[1] + offset[1]];
                    }
                });
            }
        }
        cx.notify();
    }

    /// A node from the library on the right: born at the centre of the view.
    fn add_from_palette(&mut self, entry: MenuEntry, cx: &mut Context<Self>) {
        let center = self.view_center();
        let at = [(center[0] - 90.).round(), (center[1] - 40.).round()];
        match entry {
            MenuEntry::Comment => {
                self.doc.add_comment(at);
            }
            MenuEntry::Node { def, .. } => {
                self.doc.add_node(def.kind, at);
            }
            MenuEntry::Function { path, .. } => {
                self.doc.add_function_call(&path, at);
            }
            MenuEntry::Promote { node, pin } => {
                let result = self.doc.promote_input_at(node, &pin, None);
                self.after_parameter_change(&result, cx);
            }
        }
        cx.notify();
    }

    /// A placement shortcut: the node of `kind` with its header under `at`
    /// (graph units), selected. As holding its key and clicking.
    pub fn place_node(&mut self, kind: &str, at: layout::Point, cx: &mut Context<Self>) -> NodeId {
        let pos = [((at[0] - 24.) / SNAP).round() * SNAP, ((at[1] - 12.) / SNAP).round() * SNAP];
        let node = self.doc.add_node(kind, pos);
        cx.notify();
        node
    }

    // ----- mouse on the canvas ---------------------------------------------

    fn canvas_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.menu.is_some() {
            self.close_menu(window, cx);
        }
        let p = self.to_graph(event.position);
        self.cursor = p;
        if matches!(event.button, MouseButton::Right | MouseButton::Middle) {
            // During a drag of nodes, a wire or a rectangle the view pans and the drag goes on.
            if matches!(self.drag, Some(Drag::Nodes { .. } | Drag::Wire { .. } | Drag::Select { .. } | Drag::ResizeComment { .. })) {
                self.held_pan = Some((event.button, event.position, self.pan));
                return;
            }
            self.drag = Some(Drag::Pan { start_mouse: event.position, start_pan: self.pan, moved: false, button: event.button });
            cx.notify();
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let additive = event.modifiers.control || event.modifiers.shift;
        self.pressed_swatch = None;
        let hit = layout::hit_test(&self.doc.graph, &self.doc.pins, p);
        if let Hit::Swatch(id) = hit
            && !additive
        {
            self.pressed_swatch = Some(id);
        }
        match hit {
            Hit::Pin { node, pin, output } => {
                if event.modifiers.alt {
                    self.doc.disconnect_pin(node, &pin, output);
                } else if !output && let Some(source) = self.doc.graph.source_of(node, &pin).cloned() {
                    // An already connected input: the wire is detached and carried elsewhere.
                    self.doc.checkpoint("Move Link");
                    self.doc.edit_live(|graph| graph.disconnect_input(&PinRef::new(node, &pin)));
                    self.drag = Some(Drag::Wire { from: source, output: true, mouse: p });
                } else {
                    self.drag = Some(Drag::Wire { from: PinRef::new(node, &pin), output, mouse: p });
                }
            }
            Hit::Node(id) | Hit::Swatch(id) | Hit::CommentTitle(id) => {
                if additive {
                    self.doc.toggle_selected(id);
                } else if !self.doc.selection.contains(&id) {
                    self.doc.select_only(id);
                }
                if event.click_count >= 2 {
                    self.double_click(id, cx);
                } else if self.doc.selection.contains(&id) {
                    let origins = self.doc.drag_set().into_iter().filter_map(|id| self.doc.position_of(id).map(|pos| (id, pos))).collect();
                    self.doc.checkpoint("Move");
                    self.drag = Some(Drag::Nodes { start: p, origins, moved: false });
                }
            }
            Hit::CommentResize(id) => {
                if let Some(comment) = self.doc.graph.comments.iter().find(|c| c.id == id) {
                    let size = comment.size;
                    self.doc.select_only(id);
                    self.doc.checkpoint("Resize Comment");
                    self.drag = Some(Drag::ResizeComment { id, start: p, size });
                }
            }
            Hit::Link(index) => {
                if event.modifiers.alt {
                    self.doc.remove_link(index);
                } else if event.click_count >= 2 {
                    self.doc.insert_reroute(index, p);
                }
            }
            Hit::Empty => {
                // A placement key held (S, V, M, A…): its node, where the click is.
                if let Some(kind) = super::placement::held().filter(|_| !event.modifiers.control && !event.modifiers.alt && !event.modifiers.shift) {
                    self.place_node(kind, p, cx);
                    return;
                }
                if !additive {
                    self.doc.selection.clear();
                }
                self.drag = Some(Drag::Select { start: p, current: p, add: additive });
            }
        }
        cx.notify();
    }

    fn double_click(&mut self, id: NodeId, cx: &mut Context<Self>) {
        // Double click on a function call: opens the function.
        let function = self.doc.graph.node(id).filter(|node| node.kind == nodes::FUNCTION_CALL).and_then(|node| node.prop_text("function")).map(str::to_owned);
        if let Some(path) = function.filter(|path| !path.trim().is_empty()) {
            cx.defer(move |cx| {
                crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| {
                    workspace.open_asset_document(path, cx);
                })
            });
        }
    }

    pub(super) fn drag_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        self.pointer = Some((event.position, event.modifiers));
        if let Some((_, start_mouse, start_pan)) = self.held_pan {
            self.pan = [start_pan[0] + f32::from(event.position.x - start_mouse.x), start_pan[1] + f32::from(event.position.y - start_mouse.y)];
        }
        self.follow_pointer(event.position, event.modifiers, cx);
        self.start_edge_pan(cx);
    }

    /// Whether the view should scroll by itself: a drag that wants it, the
    /// pointer near an edge and no button panning the view by hand.
    fn edge_pan_wanted(&self) -> bool {
        self.held_pan.is_none()
            && matches!(self.drag, Some(Drag::Nodes { .. } | Drag::Wire { .. } | Drag::Select { .. }))
            && self.pointer.is_some_and(|(position, _)| edge_pan_velocity(self.canvas.get(), position) != [0., 0.])
    }

    /// Starts scrolling the view towards the edge the pointer is on, once.
    fn start_edge_pan(&mut self, cx: &mut Context<Self>) {
        if self.edge_pan || !self.edge_pan_wanted() {
            return;
        }
        self.edge_pan = true;
        cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let dt = last.elapsed().as_secs_f32().min(0.05);
                last = Instant::now();
                if !this.update(cx, |this, cx| this.edge_pan_step(dt, cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// One step of the scroll at the edge: the view moves, and what is dragged
    /// stays under the pointer. False when the scroll is over.
    fn edge_pan_step(&mut self, dt: f32, cx: &mut Context<Self>) -> bool {
        let Some((position, modifiers)) = self.pointer.filter(|_| self.edge_pan_wanted()) else {
            self.edge_pan = false;
            return false;
        };
        let velocity = edge_pan_velocity(self.canvas.get(), position);
        self.pan = [self.pan[0] + velocity[0] * dt, self.pan[1] + velocity[1] * dt];
        self.follow_pointer(position, modifiers, cx);
        true
    }

    /// The drag in progress follows the pointer at `position`.
    fn follow_pointer(&mut self, position: Point<Pixels>, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        let p = self.to_graph(position);
        self.cursor = p;
        let zoom = self.zoom;
        let Some(drag) = self.drag.as_mut() else { return };
        match drag {
            Drag::Pan { start_mouse, start_pan, moved, .. } => {
                let (dx, dy) = (f32::from(position.x - start_mouse.x), f32::from(position.y - start_mouse.y));
                if !*moved && dx.abs().max(dy.abs()) < PAN_THRESHOLD {
                    return;
                }
                *moved = true;
                self.pan = [start_pan[0] + dx, start_pan[1] + dy];
            }
            Drag::Nodes { start, origins, moved } => {
                let delta = [p[0] - start[0], p[1] - start[1]];
                if !*moved && (delta[0].abs().max(delta[1].abs())) * zoom < 2. {
                    return;
                }
                *moved = true;
                let origins = origins.clone();
                let snap = (!modifiers.control).then_some(SNAP);
                self.doc.move_to(&origins, delta, snap);
            }
            Drag::Wire { mouse, .. } => *mouse = p,
            Drag::Select { start, current, add } => {
                *current = p;
                let (start, add) = (*start, *add);
                self.doc.select_rect(start, p, add);
            }
            Drag::ResizeComment { id, start, size } => {
                let (id, wanted) = (*id, [(size[0] + p[0] - start[0]).max(120.), (size[1] + p[1] - start[1]).max(60.)]);
                self.doc.edit_live(|graph| {
                    if let Some(comment) = graph.comments.iter_mut().find(|c| c.id == id) {
                        comment.size = [(wanted[0] / SNAP).round() * SNAP, (wanted[1] / SNAP).round() * SNAP];
                    }
                });
            }
            Drag::Orbit { last } => {
                let (dx, dy) = (f32::from(position.x - last.x), f32::from(position.y - last.y));
                *last = position;
                self.preview.orbit(dx, dy);
            }
            Drag::RampStop { node, index } => {
                let (node, index) = (*node, *index);
                let position = self.ramp_fraction(position.x);
                self.doc.edit_live(|graph| {
                    super::ramp::edit_stops(graph, node, |stops| {
                        if let Some(stop) = stops.get_mut(index) {
                            stop.position = position;
                        }
                    })
                });
            }
        }
        cx.notify();
    }

    pub(super) fn drag_end(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The button that panned during the drag: the drag goes on.
        if let Some((button, ..)) = self.held_pan
            && button == event.button
        {
            self.held_pan = None;
            if let Some((position, modifiers)) = self.pointer {
                self.follow_pointer(position, modifiers, cx);
            }
            self.start_edge_pan(cx);
            return;
        }
        let Some(drag) = self.drag.take() else { return };
        self.held_pan = None;
        self.pointer = None;
        match drag {
            Drag::Pan { moved, button, start_mouse, .. } => {
                if button != event.button {
                    self.drag = Some(Drag::Pan { start_mouse, start_pan: self.pan, moved, button });
                    return;
                }
                // Right without dragging: the context menu of a node or a
                // pin, elsewhere the node search.
                if !moved && button == MouseButton::Right {
                    let target = match layout::hit_test(&self.doc.graph, &self.doc.pins, self.to_graph(event.position)) {
                        Hit::Node(node) | Hit::Swatch(node) => Some(ContextTarget::Node(node)),
                        Hit::Pin { node, pin, output: false } => Some(ContextTarget::Pin { node, pin }),
                        _ => None,
                    };
                    match target {
                        Some(target) => self.open_context(event.position, target, cx),
                        None => {
                            let origin = self.canvas.get().origin;
                            self.open_menu(point(event.position.x - origin.x, event.position.y - origin.y), None, window, cx);
                        }
                    }
                }
            }
            Drag::Nodes { .. } | Drag::ResizeComment { .. } => {
                if event.button != MouseButton::Left {
                    self.drag = Some(drag);
                    return;
                }
                let still = matches!(drag, Drag::Nodes { moved: false, .. });
                if let Some(node) = self.pressed_swatch.take().filter(|_| still) {
                    self.open_node_picker(node, event.position, window, cx);
                }
                self.doc.discard_checkpoint_if_unchanged();
                // Only now pins and validation (a move does not change them, but saving does).
                self.doc.edit_live(|_| {});
            }
            Drag::Wire { from, output, .. } => {
                if event.button != MouseButton::Left {
                    self.drag = Some(Drag::Wire { from, output, mouse: self.to_graph(event.position) });
                    return;
                }
                let p = self.to_graph(event.position);
                match layout::hit_test(&self.doc.graph, &self.doc.pins, p) {
                    Hit::Pin { node, pin, output: target_output } if target_output != output => {
                        let target = PinRef::new(node, &pin);
                        let result = if output { self.doc.connect(from, target) } else { self.doc.connect(target, from) };
                        if let Err(problem) = result {
                            self.toast(tr_dyn(&problem), true, cx);
                        }
                        self.doc.discard_checkpoint_if_unchanged();
                    }
                    Hit::Empty | Hit::Link(_) | Hit::CommentTitle(_) | Hit::CommentResize(_) => {
                        // On empty space: the search for nodes compatible with the wire.
                        let origin = self.canvas.get().origin;
                        self.open_menu(point(event.position.x - origin.x, event.position.y - origin.y), Some((from, output)), window, cx);
                    }
                    _ => {}
                }
            }
            Drag::RampStop { .. } => {
                if event.button != MouseButton::Left {
                    self.drag = Some(drag);
                    return;
                }
                self.doc.discard_checkpoint_if_unchanged();
            }
            Drag::Select { .. } | Drag::Orbit { .. } => {}
        }
        cx.notify();
    }

    fn canvas_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
        if delta == 0. {
            return;
        }
        let before = self.to_graph(event.position);
        self.zoom = (self.zoom * 1.0015f32.powf(delta * 3.)).clamp(MIN_ZOOM, MAX_ZOOM);
        // The point under the cursor stays where it is.
        let origin = self.canvas.get().origin;
        self.pan = [f32::from(event.position.x - origin.x) - before[0] * self.zoom, f32::from(event.position.y - origin.y) - before[1] * self.zoom];
        cx.notify();
    }

    // ----- parameters and the context menu ---------------------------------

    fn open_context(&mut self, at: Point<Pixels>, target: ContextTarget, cx: &mut Context<Self>) {
        if let ContextTarget::Node(node) = &target
            && !self.doc.selection.contains(node)
        {
            self.doc.select_only(*node);
        }
        self.context = Some((at, target));
        cx.notify();
    }

    /// "Convert to Parameter" / "Convert to Texture Parameter" on a node.
    pub fn convert_to_parameter(&mut self, node: NodeId, cx: &mut Context<Self>) -> Result<NodeId, String> {
        let result = self.doc.convert_to_parameter(node);
        self.after_parameter_change(&result, cx);
        result
    }

    pub fn convert_to_constant(&mut self, node: NodeId, cx: &mut Context<Self>) -> Result<(), String> {
        let result = self.doc.convert_to_constant(node);
        self.after_parameter_change(&result, cx);
        result
    }

    pub fn promote_input(&mut self, node: NodeId, pin: &str, at: Option<layout::Point>, cx: &mut Context<Self>) -> Result<NodeId, String> {
        let result = self.doc.promote_input_at(node, pin, at);
        self.after_parameter_change(&result, cx);
        result
    }

    fn after_parameter_change<T>(&mut self, result: &Result<T, String>, cx: &mut Context<Self>) {
        match result {
            // The new parameter is in the Parameters tab.
            Ok(_) => self.side_tab = SideTab::Parameters,
            Err(problem) => self.toast(tr_dyn(problem), true, cx),
        }
        cx.notify();
    }

    fn render_context(&mut self, at: Point<Pixels>, target: ContextTarget, cx: &mut Context<Self>) -> AnyElement {
        type Run = Rc<dyn Fn(&mut MaterialEditor, &mut Context<MaterialEditor>)>;
        // (icon, label, enabled, action, hint); `None` is a separator.
        let mut items: Vec<Option<(&'static str, SharedString, bool, Run, Option<SharedString>)>> = Vec::new();
        match &target {
            ContextTarget::Node(node) => {
                let node = *node;
                match super::promote::conversion_of(&self.doc.graph, node) {
                    Some(super::promote::NodeConversion::ToParameter) => items.push(Some((
                        "promote-parameter",
                        tr("Convert to Parameter"),
                        true,
                        Rc::new(move |this, cx| {
                            let _ = this.convert_to_parameter(node, cx);
                        }),
                        Some(tr("The constant becomes a parameter with the same value: instances can override it and the game can change it.")),
                    ))),
                    Some(super::promote::NodeConversion::TextureToParameter) => items.push(Some((
                        "promote-parameter",
                        tr("Convert to Texture Parameter"),
                        true,
                        Rc::new(move |this, cx| {
                            let _ = this.convert_to_parameter(node, cx);
                        }),
                        Some(tr("The texture moves to a Texture Parameter wired to this node: instances can swap it.")),
                    ))),
                    Some(super::promote::NodeConversion::ToConstant) => items.push(Some((
                        "convert-constant",
                        tr("Convert to Constant"),
                        true,
                        Rc::new(move |this, cx| {
                            let _ = this.convert_to_constant(node, cx);
                        }),
                        Some(tr("The parameter becomes a constant with its default value: instances that override it lose the override.")),
                    ))),
                    None => {}
                }
                if !items.is_empty() {
                    items.push(None);
                }
                items.push(Some(("duplicate", tr("Duplicate"), true, Rc::new(|this, cx| {
                    this.doc.duplicate_selection();
                    cx.notify();
                }), None)));
                let deletable = self.doc.graph.node(node).is_some_and(|n| n.kind != nodes::MATERIAL_OUTPUT);
                items.push(Some(("trash", tr("Delete"), deletable, Rc::new(|this, cx| this.delete(cx)), None)));
            }
            ContextTarget::Pin { node, pin } => {
                let (node, pin) = (*node, pin.clone());
                let connected = self.doc.graph.source_of(node, &pin).is_some();
                let mut probe = self.doc.graph.clone();
                let promotable = super::promote::promote_input(&mut probe, node, &pin, None).is_ok();
                let promote = pin.clone();
                items.push(Some((
                    "promote-parameter",
                    tr("Promote to Parameter"),
                    promotable,
                    Rc::new(move |this, cx| {
                        let _ = this.promote_input(node, &promote, None, cx);
                    }),
                    Some(if connected { tr("The pin is already connected.") } else { tr("A parameter with the pin's value, wired to it.") }),
                )));
                items.push(Some((
                    "trash",
                    tr("Break Link"),
                    connected,
                    Rc::new(move |this, cx| {
                        this.doc.disconnect_pin(node, &pin, false);
                        cx.notify();
                    }),
                    None,
                )));
            }
        }
        let mut list = div()
            .id("mat-context-menu")
            .occlude()
            .min_w(px(210.))
            .py_1()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.context = None;
                cx.notify();
            }));
        for (index, item) in items.into_iter().enumerate() {
            let Some((icon, label, enabled, run, tip)) = item else {
                list = list.child(div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)));
                continue;
            };
            let danger = icon == "trash";
            let color = if !enabled { 0x666666 } else if danger { ui::ERROR } else { ui::TEXT };
            list = list.child(
                div()
                    .id(("mat-context-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .text_color(rgb(color))
                    .when(enabled, |this| this.cursor_pointer().hover(|this| this.bg(rgb(if danger { 0x5a2626 } else { ui::SELECTED })).text_color(rgb(0xffffff))))
                    .child(crate::icons::icon(icon, color, 13.))
                    .child(label)
                    .when_some(tip, |this, tip| this.tooltip(ui::tooltip(tip)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !enabled {
                            return;
                        }
                        this.context = None;
                        run(this, cx);
                        cx.notify();
                    })),
            );
        }
        gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(px(6.)).child(list)).with_priority(2).into_any_element()
    }

    /// An asset dropped on the canvas: a texture becomes a Texture Sample, a
    /// material function a call to it, where it lands.
    pub fn drop_asset(&mut self, path: &str, kind: oxide_project::AssetKind, label: &str, at: layout::Point, cx: &mut Context<Self>) -> Result<NodeId, String> {
        use oxide_project::AssetKind;
        let at = [(at[0] / SNAP).round() * SNAP, (at[1] / SNAP).round() * SNAP];
        let node = match kind {
            AssetKind::Texture | AssetKind::HdrTexture => self.doc.add_texture_sample(path, at),
            AssetKind::MaterialFunction if path != self.doc.path => self.doc.add_function_call(path, at),
            _ => {
                let problem = trf("{name} is not a texture or a material function", &[("name", &label)]);
                crate::toasts::Toast::warning(problem.clone()).show(cx);
                return Err(problem);
            }
        };
        cx.notify();
        Ok(node)
    }

    // ----- colours ---------------------------------------------------------

    /// Opens the colour picker on the value of `target`, next to `at` (in the window).
    pub fn open_picker(&mut self, target: Target, value: &Value, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rgba) = fields::as_rgba(value) else { return };
        let picker = cx.new(|cx| ColorPicker::new(rgba, !matches!(value, Value::Vec3(_)), cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let (like, written) = (value.clone(), target.clone());
        let subscription = cx.subscribe_in(&picker, window, move |this, _, event: &PickerEvent, window, cx| {
            match event {
                // A single undo step for the whole drag.
                PickerEvent::Begin => this.doc.checkpoint("Edit Color"),
                PickerEvent::Change(rgba) => {
                    let value = fields::with_rgba(&like, *rgba);
                    this.doc.edit_live(|graph| match &written {
                        Target::Prop { node, name, .. } => graph.set_prop(*node, name, value),
                        Target::Input { node, pin, .. } => graph.set_input(*node, pin, value),
                        Target::RampColor { node, index } => super::ramp::edit_stops(graph, *node, |stops| {
                            if let Some(stop) = stops.get_mut(*index) {
                                stop.color = *rgba;
                            }
                        }),
                        _ => {}
                    });
                }
                PickerEvent::End => this.doc.discard_checkpoint_if_unchanged(),
                PickerEvent::Close => {
                    this.picker = None;
                    this.focus.focus(window, cx);
                }
            }
            cx.notify();
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }

    /// Opens the picker of the swatch drawn on a node.
    fn open_node_picker(&mut self, node: NodeId, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.doc.graph.node(node) else { return };
        let Some(name) = layout::color_prop(&node.kind) else { return };
        let Some(value) = node.props.get(name).cloned() else { return };
        // Under the swatch, so that it can be seen changing.
        let at = match layout::swatch_rect(node) {
            Some((origin, size)) => {
                let corner = self.to_screen([node.pos[0] + origin[0], node.pos[1] + origin[1] + size[1]]);
                point(corner.x + self.canvas.get().origin.x - px(14.), corner.y + self.canvas.get().origin.y)
            }
            None => at,
        };
        self.open_picker(Target::Prop { node: node.id, name: name.to_owned(), index: 0 }, &value, at, window, cx);
    }

    /// A colour written as 0–255 (255, 0, 0): a row that brings it to the
    /// right scale with one click.
    fn byte_color_hint(&self, node: NodeId, prop: &str, value: &Value, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rgba = fields::as_rgba(value).and_then(fields::from_bytes)?;
        let (prop, like) = (prop.to_owned(), value.clone());
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .mx_2()
                .my_1()
                .px_2()
                .py_1()
                .rounded(px(3.))
                .bg(ui::with_alpha(ui::WARN, 0.12))
                .text_xs()
                .child(div().flex_1().min_w(px(0.)).child(tr("Colors go from 0 to 1. Were these 0–255 values?")))
                .child(ui::tool_button("mat-bytes", tr("Convert"), false, cx.listener(move |this, _, _, cx| {
                    let value = fields::with_rgba(&like, rgba);
                    this.doc.edit("Edit Color", |graph| graph.set_prop(node, &prop, value));
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    // ----- panels ----------------------------------------------------------

    fn toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let dirty = self.doc.is_dirty();
        let errors = self.doc.errors();
        let shader_error = self.preview.status.as_ref().filter(|status| status.state == protocol::MaterialState::Failed && errors == 0).and_then(|status| status.error.clone());
        let button = |id: &'static str, label: SharedString, active: bool, cx: &mut Context<Self>, run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            ui::tool_button(id, label, active, cx.listener(move |this, _, window, cx| run(this, window, cx)))
        };
        let toast = self.toast.as_ref().filter(|(_, _, at)| at.elapsed() < Duration::from_secs(5)).map(|(text, error, _)| (text.clone(), *error));
        if self.toast.is_some() && toast.is_none() {
            self.toast = None;
        } else if toast.is_some() {
            // The message disappears by itself.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py(px(ui::BAR_PADDING_Y))
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            // The name of the editor with its logo, in its violet.
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1p5()
                    .h(px(ui::BAR_HEIGHT))
                    .text_base()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(ui::MATERIA_VIOLET))
                    .child(crate::icons::icon("materia", ui::MATERIA_VIOLET, ui::BAR_ICON + 2.))
                    .child(tr("Materia Editor")),
            )
            .child(ui::bar_separator())
            .child(
                ui::save_button("mat-save", if dirty { tr("● Save") } else { tr("Save") }, dirty, cx.listener(|this, _, _, cx| {
                    this.save(cx);
                }))
                .tooltip(ui::tooltip(SharedString::from(actions::tip(&tr("Save"), "file.save_scene", cx)))),
            )
            .child(button("mat-revert", tr("Revert"), false, cx, |this, _, cx| this.revert(cx)).when(!dirty, |b| b.opacity(0.45)))
            .child(button("mat-undo", tr("↶ Undo"), false, cx, |this, _, cx| this.undo(cx)).when(!self.doc.can_undo(), |b| b.opacity(0.45)))
            .child(button("mat-redo", tr("↷ Redo"), false, cx, |this, _, cx| this.redo(cx)).when(!self.doc.can_redo(), |b| b.opacity(0.45)))
            .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(0x444444)))
            .child(button("mat-add", tr("+ Node"), false, cx, |this, window, cx| {
                let size = this.canvas.get().size;
                this.open_menu(point(size.width * 0.5 - px(150.), px(60.)), None, window, cx);
            }))
            .child(button("mat-comment", tr("▭ Comment"), false, cx, |this, _, cx| {
                let at = this.view_center();
                this.doc.add_comment(at);
                cx.notify();
            }))
            .child(button("mat-frame", tr("⛶ Frame"), false, cx, |this, _, cx| {
                this.frame(true);
                cx.notify();
            }))
            .child(
                ui::icon_button("mat-node-preview", "visualize", Some(tr("Node Preview")), Settings::global(cx).material_node_previews, cx.listener(|this, _, _, cx| this.toggle_node_previews(cx)))
                    .tooltip(ui::tooltip(SharedString::from(actions::tip(&tr("Show a preview inside every node"), "graph.node_preview", cx)))),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(0x444444)))
            .when(!self.is_function(), |bar| {
                bar.child(button("mat-live", tr("Live"), self.live, cx, |this, _, cx| {
                    this.live = !this.live;
                    cx.notify();
                }))
                .child(button("mat-apply", tr("Apply to Selection"), false, cx, |this, _, cx| this.apply_to_selection(cx)))
            })
            .child(div().flex_1())
            .children(toast.map(|(text, error)| div().text_xs().text_color(rgb(if error { ui::ERROR } else { ui::OK })).child(text)))
            .child(
                div()
                    .id("mat-errors")
                    .px_2()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(rgb(if errors > 0 || shader_error.is_some() { ui::ERROR } else { ui::OK }))
                    .child(match (errors, &shader_error) {
                        (0, Some(_)) => tr("✕ shader error").to_string(),
                        (0, None) => tr("✓ no errors").to_string(),
                        (count, _) => trf("✕ {count} error(s)", &[("count", &count)]),
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.side_tab = SideTab::Problems;
                        cx.notify();
                    })),
            )
            .child(div().w(px(44.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.0}%", self.zoom * 100.)))
    }

    fn section(title: SharedString) -> gpui::Div {
        ui::section_title(title)
    }

    fn row(label: impl Into<SharedString>, editor: AnyElement) -> gpui::Div {
        ui::property_row(ui::property_label(label.into(), 0), editor)
    }

    /// The editor of a value: numbers, bool, text, choice, texture, function.
    #[allow(clippy::too_many_arguments)]
    fn value_editor(
        &mut self,
        key: &str,
        value: &Value,
        kind: PropKind,
        choices: &'static [&'static str],
        options: fields::NumberOptions,
        target: impl Fn(usize) -> Target + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(numbers) = fields::value_numbers(self, key, value, options, target.clone(), window, cx) {
            return numbers;
        }
        match (value, kind) {
            (Value::Bool(on), _) => {
                let (on, target) = (*on, target(0));
                div()
                    .id(SharedString::from(format!("matbool|{key}")))
                    .w(px(18.))
                    .h(px(18.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(if on { ui::ACCENT } else { 0x555555 }))
                    .bg(rgb(if on { 0x1d3d5e } else { ui::INPUT_BG }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .cursor_pointer()
                    .child(if on { "✓" } else { "" })
                    .on_click(cx.listener(move |this, _, window, cx| this.apply_field(&target, FieldEdit::Number(if on { 0. } else { 1. }), false, window, cx)))
                    .into_any_element()
            }
            (Value::Text(current), PropKind::Choice) => {
                let mut row = div().flex().flex_wrap().gap_1();
                for (index, choice) in choices.iter().enumerate() {
                    let target = target(0);
                    row = row.child(ui::tool_button(
                        SharedString::from(format!("matchoice|{key}|{index}")),
                        tr_dyn(choice),
                        current == choice,
                        cx.listener(move |this, _, window, cx| this.apply_field(&target, FieldEdit::Text((*choice).to_owned()), false, window, cx)),
                    ));
                }
                row.into_any_element()
            }
            (Value::Text(current) | Value::Texture(current), kind) => {
                use oxide_project::AssetKind;
                // Textures and functions are assets: picked from the list.
                let wanted = match (value, kind) {
                    (Value::Texture(_), _) | (_, PropKind::Texture) => vec![AssetKind::Texture, AssetKind::HdrTexture],
                    (_, PropKind::Function) => vec![AssetKind::MaterialFunction],
                    _ => return fields::text_field(self, key, current, "", target(0), window, cx),
                };
                fields::asset_field(key, current, wanted, target(0), cx)
            }
            _ => div().into_any_element(),
        }
    }

    fn details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col();
        // A selected comment.
        let comment = self.doc.selection.iter().find_map(|id| self.doc.graph.comments.iter().find(|c| c.id == *id)).filter(|_| self.doc.selection.len() == 1).cloned();
        if let Some(comment) = comment {
            let title = fields::text_field(self, &format!("comment|{}", comment.id), &comment.title, "", Target::CommentTitle(comment.id), window, cx);
            return body.child(Self::section(tr("Comment"))).child(Self::row(tr("Title"), title)).into_any_element();
        }
        let Some(node) = self.doc.single_selected_node().cloned() else {
            if self.doc.selection.len() > 1 {
                return body.child(div().p_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} items selected", &[("count", &self.doc.selection.len())]))).into_any_element();
            }
            return self.settings_panel(window, cx);
        };
        let def = nodes::find(&node.kind);
        let title = def.map_or(node.kind.as_str(), |def| def.title);
        body = body.child(Self::section(tr_dyn(title).to_string().into()));
        if let Some(def) = def {
            body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr_dyn(def.description)));
        }
        // Errors and warnings of the node.
        for diagnostic in self.doc.validation.errors_of(node.id) {
            let color = if diagnostic.severity == Severity::Error { ui::ERROR } else { ui::WARN };
            body = body.child(div().mx_2().my(px(2.)).px_2().py_1().rounded(px(3.)).bg(ui::with_alpha(color, 0.15)).text_xs().text_color(rgb(color)).child(tr_dyn(&diagnostic.message)));
        }
        if node.kind == nodes::MATERIAL_OUTPUT {
            body = body.child(self.settings_rows(window, cx));
        }
        // Properties.
        if let Some(def) = def {
            for prop in &def.props {
                // The default type of a Function Input follows the chosen type.
                if node.kind == nodes::FUNCTION_INPUT && prop.name == "texture" && node.prop_text("type") != Some("Texture 2D") {
                    continue;
                }
                if node.kind == nodes::FUNCTION_INPUT && prop.name == "default" && node.prop_text("type") == Some("Texture 2D") {
                    continue;
                }
                let mut value = node.props.get(prop.name).cloned().unwrap_or_else(|| prop.default.clone());
                if node.kind == nodes::FUNCTION_INPUT && prop.name == "default" {
                    let ty = nodes::input_type_of(node.prop_text("type").unwrap_or("Float"));
                    value = value.coerce(ty).unwrap_or_else(|| Value::default_for(ty));
                }
                if prop.kind == PropKind::Ramp {
                    let ramp = self.ramp_editor(&node, window, cx);
                    body = body.child(Self::row(tr_dyn(prop.label), ramp));
                    continue;
                }
                let (id, name) = (node.id, prop.name.to_owned());
                let mut options = fields::NumberOptions::default();
                let is_color = layout::color_prop(def.kind) == Some(prop.name);
                options.color = is_color;
                if prop.name == "default" && def.kind == "scalar_parameter" {
                    options.min = node.prop_f32("min").map(f64::from);
                    options.max = node.prop_f32("max").map(f64::from);
                }
                let editor = self.value_editor(
                    &format!("prop|{}|{}", node.id, prop.name),
                    &value,
                    prop.kind,
                    prop.choices,
                    options,
                    move |index| Target::Prop { node: id, name: name.clone(), index },
                    window,
                    cx,
                );
                // The name of a parameter is its own: no default to go back to.
                let reset = (prop.name != "name" && value != prop.default).then(|| {
                    let prop_name = prop.name.to_owned();
                    crate::panels::details::reset_button(SharedString::from(format!("mat-reset|{}|{}", node.id, prop.name)), tr("Reset to Default")).on_click(cx.listener(move |this, _, _, cx| {
                        this.doc.reset_prop(id, &prop_name);
                        cx.notify();
                    }))
                });
                body = body.child(Self::row(tr_dyn(prop.label), with_reset(editor, reset)));
                if is_color {
                    body = body.children(self.byte_color_hint(node.id, prop.name, &value, cx));
                }
            }
        }
        // Values of the unconnected pins.
        let pins = self.doc.pins.get(&node.id).cloned().unwrap_or_default();
        let mut inputs = div().flex().flex_col();
        let mut any_input = false;
        for pin in &pins.inputs {
            if self.doc.graph.source_of(node.id, &pin.name).is_some() {
                continue;
            }
            let default = match &pin.default {
                nodes::PinDefault::Value(value) => Some(value.clone()),
                _ => None,
            };
            let Some(value) = node.inputs.get(&pin.name).cloned().or(default.clone()) else { continue };
            any_input = true;
            let (id, pin_name) = (node.id, pin.name.clone());
            // Quantities from 0 to 1 (metallic, roughness, opacity…) get the bar.
            let options = if unit_pin(&pin.name) { fields::NumberOptions::default().slider(0., 1., 1.) } else { fields::NumberOptions::default() };
            let editor = self.value_editor(
                &format!("input|{}|{}", node.id, pin.name),
                &value,
                PropKind::Value,
                &[],
                options,
                move |index| Target::Input { node: id, pin: pin_name.clone(), index },
                window,
                cx,
            );
            let changed = node.inputs.contains_key(&pin.name) && default.as_ref() != Some(&value);
            let reset = changed.then(|| {
                let pin_name = pin.name.clone();
                crate::panels::details::reset_button(SharedString::from(format!("mat-reset-input|{}|{}", node.id, pin.name)), tr("Reset to Default")).on_click(cx.listener(move |this, _, _, cx| {
                    this.doc.reset_input(id, &pin_name);
                    cx.notify();
                }))
            });
            inputs = inputs.child(Self::row(tr_dyn(&pin.label), with_reset(editor, reset)));
        }
        if any_input {
            body = body.child(Self::section(tr("Unconnected Inputs"))).child(inputs);
        }
        if node.kind != nodes::MATERIAL_OUTPUT {
            let note = fields::text_field(self, &format!("note|{}", node.id), &node.note, "", Target::Note(node.id), window, cx);
            body = body.child(Self::section(tr("Node"))).child(Self::row(tr("Note"), note));
        }
        body.into_any_element()
    }

    /// The material settings (or the function description).
    fn settings_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let title = if self.is_function() { tr("Material Function") } else { tr("Material") };
        let description = self.doc.graph.description.clone();
        let description = fields::text_field(self, "description", &description, "", Target::Description, window, cx);
        let mut body = div().flex().flex_col().child(Self::section(title));
        if !self.is_function() {
            body = body.child(self.settings_rows(window, cx));
        }
        body.child(Self::row(tr("Description"), description))
            .child(div().p_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Select a node to edit it. Right-click the graph to add nodes.")))
            .into_any_element()
    }

    fn settings_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.doc.graph.settings.clone();
        let mut blend = div().flex().flex_wrap().gap_1();
        for mode in BlendMode::ALL {
            blend = blend.child(ui::tool_button(
                SharedString::from(format!("mat-blend-{}", mode.label())),
                tr_dyn(mode.label()),
                settings.blend == mode,
                cx.listener(move |this, _, _, cx| {
                    this.doc.edit("Blend Mode", |graph| graph.settings.blend = mode);
                    cx.notify();
                }),
            ));
        }
        let mut shading = div().flex().gap_1();
        for model in ShadingModel::ALL {
            shading = shading.child(ui::tool_button(
                SharedString::from(format!("mat-shading-{}", model.label())),
                tr_dyn(model.label()),
                settings.shading == model,
                cx.listener(move |this, _, _, cx| {
                    this.doc.edit("Shading Model", |graph| graph.settings.shading = model);
                    cx.notify();
                }),
            ));
        }
        let two_sided = ui::tool_button(
            "mat-two-sided",
            if settings.two_sided { tr("✓ Two Sided") } else { tr("Two Sided") },
            settings.two_sided,
            cx.listener(|this, _, _, cx| {
                this.doc.edit("Two Sided", |graph| graph.settings.two_sided = !graph.settings.two_sided);
                cx.notify();
            }),
        );
        let mut weather = div().flex().flex_wrap().gap_1();
        for response in WeatherResponse::ALL {
            let explanation = match response {
                WeatherResponse::Automatic => tr("Rain wets it and snow covers it, like everything else"),
                WeatherResponse::Ignored => tr("Always dry and clean, whatever the weather"),
                WeatherResponse::Custom => tr("The graph does it, with the nodes of the Weather category"),
            };
            weather = weather.child(
                ui::tool_button(
                    SharedString::from(format!("mat-weather-{}", response.label())),
                    tr_dyn(response.label()),
                    settings.weather == response,
                    cx.listener(move |this, _, _, cx| {
                        this.doc.edit("Weather", |graph| graph.settings.weather = response);
                        cx.notify();
                    }),
                )
                .tooltip(ui::tooltip(explanation)),
            );
        }
        let mut rows = div()
            .flex()
            .flex_col()
            .child(Self::row(tr("Blend Mode"), blend.into_any_element()))
            .child(Self::row(tr("Shading"), shading.into_any_element()))
            .child(Self::row(tr("Faces"), two_sided.into_any_element()));
        // Only what is drawn in the G-buffer takes the weather.
        if matches!(settings.blend, BlendMode::Opaque | BlendMode::Masked) {
            rows = rows.child(Self::row(tr("Weather"), weather.into_any_element()));
        }
        if settings.blend == BlendMode::Masked {
            let options = fields::NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.004), ..Default::default() };
            let threshold = fields::number_field(self, "mask-threshold", f64::from(settings.opacity_mask_threshold), None, options, Target::MaskThreshold, window, cx);
            rows = rows.child(Self::row(tr("Mask Threshold"), threshold));
        }
        let graph = &self.doc.graph;
        let uses_offset = graph.output_node().is_some_and(|output| graph.source_of(output.id, "world_position_offset").is_some());
        let uses_displacement =
            graph.output_node().is_some_and(|output| graph.source_of(output.id, "displacement").is_some() || output.inputs.contains_key("displacement"));
        if uses_offset {
            let options = fields::NumberOptions { min: Some(0.), max: Some(100.), step: Some(0.01), ..Default::default() };
            let distance = fields::number_field(
                self,
                "max-wpo-displacement",
                f64::from(settings.max_wpo_displacement),
                None,
                options,
                Target::MaxWpoDisplacement,
                window,
                cx,
            );
            rows = rows.child(Self::row(tr("Max WPO Displacement"), distance));
        }
        // Displacement: how far a height of 1 goes, which height stays on the
        // mesh, how fine the mesh is subdivided (meshes without Facet).
        if uses_displacement {
            let magnitude = fields::number_field(
                self,
                "displacement-magnitude",
                f64::from(settings.displacement_magnitude),
                None,
                fields::NumberOptions { min: Some(-100.), max: Some(100.), step: Some(0.005), ..Default::default() },
                Target::DisplacementMagnitude,
                window,
                cx,
            );
            let center = fields::number_field(
                self,
                "displacement-center",
                f64::from(settings.displacement_center),
                None,
                fields::NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.01), ..Default::default() },
                Target::DisplacementCenter,
                window,
                cx,
            );
            let edge = fields::number_field(
                self,
                "tessellation-edge",
                f64::from(settings.tessellation_edge),
                None,
                fields::NumberOptions { min: Some(0.), max: Some(100.), step: Some(0.005), ..Default::default() },
                Target::TessellationEdge,
                window,
                cx,
            );
            rows = rows
                .child(Self::row(tr("Displacement Magnitude"), magnitude))
                .child(Self::row(tr("Displacement Center"), center))
                .child(Self::row(tr("Tessellation Edge"), edge));
            // What the edge costs, on the mesh of the preview.
            if let Some(triangles) = self.preview.triangles {
                let count = trf("{count} triangles", &[("count", &crate::model_viewer::thousands(triangles))]);
                let count = div().text_size(px(11.)).text_color(rgb(ui::TEXT_DIM)).child(count);
                rows = rows.child(Self::row(tr("Preview Mesh"), count.into_any_element()));
            }
        }
        rows.into_any_element()
    }

    fn preview_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let side = 284.;
        let status = self.preview.status.clone();
        let picture = preview::picture(&self.preview, side);
        let controls = preview::controls(self, cx);
        let state_line: Option<(SharedString, u32)> = status.as_ref().and_then(|status| match status.state {
            protocol::MaterialState::Failed => Some((status.error.clone().unwrap_or_else(|| "failed".to_owned()).into(), ui::ERROR)),
            protocol::MaterialState::Pending => Some((tr("Compiling…"), ui::WARN)),
            _ => None,
        });
        div()
            .flex()
            .flex_col()
            .child(Self::section(if self.is_function() { tr("Preview (first output)") } else { tr("Preview") }))
            .child(
                div()
                    .id("mat-preview")
                    .w(px(side))
                    .h(px(side))
                    .mx_2()
                    .mt_2()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(0x111111))
                    .rounded(px(4.))
                    .overflow_hidden()
                    .cursor(gpui::CursorStyle::OpenHand)
                    .child(picture)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.drag = Some(Drag::Orbit { last: event.position });
                            cx.notify();
                        }),
                    )
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                        cx.stop_propagation();
                        this.preview.zoom(f32::from(event.delta.pixel_delta(px(20.)).y) / 40.);
                        cx.notify();
                    })),
            )
            .child(div().px_2().py_1().child(controls))
            .children(preview::cost_line(status.as_ref()))
            .children(state_line.map(|(text, color)| div().px_2().pb_1().text_xs().text_color(rgb(color)).child(text)))
            .into_any_element()
    }

    fn side_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.side_tab;
        let problems = self.doc.validation.diagnostics.len();
        let tab_button = |id: &'static str, label: SharedString, which: SideTab, cx: &mut Context<Self>| {
            ui::tool_button(
                id,
                label,
                tab == which,
                cx.listener(move |this, _, _, cx| {
                    this.side_tab = which;
                    cx.notify();
                }),
            )
        };
        let tabs = div()
            .flex()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(tab_button("mat-tab-params", tr("Parameters"), SideTab::Parameters, cx))
            .child(tab_button("mat-tab-palette", tr("Nodes"), SideTab::Palette, cx))
            .child(tab_button("mat-tab-problems", if problems > 0 { trf("Problems ({count})", &[("count", &problems)]).into() } else { tr("Problems") }, SideTab::Problems, cx));
        let body = match tab {
            SideTab::Parameters => self.parameters_panel(window, cx),
            SideTab::Palette => self.palette_panel(window, cx),
            SideTab::Problems => self.problems_panel(cx),
        };
        div()
            .w(px(280.))
            .flex_none()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(ui::BORDER))
            .bg(rgb(ui::PANEL_BG))
            .child(tabs)
            .child(div().id("mat-side-body").flex_1().min_h(px(0.)).overflow_y_scrollbar().child(body))
            .into_any_element()
    }

    fn parameters_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let parameters = self.doc.graph.parameters();
        if parameters.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("No parameters yet. Right-click a constant and choose Convert to Parameter, right-click an input pin and choose Promote to Parameter, or add a Scalar, Color or Texture Parameter node: instances can override parameters and the game can change them at runtime."))
                .into_any_element();
        }
        let mut groups: Vec<String> = Vec::new();
        for parameter in &parameters {
            if !groups.contains(&parameter.group) {
                groups.push(parameter.group.clone());
            }
        }
        groups.sort();
        let mut body = div().flex().flex_col();
        for group in groups {
            body = body.child(Self::section(if group.is_empty() { tr("Parameters") } else { SharedString::from(group.clone()) }));
            for parameter in parameters.iter().filter(|p| p.group == group) {
                let node = parameter.node;
                let options = fields::NumberOptions { min: parameter.min.map(f64::from), max: parameter.max.map(f64::from), ..Default::default() };
                let editor = self.value_editor(
                    &format!("param|{}", parameter.name),
                    &parameter.default,
                    if matches!(parameter.default, Value::Texture(_)) { PropKind::Texture } else { PropKind::Value },
                    &[],
                    options,
                    move |index| Target::Prop { node, name: "default".to_owned(), index },
                    window,
                    cx,
                );
                let selected = self.doc.selection.contains(&node);
                let label = if parameter.is_static { format!("{} ⚑", parameter.name) } else { parameter.name.clone() };
                body = body.child(
                    div()
                        .id(SharedString::from(format!("mat-param-{}", parameter.name)))
                        .flex()
                        .flex_col()
                        .px_2()
                        .py(px(3.))
                        .when(selected, |row| row.bg(ui::with_alpha(ui::SELECTED, 0.35)))
                        .child(
                            div()
                                .id(SharedString::from(format!("mat-param-name-{}", parameter.name)))
                                .text_xs()
                                .cursor_pointer()
                                .hover(|label| label.text_color(rgb(0xffffff)))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| this.reveal(node, cx))),
                        )
                        .child(div().flex().mt(px(2.)).child(editor)),
                );
            }
        }
        body.when(parameters.iter().any(|parameter| parameter.is_static), |body| {
            body.child(div().p_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("⚑ static switch: changing it recompiles the shader.")))
        })
        .into_any_element()
    }

    fn palette_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let query = self.palette_query.clone();
        let search = fields::text_field(self, "palette-search", &query, &tr("Search nodes…"), Target::PaletteSearch, window, cx);
        let entries = self.menu_entries(&query, None, cx);
        let mut body = div().flex().flex_col().child(div().flex().p_2().child(search));
        let mut categories: Vec<&str> = nodes::CATEGORIES.to_vec();
        categories.retain(|category| entries.iter().any(|entry| entry.category() == *category));
        for category in categories {
            body = body.child(Self::section(tr_dyn(category)));
            for (index, entry) in entries.iter().filter(|entry| entry.category() == category).enumerate() {
                let picked = entry.clone();
                body = body.child(
                    div()
                        .id(SharedString::from(format!("mat-palette-{category}-{index}")))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py(px(2.))
                        .text_xs()
                        .cursor_pointer()
                        .hover(|row| row.bg(rgb(ui::ROW_HOVER)))
                        .child(match entry.icon() {
                            Some(icon) => crate::icons::icon(icon, super::canvas::category_color(category), 12.).into_any_element(),
                            None => div().w(px(8.)).h(px(8.)).mx(px(2.)).flex_none().rounded_full().bg(rgb(super::canvas::category_color(category))).into_any_element(),
                        })
                        .child(div().flex_none().child(tr_dyn(&entry.title())))
                        .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(rgb(0x6a6a6a)).child(tr_dyn(&entry.description())))
                        .children(entry.shortcut().map(|key| crate::node_canvas::key_badge(SharedString::from(key))))
                        .tooltip(ui::tooltip(SharedString::from(match entry.shortcut() {
                            Some(key) => format!("{}\n{}", tr_dyn(&entry.description()), trf("Hold {key} and click the graph to place it", &[("key", &key.trim_end_matches(" + Click"))])),
                            None => tr_dyn(&entry.description()).to_string(),
                        })))
                        .on_click(cx.listener(move |this, _, _, cx| this.add_from_palette(picked.clone(), cx))),
                );
            }
        }
        body.into_any_element()
    }

    fn problems_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col();
        // Only the game sees the shader errors, when it compiles the WESL.
        if let Some(status) = self.preview.status.as_ref().filter(|status| status.state == protocol::MaterialState::Failed) {
            for diagnostic in status.diagnostics.iter().filter(|d| d.node.is_none()) {
                body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(SharedString::from(diagnostic.message.clone())));
            }
        }
        if self.doc.validation.diagnostics.is_empty() {
            return body.child(div().p_3().text_xs().text_color(rgb(ui::OK)).child(tr("No problems in the graph."))).into_any_element();
        }
        for (index, diagnostic) in self.doc.validation.diagnostics.clone().into_iter().enumerate() {
            let color = if diagnostic.severity == Severity::Error { ui::ERROR } else { ui::WARN };
            let title = diagnostic
                .node
                .and_then(|id| self.doc.graph.node(id))
                .map(|node| nodes::find(&node.kind).map_or(node.kind.clone(), |def| def.title.to_owned()))
                .unwrap_or_else(|| "Graph".to_owned());
            let node = diagnostic.node;
            body = body.child(
                div()
                    .id(("mat-problem", index))
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(0x2c2c2c))
                    .cursor_pointer()
                    .hover(|row| row.bg(rgb(ui::ROW_HOVER)))
                    .child(div().text_xs().text_color(rgb(color)).child(format!("{} {}", if diagnostic.severity == Severity::Error { "✕" } else { "⚠" }, tr_dyn(&title))))
                    .child(div().text_xs().text_color(rgb(ui::TEXT)).child(tr_dyn(&diagnostic.message)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(node) = node {
                            this.reveal(node, cx);
                        }
                    })),
            );
        }
        body.into_any_element()
    }
}

impl FieldHost for MaterialEditor {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn begin_scrub(&mut self, _: &Target, _: &mut Context<Self>) {
        self.doc.checkpoint("Edit Value");
    }

    fn open_color(&mut self, target: &Target, value: &Value, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_picker(target.clone(), value, at, window, cx);
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        // During a drag the checkpoint has already been taken.
        let scrubbing = self.fields.scrubbing() || live;
        let change = |doc: &mut Document, label: &str, apply: &dyn Fn(&mut MaterialGraph)| {
            if scrubbing {
                doc.edit_live(|graph| apply(graph));
            } else {
                doc.edit(label, |graph| apply(graph));
            }
        };
        match target {
            Target::Prop { node, name, index } => {
                let Some(current) = self.doc.graph.node(*node) else { return };
                let def = nodes::find(&current.kind);
                let default = def.and_then(|def| def.props.iter().find(|p| p.name == name)).map(|p| p.default.clone());
                let mut before = current.props.get(name).cloned().or(default).unwrap_or(Value::Float(0.));
                // The default of a Function Input has the type chosen in the node.
                if current.kind == nodes::FUNCTION_INPUT && name == "default" {
                    let ty = nodes::input_type_of(current.prop_text("type").unwrap_or("Float"));
                    before = before.coerce(ty).unwrap_or_else(|| Value::default_for(ty));
                }
                let after = match (&before, edit) {
                    (Value::Bool(_), FieldEdit::Number(x)) => Value::Bool(x > 0.5),
                    (Value::Texture(_), FieldEdit::Text(text)) => Value::Texture(text.replace('\\', "/")),
                    (_, FieldEdit::Text(text)) => Value::Text(text),
                    (_, FieldEdit::Number(x)) => fields::with_component(&before, *index, x),
                };
                let (node, name) = (*node, name.clone());
                change(&mut self.doc, "Edit Property", &|graph| graph.set_prop(node, &name, after.clone()));
            }
            Target::Input { node, pin, index } => {
                let Some(current) = self.doc.graph.node(*node) else { return };
                let default = self.doc.pins.get(node).and_then(|pins| pins.inputs.iter().find(|p| p.name == *pin)).and_then(|p| match &p.default {
                    nodes::PinDefault::Value(value) => Some(value.clone()),
                    _ => None,
                });
                let Some(before) = current.inputs.get(pin).cloned().or(default) else { return };
                let after = match (&before, edit) {
                    (Value::Bool(_), FieldEdit::Number(x)) => Value::Bool(x > 0.5),
                    (_, FieldEdit::Number(x)) => fields::with_component(&before, *index, x),
                    (_, FieldEdit::Text(_)) => return,
                };
                let (node, pin) = (*node, pin.clone());
                change(&mut self.doc, "Edit Input", &|graph| graph.set_input(node, &pin, after.clone()));
            }
            Target::Note(node) => {
                if let FieldEdit::Text(text) = edit {
                    let node = *node;
                    change(&mut self.doc, "Edit Note", &|graph| {
                        if let Some(node) = graph.node_mut(node) {
                            node.note = text.clone();
                        }
                    });
                }
            }
            Target::CommentTitle(id) => {
                if let FieldEdit::Text(text) = edit {
                    let id = *id;
                    change(&mut self.doc, "Rename Comment", &|graph| {
                        if let Some(comment) = graph.comments.iter_mut().find(|c| c.id == id) {
                            comment.title = text.clone();
                        }
                    });
                }
            }
            Target::MaskThreshold => {
                if let FieldEdit::Number(x) = edit {
                    change(&mut self.doc, "Mask Threshold", &|graph| graph.settings.opacity_mask_threshold = (x as f32).clamp(0., 1.));
                }
            }
            Target::MaxWpoDisplacement => {
                if let FieldEdit::Number(x) = edit {
                    change(&mut self.doc, "Max WPO Displacement", &|graph| graph.settings.max_wpo_displacement = (x as f32).clamp(0., 100.));
                }
            }
            Target::DisplacementMagnitude => {
                if let FieldEdit::Number(x) = edit {
                    change(&mut self.doc, "Displacement Magnitude", &|graph| graph.settings.displacement_magnitude = (x as f32).clamp(-100., 100.));
                }
            }
            Target::DisplacementCenter => {
                if let FieldEdit::Number(x) = edit {
                    change(&mut self.doc, "Displacement Center", &|graph| graph.settings.displacement_center = (x as f32).clamp(0., 1.));
                }
            }
            Target::TessellationEdge => {
                if let FieldEdit::Number(x) = edit {
                    change(&mut self.doc, "Tessellation Edge", &|graph| graph.settings.tessellation_edge = (x as f32).clamp(0., 100.));
                }
            }
            Target::Description => {
                if let FieldEdit::Text(text) = edit {
                    change(&mut self.doc, "Edit Description", &|graph| graph.description = text.clone());
                }
            }
            Target::PaletteSearch => {
                if let FieldEdit::Text(text) = edit {
                    self.palette_query = text;
                }
            }
            Target::RampPosition { node, index } => {
                if let FieldEdit::Number(x) = edit {
                    let (node, index) = (*node, *index);
                    change(&mut self.doc, "Move Stop", &|graph| {
                        super::ramp::edit_stops(graph, node, |stops| {
                            if let Some(stop) = stops.get_mut(index) {
                                stop.position = (x as f32).clamp(0., 1.);
                            }
                        })
                    });
                }
            }
            Target::RampColor { .. } => {}
        }
        cx.notify();
    }
}

impl PreviewHost for MaterialEditor {
    fn preview(&mut self) -> &mut Preview {
        &mut self.preview
    }

    fn preview_source(&mut self) -> PreviewSource {
        let nodes: Vec<(NodeId, String)> = self
            .doc
            .graph
            .nodes
            .iter()
            .filter(|node| self.doc.pins.get(&node.id).is_some_and(|pins| layout::shows_thumbnail(node, pins)))
            .filter_map(|node| self.doc.pins.get(&node.id)?.outputs.first().map(|(pin, _, _)| (node.id, pin.clone())))
            .take(MAX_THUMBNAILS)
            .collect();
        // A function has no Material Output: its first output is shown, unlit.
        let graph = if self.is_function() { function_preview_graph(&self.doc.graph) } else { self.graph_ron() };
        PreviewSource { session: self.doc.path.clone(), graph: Some(graph), instance: None, nodes }
    }
}

/// The graph of a function as a material, for the preview: the first output
/// connected to Emissive of a Material Output added at the end.
fn function_preview_graph(function: &MaterialGraph) -> String {
    let mut graph = function.clone();
    graph.kind = GraphKind::Material;
    let source = graph
        .nodes
        .iter()
        .find(|node| node.kind == nodes::FUNCTION_OUTPUT)
        .and_then(|output| graph.source_of(output.id, "value").cloned());
    graph.nodes.retain(|node| node.kind != nodes::FUNCTION_OUTPUT);
    graph.links.retain(|link| graph.nodes.iter().any(|node| node.id == link.to.node));
    let output = graph.add_node(nodes::MATERIAL_OUTPUT, [0., 0.]);
    graph.settings.shading = ShadingModel::Unlit;
    if let Some(source) = source {
        graph.connect(source, PinRef::new(output, "emissive"));
    }
    graph.to_ron()
}

impl Focusable for MaterialEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MaterialEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.previewed != self.doc.revision {
            self.previewed = self.doc.revision;
            self.preview.touch();
        }
        layout::set_node_previews(Settings::global(cx).material_node_previews);
        // In another window (detached document) the text boxes are recreated.
        let window_id = window.window_handle().window_id();
        if self.window != Some(window_id) {
            self.window = Some(window_id);
            self.fields = Fields::default();
            self.menu = None;
            self.context = None;
            self.picker = None;
        }
        if self.needs_frame {
            self.frame(false);
        }
        preview::tick(self, window, cx);
        // The boxes of nodes no longer selected are dropped.
        let selected: Vec<String> = self.doc.selection.iter().map(|id| format!("|{id}|")).collect();
        self.fields.retain(|key| {
            let scoped = key.starts_with("prop|") || key.starts_with("input|") || key.starts_with("note|") || key.starts_with("comment|");
            !scoped || selected.iter().any(|id| format!("{key}|").contains(id.as_str()))
        });

        let toolbar = self.toolbar(cx).into_any_element();
        let preview_panel = self.preview_panel(cx);
        let details = self.details(window, cx);
        let side = self.side_panel(window, cx);
        let graph_canvas = self.render_canvas(window, cx);
        let menu_open = self.menu.is_some();
        let context = self.context.clone().map(|(at, target)| self.render_context(at, target, cx));

        div()
            .track_focus(&self.focus)
            .key_context("MaterialGraph")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &actions::Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &actions::Duplicate, _, cx| {
                this.doc.duplicate_selection();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::Delete, _, cx| this.delete(cx)))
            .on_action(cx.listener(|this, _: &actions::SelectAll, _, cx| {
                this.doc.select_all();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::SelectNone, _, cx| {
                this.doc.selection.clear();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::GraphAddNode, window, cx| {
                let origin = this.canvas.get().origin;
                let at = this.to_screen(this.cursor);
                let _ = origin;
                this.open_menu(at, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::GraphFrame, _, cx| {
                this.frame(true);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::GraphComment, _, cx| {
                let at = this.cursor;
                this.doc.add_comment(at);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &actions::GraphNodePreview, _, cx| this.toggle_node_previews(cx)))
            // The placement keys E, R, W, G are the viewport's alone: held in the
            // graph they must not change the gizmo or the view of the level.
            .on_action(cx.listener(|_, _: &actions::GizmoTranslate, _, _| {}))
            .on_action(cx.listener(|_, _: &actions::GizmoRotate, _, _| {}))
            .on_action(cx.listener(|_, _: &actions::GizmoScale, _, _| {}))
            .on_action(cx.listener(|_, _: &actions::ToggleGameView, _, _| {}))
            .when(menu_open, |root| {
                root.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                    "escape" => this.close_menu(window, cx),
                    "down" => this.move_menu_selection(1, cx),
                    "up" => this.move_menu_selection(-1, cx),
                    _ => {}
                }))
            })
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .w(px(300.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(rgb(ui::BORDER))
                            .child(preview_panel)
                            .child(div().id("mat-details").flex_1().min_h(px(0.)).overflow_y_scrollbar().child(details)),
                    )
                    .child(
                        div()
                            .id("mat-canvas")
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .bg(rgb(0x1a1a1a))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::canvas_mouse_down))
                            .on_mouse_down(MouseButton::Right, cx.listener(Self::canvas_mouse_down))
                            .on_mouse_down(MouseButton::Middle, cx.listener(Self::canvas_mouse_down))
                            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                                if this.drag.is_none() {
                                    this.cursor = this.to_graph(event.position);
                                }
                            }))
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.canvas_scroll(event, cx)))
                            // Textures (and material functions) from the Content Browser.
                            .drag_over::<DraggedAsset>(|style, asset, _, _| {
                                let color = if accepts_drop(asset.kind) { ui::ACCENT } else { ui::ERROR };
                                style.border_2().border_color(rgb(color)).bg(ui::with_alpha(color, 0.08))
                            })
                            .on_drop(cx.listener(|this, asset: &DraggedAsset, window, cx| {
                                let at = this.to_graph(window.mouse_position());
                                let _ = this.drop_asset(&asset.path, asset.kind, &asset.label, at, cx);
                                this.focus.focus(window, cx);
                            }))
                            .child(graph_canvas),
                    )
                    .child(side),
            )
            .children(self.picker.as_ref().map(|(picker, at, _)| picker_overlay(picker.clone(), *at)))
            .children(context)
            // During a drag the mouse is followed across the whole window. It
            // always listens: in a fast click the release arrives before a draw.
            .map(|root| {
                let editor = cx.entity().downgrade();
                root.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let moved = editor.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let _ = moved.update(cx, |this, cx| this.drag_move(event, cx));
                                }
                            });
                            let released = editor.clone();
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
            })
            .child(fields::scrub_listeners(cx))
    }
}

/// The assets that can be dropped on the canvas.
fn accepts_drop(kind: oxide_project::AssetKind) -> bool {
    use oxide_project::AssetKind;
    matches!(kind, AssetKind::Texture | AssetKind::HdrTexture | AssetKind::MaterialFunction)
}

/// A value editor with the Reset to Default arrow after it (or its empty place).
fn with_reset(editor: AnyElement, reset: Option<gpui::Stateful<gpui::Div>>) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .gap_1()
        .child(div().flex().flex_1().min_w(px(0.)).items_center().child(editor))
        .child(div().w(px(20.)).flex_none().children(reset))
        .into_any_element()
}

/// The picker above everything else, inside the window.
pub fn picker_overlay(picker: Entity<ColorPicker>, at: Point<Pixels>) -> impl IntoElement {
    gpui::deferred(gpui::anchored().position(point(at.x + px(14.), at.y + px(10.))).snap_to_window_with_margin(px(8.)).child(picker)).with_priority(2)
}

/// The colour of a pin type.
pub fn type_color(ty: Option<PinType>) -> u32 {
    match ty {
        Some(PinType::Float) => 0x9ad45c,
        Some(PinType::Vec2) => 0x5cc8d4,
        Some(PinType::Vec3) => 0xe8c84a,
        Some(PinType::Vec4) => 0xe89a4a,
        Some(PinType::Color) => 0xe06c9f,
        Some(PinType::Bool) => 0xd0554a,
        Some(PinType::Texture2d) => 0xb388ff,
        Some(PinType::Sampler) => 0x90a4ae,
        None => 0xc8c8c8,
    }
}

/// The pins that usually go from 0 to 1: the field shows the bar (beyond it you type).
fn unit_pin(name: &str) -> bool {
    matches!(name, "metallic" | "roughness" | "specular" | "opacity" | "opacity_mask" | "ambient_occlusion" | "occlusion" | "alpha")
}

/// A line of text for the value of an unconnected pin ("0.5", "(1, 0, 0)").
pub fn short_value(value: &Value) -> String {
    let n = |x: &f32| fields::format_number(f64::from((*x * 100.).round() / 100.));
    match value {
        Value::Float(x) => n(x),
        Value::Int(i) => i.to_string(),
        Value::Vec2(v) => format!("({}, {})", n(&v[0]), n(&v[1])),
        Value::Vec3(v) => format!("({}, {}, {})", n(&v[0]), n(&v[1]), n(&v[2])),
        Value::Vec4(v) | Value::Color(v) => format!("({}, {}, {}, {})", n(&v[0]), n(&v[1]), n(&v[2]), n(&v[3])),
        Value::Bool(b) => b.to_string(),
        Value::Text(text) | Value::Texture(text) => crate::project::file_name(text).to_owned(),
        Value::Ramp(stops) => format!("{} stops", stops.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::codegen::{CompileOptions, NoFunctions, compile};
    use oxide_render::material_graph::core::examples;

    #[test]
    fn function_preview_is_a_valid_unlit_material() {
        let text = function_preview_graph(&examples::rim_glow_function());
        let graph = MaterialGraph::from_ron(&text).unwrap();
        assert_eq!(graph.kind, GraphKind::Material);
        let compiled = compile(&graph, &NoFunctions, &CompileOptions::default()).expect("compiles");
        assert_eq!(compiled.settings.shading, ShadingModel::Unlit);
        assert!(compiled.body.contains("oxmat_fresnel"));
    }

    /// A drag scrolls the view only near an edge, towards that edge, faster
    /// the closer the pointer is, and not without end past it.
    #[test]
    fn a_drag_near_an_edge_scrolls_the_view_that_way() {
        let canvas = Bounds::new(point(px(100.), px(50.)), gpui::size(px(800.), px(600.)));
        let at = |x: f32, y: f32| edge_pan_velocity(canvas, point(px(x), px(y)));
        assert_eq!(at(500., 350.), [0., 0.], "inside the canvas");
        let left = at(110., 350.);
        assert!(left[0] > 0. && left[1] == 0., "left edge: the graph moves right ({left:?})");
        assert!(at(890., 350.)[0] < 0., "right edge");
        assert!(at(500., 55.)[1] > 0. && at(500., 645.)[1] < 0., "top and bottom");
        assert!(at(101., 350.)[0] > left[0], "faster closer to the edge");
        assert_eq!(at(-2000., 350.)[0], EDGE_PAN_SPEED * 1.5, "capped past the edge");
        let corner = at(105., 55.);
        assert!(corner[0] > 0. && corner[1] > 0., "a corner scrolls both ways");
        let tiny = Bounds::new(point(px(0.), px(0.)), gpui::size(px(60.), px(60.)));
        assert_eq!(edge_pan_velocity(tiny, point(px(1.), px(1.))), [0., 0.], "a canvas too small never scrolls");
    }

    #[test]
    fn menu_entries_match_by_words() {
        let def = nodes::find("noise_gradient").unwrap();
        let entry = MenuEntry::Node { def, pin: None };
        assert!(entry.matches("perlin"));
        assert!(entry.matches("grad noise"));
        assert!(!entry.matches("texture"));
        assert!(MenuEntry::Comment.matches("group"));
        assert_eq!(short_value(&Value::Vec3([1., 0.5, 0.333])), "(1, 0.5, 0.33)");
        assert_eq!(short_value(&Value::Texture("a/b/rock.png".into())), "rock.png");
    }
}
