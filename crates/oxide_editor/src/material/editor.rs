//! L'editor a nodi di un materiale o di una funzione di materiale: canvas al
//! centro, anteprima e dettagli a sinistra, parametri / libreria dei nodi /
//! problemi a destra. Vive dentro una scheda dell'Asset Editor.
//!
//! Mouse sul canvas:
//! - sinistro su un nodo: seleziona (Ctrl/Shift aggiunge) e trascina;
//! - sinistro su un pin: tira un filo; rilasciato su un pin lo collega,
//!   rilasciato nel vuoto apre la ricerca dei nodi compatibili;
//! - sinistro nel vuoto: rettangolo di selezione;
//! - destro o centrale: trascina la vista; destro senza trascinare: ricerca
//!   dei nodi; rotella: zoom sul cursore;
//! - Alt+click su un pin o un filo: lo scollega; doppio click su un filo: reroute.

use super::document::Document;
use super::fields::{self, FieldEdit, FieldHost, Fields};
use super::layout::{self, Hit};
use super::picker::{ColorPicker, PickerEvent};
use super::preview::{self, Preview, PreviewHost, PreviewSource};
use crate::actions;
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
use oxide_render::material_graph::core::{BlendMode, GraphKind, MaterialGraph, NodeId, PinRef, PinType, ShadingModel, Value};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const MIN_ZOOM: f32 = 0.15;
pub const MAX_ZOOM: f32 = 2.5;
/// Passo della griglia a cui si agganciano i nodi (Ctrl lo disattiva).
pub const SNAP: f32 = 10.;
/// Pixel di movimento prima che un click destro diventi uno spostamento della vista.
const PAN_THRESHOLD: f32 = 4.;
/// Miniature di nodi al più (come il gioco).
const MAX_THUMBNAILS: usize = 16;

/// A che cosa scrive un campo dei pannelli laterali.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Componente `index` della proprietà `name` del nodo.
    Prop { node: NodeId, name: String, index: usize },
    /// Componente `index` del valore del pin d'ingresso non collegato.
    Input { node: NodeId, pin: String, index: usize },
    Note(NodeId),
    CommentTitle(NodeId),
    MaskThreshold,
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
    /// Un filo tirato da `from` (un'uscita se `output`), con il capo libero in `mouse`.
    Wire { from: PinRef, output: bool, mouse: layout::Point },
    Select { start: layout::Point, current: layout::Point, add: bool },
    ResizeComment { id: NodeId, start: layout::Point, size: layout::Point },
    Orbit { last: Point<Pixels> },
}

/// La ricerca dei nodi aperta sul canvas.
pub(super) struct NodeMenu {
    /// Dove sta, in pixel dal canto del canvas.
    pub at: Point<Pixels>,
    /// Dove nasce il nodo, nel grafo.
    pub graph: layout::Point,
    /// Il pin da cui è stato tirato il filo: filtra i nodi e viene collegato.
    pub wire: Option<(PinRef, bool)>,
    pub search: Entity<InputState>,
    pub query: String,
    pub selected: usize,
    _subscription: Subscription,
}

/// Una voce della ricerca dei nodi.
#[derive(Clone)]
pub(super) enum MenuEntry {
    Node { def: &'static NodeDef, pin: Option<String> },
    Function { path: String, description: String },
    Comment,
}

impl MenuEntry {
    pub fn title(&self) -> String {
        match self {
            Self::Node { def, .. } => def.title.to_owned(),
            Self::Function { path, .. } => crate::project::file_name(path).trim_end_matches(".oxmatfn").to_owned(),
            Self::Comment => "Comment".to_owned(),
        }
    }

    pub fn category(&self) -> &str {
        match self {
            Self::Node { def, .. } => def.category,
            Self::Function { .. } => "Functions",
            Self::Comment => "Utility",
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
        }
        .to_lowercase();
        query.to_lowercase().split_whitespace().all(|word| haystack.contains(word))
    }
}

pub struct MaterialEditor {
    pub(super) focus: FocusHandle,
    pub doc: Document,
    /// Schermo = grafo × zoom + pan (dal canto del canvas).
    pub(super) pan: [f32; 2],
    pub(super) zoom: f32,
    pub(super) canvas: Rc<Cell<Bounds<Pixels>>>,
    pub(super) drag: Option<Drag>,
    pub(super) menu: Option<NodeMenu>,
    /// Il color picker aperto e dove sta nella finestra.
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
    /// Il campione premuto: se il nodo non si trascina, si apre il picker.
    pressed_swatch: Option<NodeId>,
    fields: Fields<Target>,
    side_tab: SideTab,
    palette_query: String,
    pub(super) preview: Preview,
    /// Le modifiche vanno subito alle mesh della scena che usano il materiale.
    live: bool,
    live_sent: Option<u64>,
    live_pending: bool,
    toast: Option<(SharedString, bool, Instant)>,
    /// La vista va inquadrata sul grafo al primo disegno.
    needs_frame: bool,
    /// L'ultimo punto del mouse sul canvas, nel grafo (dove si incolla).
    pub(super) cursor: layout::Point,
    ron: (u64, String),
    window: Option<gpui::WindowId>,
    _observers: Vec<Subscription>,
}

impl MaterialEditor {
    pub fn new(doc: Document, cx: &mut Context<Self>) -> Self {
        let project = ProjectState::global(cx);
        let session = Session::global(cx);
        let observers = vec![
            // Un reimport può aver cambiato le funzioni chiamate dal grafo.
            cx.observe(&project, |this, _, cx| {
                this.doc.reload_functions();
                cx.notify();
            }),
            // Il gioco è ripartito: la versione dal vivo va rimandata.
            cx.observe(&session, |this, session, cx| {
                if session.read(cx).client().is_none() && this.live_sent.is_some() {
                    this.live_sent = None;
                    cx.notify();
                }
            }),
        ];
        Self {
            focus: cx.focus_handle(),
            doc,
            pan: [0., 0.],
            zoom: 1.,
            canvas: Rc::new(Cell::new(Bounds::default())),
            drag: None,
            menu: None,
            picker: None,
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

    /// Il testo RON del grafo, ricalcolato solo quando cambia.
    fn graph_ron(&mut self) -> String {
        if self.ron.0 != self.doc.revision {
            self.ron = (self.doc.revision, self.doc.graph.to_ron());
        }
        self.ron.1.clone()
    }

    // ----- coordinate ------------------------------------------------------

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

    /// Inquadra i nodi dati (tutti, se l'insieme è vuoto).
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
        // Tutto il grafo, ma non così lontano da non leggere più i nodi: un
        // grafo grande si apre leggibile, centrato su Material Output.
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

    /// Porta un nodo al centro della vista (dalla lista dei problemi).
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

    // ----- salvataggio e dal vivo -----------------------------------------

    /// Salva il grafo nel suo file. `false` se la scrittura fallisce.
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
                // Il watcher del progetto reimporta il file e il gioco lo ricarica.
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

    /// Torna al file com'era all'ultimo salvataggio (si può annullare).
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.doc.revert();
        self.toast(tr("Reverted to the saved file"), false, cx);
    }

    /// Manda al gioco il grafo com'è ora, al posto del file (se "Live" è acceso).
    fn push_live(&mut self, cx: &mut Context<Self>) {
        if self.live_pending {
            return;
        }
        let wanted = self.live.then_some(self.doc.revision);
        if self.live_sent == wanted || (wanted.is_none() && self.live_sent.is_none()) {
            return;
        }
        // Un grafo con errori non si manda: nella scena resta l'ultima versione buona.
        if self.live && self.doc.errors() > 0 {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let request = protocol::SetLive { path: self.doc.path.clone(), graph: self.live.then(|| self.graph_ron()), instance: None };
        self.live_pending = true;
        cx.spawn(async move |this, cx| {
            // Un invio alla volta: le modifiche arrivate intanto partono insieme dopo.
            let result = cx
                .background_executor()
                .spawn(async move { client.call(protocol::methods::SET_LIVE, Some(serde_json::to_value(&request)?)).map(|_| ()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.live_pending = false;
                if result.is_ok() {
                    this.live_sent = wanted;
                }
                // Nel frattempo il grafo può essere cambiato ancora.
                cx.notify();
            });
        })
        .detach();
    }

    /// Chiusa la scheda: il gioco torna al file.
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

    /// Assegna il materiale alle entità selezionate nella scena.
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

    // ----- comandi ---------------------------------------------------------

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

    fn toggle_preview_of_selection(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<NodeId> = self
            .doc
            .selection
            .iter()
            .copied()
            .filter(|id| self.doc.graph.node(*id).is_some_and(|node| node.kind != nodes::MATERIAL_OUTPUT && !layout::is_reroute(node)))
            .collect();
        if targets.is_empty() {
            return;
        }
        let turn_on = !targets.iter().all(|id| self.doc.graph.node(*id).is_some_and(|node| node.preview));
        let shown = self.doc.graph.nodes.iter().filter(|node| node.preview).count();
        if turn_on && shown + targets.len() > MAX_THUMBNAILS {
            self.toast(trf("At most {count} node previews at a time", &[("count", &MAX_THUMBNAILS)]), true, cx);
            return;
        }
        self.doc.edit("Toggle Node Preview", |graph| {
            for id in &targets {
                if let Some(node) = graph.node_mut(*id) {
                    node.preview = turn_on;
                }
            }
        });
        cx.notify();
    }

    // ----- ricerca dei nodi ------------------------------------------------

    /// Le funzioni di materiale del progetto (non quella aperta: chiamerebbe se stessa).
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

    /// Le voci della ricerca: filtrate per testo e, con un filo in mano, per tipo.
    pub(super) fn menu_entries(&self, query: &str, wire: Option<&(PinRef, bool)>, cx: &App) -> Vec<MenuEntry> {
        let mut entries: Vec<MenuEntry> = match wire {
            Some((pin, output)) => self.doc.compatible_nodes(pin, *output).into_iter().map(|(def, pin)| MenuEntry::Node { def, pin: Some(pin) }).collect(),
            None => {
                let function_graph = self.is_function();
                let mut entries: Vec<MenuEntry> = nodes::all()
                    .iter()
                    .filter(|def| def.kind != nodes::FUNCTION_CALL && def.kind != nodes::MATERIAL_OUTPUT)
                    // Ingressi e uscite di funzione solo nelle funzioni.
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
        entries.retain(|entry| entry.matches(query));
        // Con una ricerca: prima i titoli che cominciano col testo.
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
            MenuEntry::Node { def, pin } => (self.doc.add_node(def.kind, at), pin.clone()),
            MenuEntry::Function { path, .. } => {
                let node = self.doc.add_function_call(path, at);
                // Con un filo in mano si collega alla prima uscita della funzione.
                let pin = self.doc.pins.get(&node).and_then(|pins| pins.outputs.first()).map(|(name, _, _)| name.clone());
                (node, pin)
            }
        };
        if let (Some((wire, output)), Some(pin)) = (menu.wire, pin) {
            let result = if output { self.doc.connect(wire, PinRef::new(node, &pin)) } else { self.doc.connect(PinRef::new(node, &pin), wire) };
            if let Err(problem) = result {
                self.toast(tr_dyn(&problem), true, cx);
            }
            // Il nodo nasce con il pin collegato sotto il cursore.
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

    /// Un nodo dalla libreria a destra: nasce al centro della vista.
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
        }
        cx.notify();
    }

    // ----- mouse sul canvas ------------------------------------------------

    fn canvas_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.menu.is_some() {
            self.close_menu(window, cx);
        }
        let p = self.to_graph(event.position);
        self.cursor = p;
        if matches!(event.button, MouseButton::Right | MouseButton::Middle) {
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
                    // Un ingresso già collegato: si stacca il filo e lo si porta altrove.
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
                if !additive {
                    self.doc.selection.clear();
                }
                self.drag = Some(Drag::Select { start: p, current: p, add: additive });
            }
        }
        cx.notify();
    }

    fn double_click(&mut self, id: NodeId, cx: &mut Context<Self>) {
        // Doppio click su una chiamata a funzione: apre la funzione.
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
        let p = self.to_graph(event.position);
        self.cursor = p;
        let zoom = self.zoom;
        let Some(drag) = self.drag.as_mut() else { return };
        match drag {
            Drag::Pan { start_mouse, start_pan, moved, .. } => {
                let (dx, dy) = (f32::from(event.position.x - start_mouse.x), f32::from(event.position.y - start_mouse.y));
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
                let snap = (!event.modifiers.control).then_some(SNAP);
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
                let (dx, dy) = (f32::from(event.position.x - last.x), f32::from(event.position.y - last.y));
                *last = event.position;
                self.preview.orbit(dx, dy);
            }
        }
        cx.notify();
    }

    pub(super) fn drag_end(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        match drag {
            Drag::Pan { moved, button, start_mouse, .. } => {
                if button != event.button {
                    self.drag = Some(Drag::Pan { start_mouse, start_pan: self.pan, moved, button });
                    return;
                }
                // Destro senza trascinare: la ricerca dei nodi.
                if !moved && button == MouseButton::Right {
                    let origin = self.canvas.get().origin;
                    self.open_menu(point(event.position.x - origin.x, event.position.y - origin.y), None, window, cx);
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
                // Solo ora pin e validazione (uno spostamento non li cambia, ma il salvataggio sì).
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
                        // Nel vuoto: la ricerca dei nodi compatibili col filo.
                        let origin = self.canvas.get().origin;
                        self.open_menu(point(event.position.x - origin.x, event.position.y - origin.y), Some((from, output)), window, cx);
                    }
                    _ => {}
                }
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
        // Il punto sotto il cursore resta dov'è.
        let origin = self.canvas.get().origin;
        self.pan = [f32::from(event.position.x - origin.x) - before[0] * self.zoom, f32::from(event.position.y - origin.y) - before[1] * self.zoom];
        cx.notify();
    }

    // ----- colori ----------------------------------------------------------

    /// Apre il color picker sul valore di `target`, accanto a `at` (nella finestra).
    pub fn open_picker(&mut self, target: Target, value: &Value, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rgba) = fields::as_rgba(value) else { return };
        let picker = cx.new(|cx| ColorPicker::new(rgba, !matches!(value, Value::Vec3(_)), cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let (like, written) = (value.clone(), target.clone());
        let subscription = cx.subscribe_in(&picker, window, move |this, _, event: &PickerEvent, window, cx| {
            match event {
                // Un solo passo di annulla per tutto il trascinamento.
                PickerEvent::Begin => this.doc.checkpoint("Edit Color"),
                PickerEvent::Change(rgba) => {
                    let value = fields::with_rgba(&like, *rgba);
                    this.doc.edit_live(|graph| match &written {
                        Target::Prop { node, name, .. } => graph.set_prop(*node, name, value),
                        Target::Input { node, pin, .. } => graph.set_input(*node, pin, value),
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

    /// Apre il picker del campione disegnato su un nodo.
    fn open_node_picker(&mut self, node: NodeId, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.doc.graph.node(node) else { return };
        let Some(name) = layout::color_prop(&node.kind) else { return };
        let Some(value) = node.props.get(name).cloned() else { return };
        // Sotto il campione, così si vede cambiare.
        let at = match layout::swatch_rect(node) {
            Some((origin, size)) => {
                let corner = self.to_screen([node.pos[0] + origin[0], node.pos[1] + origin[1] + size[1]]);
                point(corner.x + self.canvas.get().origin.x - px(14.), corner.y + self.canvas.get().origin.y)
            }
            None => at,
        };
        self.open_picker(Target::Prop { node: node.id, name: name.to_owned(), index: 0 }, &value, at, window, cx);
    }

    /// Un colore scritto come 0–255 (255, 0, 0): una riga che lo porta nella
    /// scala giusta con un click.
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

    // ----- pannelli --------------------------------------------------------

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
            // Il messaggio sparisce da solo.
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
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(button("mat-save", if dirty { tr("● Save") } else { tr("Save") }, dirty, cx, |this, _, cx| {
                this.save(cx);
            }))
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
            .child(button("mat-node-preview", tr("◉ Node Preview"), false, cx, |this, _, cx| this.toggle_preview_of_selection(cx)))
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
        div().px_2().py_1().bg(rgb(0x2a2a2a)).border_b_1().border_color(rgb(ui::BORDER)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(title)
    }

    fn row(label: impl Into<SharedString>, editor: AnyElement) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(2.))
            .child(div().w(px(92.)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().whitespace_nowrap().child(label.into()))
            .child(editor)
    }

    /// L'editor di un valore: numeri, bool, testo, scelta, texture, funzione.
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
                let placeholder = match kind {
                    PropKind::Texture => "textures/name.png",
                    PropKind::Function => "materials/functions/name.oxmatfn",
                    _ => "",
                };
                let field = fields::text_field(self, key, current, placeholder, target(0), window, cx);
                // Texture e funzioni si scelgono anche dall'elenco del progetto.
                let wanted = match (value, kind) {
                    (Value::Texture(_), _) | (_, PropKind::Texture) => Some(oxide_project::AssetKind::Texture),
                    (_, PropKind::Function) => Some(oxide_project::AssetKind::MaterialFunction),
                    _ => None,
                };
                let Some(wanted) = wanted else { return field };
                let candidates: Vec<String> = {
                    let state = ProjectState::global(cx).read(cx);
                    state.current.as_ref().map_or_else(Vec::new, |open| {
                        open.db.assets.values().filter(|record| record.kind == wanted && record.path != self.doc.path).map(|record| record.path.clone()).collect()
                    })
                };
                let mut list = div().flex().flex_col().gap_px().mt(px(2.));
                let needle = current.to_lowercase();
                let shown = candidates.iter().filter(|path| *path != current && (needle.is_empty() || path.to_lowercase().contains(&needle))).take(if current.is_empty() { 6 } else { 4 });
                for (index, path) in shown.enumerate() {
                    let (target, path) = (target(0), path.clone());
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("matpick|{key}|{index}")))
                            .px_1()
                            .rounded(px(3.))
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .cursor_pointer()
                            .hover(|row| row.bg(rgb(ui::ROW_HOVER)).text_color(rgb(ui::TEXT)))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(path.clone())
                            .on_click(cx.listener(move |this, _, window, cx| this.apply_field(&target, FieldEdit::Text(path.clone()), false, window, cx))),
                    );
                }
                div().flex_1().min_w(px(0.)).flex().flex_col().child(field).child(list).into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn details(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col();
        // Un commento selezionato.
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
        // Errori e avvisi del nodo.
        for diagnostic in self.doc.validation.errors_of(node.id) {
            let color = if diagnostic.severity == Severity::Error { ui::ERROR } else { ui::WARN };
            body = body.child(div().mx_2().my(px(2.)).px_2().py_1().rounded(px(3.)).bg(ui::with_alpha(color, 0.15)).text_xs().text_color(rgb(color)).child(tr_dyn(&diagnostic.message)));
        }
        if node.kind == nodes::MATERIAL_OUTPUT {
            body = body.child(self.settings_rows(window, cx));
        }
        // Proprietà.
        if let Some(def) = def {
            for prop in &def.props {
                // Il tipo del default di un Function Input segue il tipo scelto.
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
                body = body.child(Self::row(tr_dyn(prop.label), editor));
                if is_color {
                    body = body.children(self.byte_color_hint(node.id, prop.name, &value, cx));
                }
            }
        }
        // Valori dei pin non collegati.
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
            let Some(value) = node.inputs.get(&pin.name).cloned().or(default) else { continue };
            any_input = true;
            let (id, pin_name) = (node.id, pin.name.clone());
            let editor = self.value_editor(
                &format!("input|{}|{}", node.id, pin.name),
                &value,
                PropKind::Value,
                &[],
                fields::NumberOptions::default(),
                move |index| Target::Input { node: id, pin: pin_name.clone(), index },
                window,
                cx,
            );
            inputs = inputs.child(Self::row(tr_dyn(&pin.label), editor));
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

    /// Le impostazioni del materiale (o la descrizione della funzione).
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
        let mut rows = div()
            .flex()
            .flex_col()
            .child(Self::row(tr("Blend Mode"), blend.into_any_element()))
            .child(Self::row(tr("Shading"), shading.into_any_element()))
            .child(Self::row(tr("Faces"), two_sided.into_any_element()));
        if settings.blend == BlendMode::Masked {
            let options = fields::NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.004), ..Default::default() };
            let threshold = fields::number_field(self, "mask-threshold", f64::from(settings.opacity_mask_threshold), None, options, Target::MaskThreshold, window, cx);
            rows = rows.child(Self::row(tr("Mask Threshold"), threshold));
        }
        rows.into_any_element()
    }

    fn preview_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let side = 284.;
        let status = self.preview.status.clone();
        let picture: AnyElement = match (&self.preview.image, self.preview.connected) {
            (Some(image), _) => gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
            (None, false) => div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading…")).into_any_element(),
            (None, true) => div().p_4().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Rendering…")).into_any_element(),
        };
        let mut meshes = div().flex().gap_1();
        for (key, label) in preview::MESHES {
            meshes = meshes.child(ui::tool_button(
                SharedString::from(format!("mat-mesh-{key}")),
                tr_dyn(label),
                self.preview.mesh == key,
                cx.listener(move |this, _, _, cx| {
                    this.preview.set_mesh(key);
                    cx.notify();
                }),
            ));
        }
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
            .child(div().px_2().py_1().child(meshes))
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
            .child(div().id("mat-side-body").flex_1().min_h(px(0.)).overflow_y_scroll().child(body))
            .into_any_element()
    }

    fn parameters_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let parameters = self.doc.graph.parameters();
        if parameters.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("No parameters yet. Add a Scalar, Color or Texture Parameter node: instances can override it and the game can change it at runtime."))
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
                        .child(div().w(px(8.)).h(px(8.)).flex_none().rounded_full().bg(rgb(super::canvas::category_color(category))))
                        .child(div().flex_none().child(tr_dyn(&entry.title())))
                        .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(rgb(0x6a6a6a)).child(tr_dyn(&entry.description())))
                        .on_click(cx.listener(move |this, _, _, cx| this.add_from_palette(picked.clone(), cx))),
                );
            }
        }
        body.into_any_element()
    }

    fn problems_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col();
        // Gli errori dello shader li vede solo il gioco, quando compila il WESL.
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
        // Durante un trascinamento il checkpoint è già stato preso.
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
                // Il default di un Function Input ha il tipo scelto nel nodo.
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
            .filter(|node| node.preview)
            .filter_map(|node| self.doc.pins.get(&node.id)?.outputs.first().map(|(pin, _, _)| (node.id, pin.clone())))
            .take(MAX_THUMBNAILS)
            .collect();
        // Una funzione non ha Material Output: si mostra la sua prima uscita, senza luce.
        let graph = if self.is_function() { function_preview_graph(&self.doc.graph) } else { self.graph_ron() };
        PreviewSource { session: self.doc.path.clone(), graph: Some(graph), instance: None, nodes }
    }
}

/// Il grafo di una funzione come materiale, per l'anteprima: la prima uscita
/// collegata a Emissive di un Material Output aggiunto in fondo.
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
    for node in &mut graph.nodes {
        node.preview = false;
    }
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
        // In un'altra finestra (documento staccato) le caselle di testo si rifanno.
        let window_id = window.window_handle().window_id();
        if self.window != Some(window_id) {
            self.window = Some(window_id);
            self.fields = Fields::default();
            self.menu = None;
            self.picker = None;
        }
        if self.needs_frame {
            self.frame(false);
        }
        super::set_dirty(&self.doc.path, self.doc.is_dirty(), cx);
        preview::tick(self, window, cx);
        self.push_live(cx);
        // Le caselle dei nodi non più selezionati si buttano.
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
        let dragging = self.drag.is_some();
        let scrubbing = self.fields.scrubbing();
        let menu_open = self.menu.is_some();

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
            .on_action(cx.listener(|this, _: &actions::GraphNodePreview, _, cx| this.toggle_preview_of_selection(cx)))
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
                            .child(div().id("mat-details").flex_1().min_h(px(0.)).overflow_y_scroll().child(details)),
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
                            .child(graph_canvas),
                    )
                    .child(side),
            )
            .children(self.picker.as_ref().map(|(picker, at, _)| picker_overlay(picker.clone(), *at)))
            // Durante un trascinamento il mouse si segue in tutta la finestra.
            .when(dragging, |root| {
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
            .when(scrubbing, |root| root.child(fields::scrub_listeners(cx)))
    }
}

/// Il picker sopra tutto il resto, dentro la finestra.
pub fn picker_overlay(picker: Entity<ColorPicker>, at: Point<Pixels>) -> impl IntoElement {
    gpui::deferred(gpui::anchored().position(point(at.x + px(14.), at.y + px(10.))).snap_to_window_with_margin(px(8.)).child(picker)).with_priority(2)
}

/// Il colore di un tipo di pin.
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

/// Una riga di testo per il valore di un pin non collegato ("0.5", "(1, 0, 0)").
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
        let compiled = compile(&graph, &NoFunctions, &CompileOptions::default()).expect("compila");
        assert_eq!(compiled.settings.shading, ShadingModel::Unlit);
        assert!(compiled.body.contains("oxmat_fresnel"));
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
