//! Reference Viewer: the graph of what uses an asset and what it uses, like
//! another engine's. The chosen node sits in the centre; on the left what uses it
//! (other assets, level entities, game code, the project settings), on the
//! right what it uses. Arrows go from the user to the used, so always
//! to the right.
//!
//! It opens from the Content Browser (*Show References*) and from the
//! Outliner (for an entity: its assets). Double click on a node brings it
//! to the centre; right click opens, shows in the Content Browser or selects
//! the entity. The references index is computed in the background
//! ([`crate::references`]).

use super::{PanelKind, Panels, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::project::{OpenProject, ProjectState, kind_label};
use crate::references::{AssetInfo, GraphOptions, IndexInput, RefGraph, RefNode, ReferenceIndex, title};
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder,
    Pixels, Point, Render, ScrollEvent, SharedString, Window, anchored, canvas, deferred, div, point, prelude::*, px, rgb,
};
use gpui_component::dock::BasePanel;
use oxide_project::{AssetDatabase, AssetKind, Manifest};
use crate::icons::EntityIcon;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// Sizes in graph units.
const NODE_W: f32 = 236.;
const NODE_H: f32 = 52.;
const COLUMN: f32 = NODE_W + 120.;
const ROW: f32 = NODE_H + 22.;
const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 2.0;
/// Below this zoom the text is no longer readable: only the boxes are drawn.
const TEXT_ZOOM: f32 = 0.45;

const EDGE: u32 = 0x6c6c6c;
const EDGE_LIT: u32 = 0x4aa3ff;

pub struct ReferenceViewerPanel {
    focus: FocusHandle,
    /// The nodes seen, for Back and Forward.
    history: Vec<RefNode>,
    at: usize,
    options: GraphOptions,
    index: Option<Arc<ReferenceIndex>>,
    building: bool,
    /// The graph computed for (node, options) from the current index.
    graph: Option<(RefNode, GraphOptions, Arc<RefGraph>)>,
    selected: Option<RefNode>,
    hovered: Option<RefNode>,
    pan: [f32; 2],
    zoom: f32,
    canvas: Rc<Cell<Bounds<Pixels>>>,
    needs_frame: bool,
    /// Dragging the view: (mouse position, pan) at the start.
    drag: Option<(Point<Pixels>, [f32; 2])>,
    menu: Option<(Point<Pixels>, RefNode)>,
    /// The database of the last index: if the project has a new one,
    /// the index is recomputed.
    indexed_db: Option<Arc<AssetDatabase>>,
    /// The Outliner icon of every entity, for the entity nodes.
    entity_icons: HashMap<u64, EntityIcon>,
}

impl ReferenceViewerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let project = ProjectState::global(cx);
        cx.observe(&project, |this, project, cx| {
            let db = project.read(cx).current.as_ref().map(|open| open.db.clone());
            let changed = match (&db, &this.indexed_db) {
                (Some(new), Some(old)) => !Arc::ptr_eq(new, old),
                (None, None) => false,
                _ => true,
            };
            if changed && !this.history.is_empty() {
                this.rebuild(cx);
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            history: Vec::new(),
            at: 0,
            options: GraphOptions::default(),
            index: None,
            building: false,
            graph: None,
            selected: None,
            hovered: None,
            pan: [0., 0.],
            zoom: 1.,
            canvas: Rc::new(Cell::new(Bounds::default())),
            needs_frame: true,
            drag: None,
            menu: None,
            indexed_db: None,
            entity_icons: HashMap::new(),
        }
    }

    /// The node in the centre.
    pub fn current(&self) -> Option<&RefNode> {
        self.history.get(self.at)
    }

    /// Brings `node` to the centre, remembering where we came from.
    pub fn navigate(&mut self, node: RefNode, cx: &mut Context<Self>) {
        if self.current() == Some(&node) {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(node.clone());
        self.at = self.history.len() - 1;
        self.selected = Some(node);
        self.menu = None;
        self.needs_frame = true;
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.at > 0 {
            self.at -= 1;
            self.selected = self.current().cloned();
            self.needs_frame = true;
            cx.notify();
        }
    }

    fn forward(&mut self, cx: &mut Context<Self>) {
        if self.at + 1 < self.history.len() {
            self.at += 1;
            self.selected = self.current().cloned();
            self.needs_frame = true;
            cx.notify();
        }
    }

    pub fn options(&self) -> &GraphOptions {
        &self.options
    }

    pub fn set_options(&mut self, options: GraphOptions, cx: &mut Context<Self>) {
        if options != self.options {
            self.options = options;
            self.needs_frame = true;
            cx.notify();
        }
    }

    pub fn is_building(&self) -> bool {
        self.building
    }

    /// Recomputes the references index: project assets, game code and
    /// level entities (asked to the game, if connected).
    pub fn rebuild(&mut self, cx: &mut Context<Self>) {
        let prepared = {
            let state = ProjectState::global(cx).read(cx);
            state.current.as_ref().map(|open| (IndexJob::new(open, state.start_level().map(str::to_owned), Session::global(cx).read(cx)), open.db.clone()))
        };
        let Some((job, db)) = prepared else { return };
        self.indexed_db = Some(db);
        let client = Session::global(cx).read(cx).client();
        self.building = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let level = client
                .and_then(|client| client.call(oxide_protocol::editing::methods::LEVEL_ASSETS, None).ok())
                .and_then(|value| serde_json::from_value::<oxide_protocol::editing::LevelAssets>(value).ok());
            Arc::new(ReferenceIndex::build(job.input(level)))
        });
        cx.spawn(async move |this, cx| {
            let index = task.await;
            let _ = this.update(cx, |this, cx| {
                this.index = Some(index);
                this.graph = None;
                this.building = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// The graph around the current node, recomputed only if something changes.
    pub fn graph(&mut self) -> Option<Arc<RefGraph>> {
        let focus = self.current()?.clone();
        let index = self.index.clone()?;
        if let Some((node, options, graph)) = &self.graph
            && *node == focus
            && *options == self.options
        {
            return Some(graph.clone());
        }
        let graph = Arc::new(index.neighborhood(&focus, &self.options));
        self.graph = Some((focus, self.options.clone(), graph.clone()));
        Some(graph)
    }

    pub fn index(&self) -> Option<&Arc<ReferenceIndex>> {
        self.index.as_ref()
    }

    // ----- coordinates -------------------------------------------------------

    fn to_screen(&self, p: [f32; 2]) -> Point<Pixels> {
        point(px(p[0] * self.zoom + self.pan[0]), px(p[1] * self.zoom + self.pan[1]))
    }

    fn to_graph(&self, position: Point<Pixels>) -> [f32; 2] {
        let origin = self.canvas.get().origin;
        [(f32::from(position.x - origin.x) - self.pan[0]) / self.zoom, (f32::from(position.y - origin.y) - self.pan[1]) / self.zoom]
    }

    /// Frames the whole graph; if it is large, stays readable around the centre.
    fn frame(&mut self, graph: &RefGraph) {
        let size = self.canvas.get().size;
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        if width < 50. || height < 50. {
            return;
        }
        let (mut min, mut max) = ([f32::MAX; 2], [f32::MIN; 2]);
        for placed in &graph.nodes {
            let [x, y] = node_origin(placed.column, placed.row, placed.rows);
            min = [min[0].min(x), min[1].min(y - 28.)];
            max = [max[0].max(x + NODE_W), max[1].max(y + NODE_H + 28.)];
        }
        if min[0] > max[0] {
            return;
        }
        let margin = 40.;
        let fit = ((width - margin * 2.) / (max[0] - min[0])).min((height - margin * 2.) / (max[1] - min[1]));
        self.zoom = fit.clamp(0.5, 1.);
        // The centre of the graph is the chosen node (0, 0) if it does not all fit.
        let centre = if fit >= 0.5 { [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5] } else { [NODE_W * 0.5, NODE_H * 0.5] };
        self.pan = [width * 0.5 - centre[0] * self.zoom, height * 0.5 - centre[1] * self.zoom];
        self.needs_frame = false;
    }

    fn node_at(&self, graph: &RefGraph, position: Point<Pixels>) -> Option<RefNode> {
        let [x, y] = self.to_graph(position);
        graph
            .nodes
            .iter()
            .find(|placed| {
                let [nx, ny] = node_origin(placed.column, placed.row, placed.rows);
                x >= nx && x <= nx + NODE_W && y >= ny && y <= ny + NODE_H
            })
            .map(|placed| placed.node.clone())
    }

    // ----- input -------------------------------------------------------------

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(graph) = self.graph() else { return };
        let hit = self.node_at(&graph, event.position);
        match (event.button, hit) {
            (MouseButton::Left, Some(node)) => {
                if event.click_count >= 2 {
                    self.navigate(node, cx);
                } else {
                    self.selected = Some(node);
                }
            }
            (MouseButton::Right, Some(node)) => {
                self.selected = Some(node.clone());
                self.menu = Some((event.position, node));
            }
            _ => {
                if event.button == MouseButton::Left {
                    self.selected = None;
                }
                self.drag = Some((event.position, self.pan));
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some((start, pan)) = self.drag {
            if event.pressed_button.is_none() {
                self.drag = None;
            } else {
                self.pan = [pan[0] + f32::from(event.position.x - start.x), pan[1] + f32::from(event.position.y - start.y)];
                cx.notify();
                return;
            }
        }
        let hovered = self.graph().and_then(|graph| self.node_at(&graph, event.position));
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
        if delta == 0. {
            return;
        }
        let before = self.to_graph(event.position);
        self.zoom = (self.zoom * 1.0015f32.powf(delta * 3.)).clamp(MIN_ZOOM, MAX_ZOOM);
        let origin = self.canvas.get().origin;
        self.pan = [f32::from(event.position.x - origin.x) - before[0] * self.zoom, f32::from(event.position.y - origin.y) - before[1] * self.zoom];
        cx.notify();
    }

    // ----- drawing -----------------------------------------------------------

    fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_back = self.at > 0;
        let can_forward = self.at + 1 < self.history.len();
        let focus = self.current().cloned();
        let options = self.options.clone();
        let stepper = |id: &'static str, label: SharedString, value: usize, tip: SharedString, set: fn(&mut GraphOptions, usize), cx: &mut Context<Self>| {
            let options = options.clone();
            let less = options.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .tooltip(ui::tooltip(tip))
                .child(div().text_color(rgb(ui::LABEL)).child(label))
                .child(ui::tool_button((id, 0usize), "−", false, cx.listener(move |this, _, _, cx| {
                    let mut options = less.clone();
                    set(&mut options, value.saturating_sub(1).max(1));
                    this.set_options(options, cx);
                })))
                .child(div().w(px(14.)).text_center().child(value.to_string()))
                .child(ui::tool_button((id, 1usize), "+", false, cx.listener(move |this, _, _, cx| {
                    let mut options = options.clone();
                    set(&mut options, (value + 1).min(6));
                    this.set_options(options, cx);
                })))
        };
        let toggle = |id: &'static str, label: SharedString, checked: bool, tip: SharedString, flip: fn(&mut GraphOptions), cx: &mut Context<Self>| {
            let options = options.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_1()
                .text_xs()
                .cursor_pointer()
                .tooltip(ui::tooltip(tip))
                .child(ui::checkbox((id, 0usize), checked))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut options = options.clone();
                    flip(&mut options);
                    this.set_options(options, cx);
                }))
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .bg(rgb(ui::HEADER_BG))
            .child(
                ui::icon_button("refs-back", "arrow-left", None, false, cx.listener(|this, _, _, cx| this.back(cx)))
                    .when(!can_back, |this| this.opacity(0.4))
                    .tooltip(ui::tooltip(tr("Back"))),
            )
            .child(
                ui::icon_button("refs-forward", "arrow-right", None, false, cx.listener(|this, _, _, cx| this.forward(cx)))
                    .when(!can_forward, |this| this.opacity(0.4))
                    .tooltip(ui::tooltip(tr("Forward"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .when_some(focus.as_ref(), |this, node| {
                        let (icon, color) = node_icon(node, self.index.as_deref(), &self.entity_icons);
                        this.child(crate::icons::icon(icon, color, 14.)).child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).whitespace_nowrap().child(title(node)))
                    }),
            )
            .child(div().flex_1())
            .child(stepper(
                "refs-users",
                tr("Referencers"),
                self.options.referencers,
                tr("How many steps of users to show on the left."),
                |options, value| options.referencers = value,
                cx,
            ))
            .child(stepper(
                "refs-uses",
                tr("Dependencies"),
                self.options.dependencies,
                tr("How many steps of dependencies to show on the right."),
                |options, value| options.dependencies = value,
                cx,
            ))
            .child(toggle(
                "refs-level",
                tr("Level"),
                self.options.level,
                tr("Show the entities of the open level that use an asset."),
                |options| options.level = !options.level,
                cx,
            ))
            .child(toggle(
                "refs-code",
                tr("Code"),
                self.options.code,
                tr("Show the game's source files and the project settings that name an asset."),
                |options| options.code = !options.code,
                cx,
            ))
            .child(
                ui::icon_button("refs-refresh", "restart", None, self.building, cx.listener(|this, _, _, cx| this.rebuild(cx)))
                    .tooltip(ui::tooltip(tr("Find the references again"))),
            )
            .child(
                ui::icon_button("refs-fit", "viewport", None, false, cx.listener(|this, _, _, cx| {
                    this.needs_frame = true;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Frame the whole graph"))),
            )
            .into_any_element()
    }

    fn render_graph(&mut self, graph: &RefGraph, window: &mut Window) -> AnyElement {
        if self.needs_frame {
            self.frame(graph);
            // The canvas does not have its size yet (first paint): it is
            // framed on the next one.
            if self.needs_frame {
                window.request_animation_frame();
            }
        }
        let zoom = self.zoom;
        let show_text = zoom >= TEXT_ZOOM;
        let lit = self.hovered.clone().or_else(|| self.selected.clone());
        let focus = self.current().cloned();
        let index = self.index.clone();

        // The arrows, under the nodes: from the right edge of the user to
        // the left edge of the used.
        let mut curves: Vec<([Point<Pixels>; 4], bool)> = Vec::new();
        for &(from, to) in &graph.edges {
            let (a, b) = (&graph.nodes[from], &graph.nodes[to]);
            let [ax, ay] = node_origin(a.column, a.row, a.rows);
            let [bx, by] = node_origin(b.column, b.row, b.rows);
            let start = [ax + NODE_W, ay + NODE_H * 0.5];
            let end = [bx - 9., by + NODE_H * 0.5];
            let bend = ((end[0] - start[0]) * 0.5).max(40.);
            let curve = [start, [start[0] + bend, start[1]], [end[0] - bend, end[1]], end].map(|p| self.to_screen(p));
            let highlighted = lit.as_ref().is_some_and(|node| *node == a.node || *node == b.node);
            curves.push((curve, highlighted));
        }
        curves.sort_by_key(|(_, highlighted)| *highlighted);
        let bounds_cell = self.canvas.clone();
        let edges = canvas(
            move |bounds, _, _| bounds_cell.set(bounds),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let origin = bounds.origin;
                let at = |p: Point<Pixels>| point(origin.x + p.x, origin.y + p.y);
                for (curve, highlighted) in &curves {
                    let color = if *highlighted { EDGE_LIT } else { EDGE };
                    let mut line = PathBuilder::stroke(px(if *highlighted { 2.4 } else { 1.6 } * zoom.clamp(0.6, 1.4)));
                    line.move_to(at(curve[0]));
                    line.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = line.build() {
                        window.paint_path(path, rgb(color));
                    }
                    // The head, pointing at the used one.
                    let tip = at(curve[3]);
                    let size = 9. * zoom.clamp(0.6, 1.4);
                    let mut head = PathBuilder::fill();
                    head.move_to(point(tip.x + px(size), tip.y));
                    head.line_to(point(tip.x, tip.y - px(size * 0.55)));
                    head.line_to(point(tip.x, tip.y + px(size * 0.55)));
                    head.close();
                    if let Ok(path) = head.build() {
                        window.paint_path(path, rgb(color));
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut layer = div().absolute().top_0().left_0().size_full().child(edges);

        // The column headers.
        let mut columns: Vec<(i32, usize)> = Vec::new();
        for placed in &graph.nodes {
            if !columns.iter().any(|(column, _)| *column == placed.column) {
                columns.push((placed.column, placed.rows));
            }
        }
        if show_text {
            for (column, rows) in &columns {
                if *column == 0 {
                    continue;
                }
                let [x, y] = node_origin(*column, 0, *rows);
                let at = self.to_screen([x, y - 26.]);
                let steps = column.unsigned_abs();
                let label: SharedString = match (*column < 0, steps) {
                    (true, 1) => tr("Referenced by"),
                    (true, _) => trf("Referenced by ({steps} steps)", &[("steps", &steps.to_string())]).into(),
                    (false, 1) => tr("Uses"),
                    (false, _) => trf("Uses ({steps} steps)", &[("steps", &steps.to_string())]).into(),
                };
                layer = layer.child(
                    div()
                        .absolute()
                        .left(at.x)
                        .top(at.y)
                        .w(px(NODE_W * zoom))
                        .text_size(px(11. * zoom.max(0.8)))
                        .text_color(rgb(ui::TEXT_DIM))
                        .whitespace_nowrap()
                        .child(label),
                );
            }
        }

        // The nodes.
        for placed in &graph.nodes {
            let [x, y] = node_origin(placed.column, placed.row, placed.rows);
            let at = self.to_screen([x, y]);
            let (icon, color) = node_icon(&placed.node, index.as_deref(), &self.entity_icons);
            let is_focus = focus.as_ref() == Some(&placed.node);
            let is_selected = self.selected.as_ref() == Some(&placed.node);
            let is_hovered = self.hovered.as_ref() == Some(&placed.node);
            let border = if is_selected {
                0xffffff
            } else if is_focus {
                ui::ACCENT
            } else if is_hovered {
                0x6a6a6a
            } else {
                0x3a3a3a
            };
            let subtitle = subtitle(&placed.node, index.as_deref());
            layer = layer.child(
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(px(NODE_W * zoom))
                    .h(px(NODE_H * zoom))
                    .flex()
                    .overflow_hidden()
                    .rounded(px(5. * zoom))
                    .border(px(if is_focus || is_selected { 2. } else { 1. }))
                    .border_color(rgb(border))
                    .bg(rgb(if is_focus { 0x23364a } else { 0x2a2a2a }))
                    .shadow_md()
                    .child(div().w(px(5. * zoom)).h_full().bg(rgb(color)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .items_center()
                            .gap(px(8. * zoom))
                            .px(px(8. * zoom))
                            .child(crate::icons::icon(icon, color, 22. * zoom))
                            .when(show_text, |this| {
                                this.child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(px(13. * zoom))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgb(0xececec))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(title(&placed.node)),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11. * zoom))
                                                .text_color(rgb(ui::TEXT_DIM))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(subtitle),
                                        ),
                                )
                            }),
                    ),
            );
        }

        // How many nodes do not fit in a column.
        for (column, hidden) in &graph.hidden {
            let rows = columns.iter().find(|(c, _)| c == column).map_or(0, |(_, rows)| *rows);
            let [x, y] = node_origin(*column, rows, rows + 1);
            let at = self.to_screen([x, y]);
            layer = layer.child(
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(px(NODE_W * zoom))
                    .text_size(px(12. * zoom.max(0.8)))
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(trf("+{count} more", &[("count", &hidden.to_string())])),
            );
        }
        layer.into_any_element()
    }

    fn render_menu(&self, position: Point<Pixels>, node: RefNode, cx: &mut Context<Self>) -> AnyElement {
        type Action = fn(&mut ReferenceViewerPanel, RefNode, &mut Context<ReferenceViewerPanel>);
        let mut items: Vec<(&'static str, SharedString, Action)> = Vec::new();
        if self.current() != Some(&node) {
            items.push(("references", tr("Show References"), |this, node, cx| this.navigate(node, cx)));
        }
        match &node {
            RefNode::Asset { .. } => {
                items.push(("open", tr("Open"), |_, node, cx| {
                    if let Some(path) = node.asset_path() {
                        let path = path.to_owned();
                        cx.defer(move |cx| crate::asset_actions::open_asset(&path, cx));
                    }
                }));
                items.push(("browse", tr("Show in Content Browser"), |_, node, cx| {
                    if let Some(path) = node.asset_path() {
                        crate::asset_actions::show_in_content_browser(path, cx);
                    }
                }));
            }
            RefNode::Code { .. } => items.push(("open", tr("Open"), |_, node, cx| {
                if let (RefNode::Code { path }, Some(game)) = (&node, game_dir(cx)) {
                    cx.open_with_system(&game.join(path));
                }
            })),
            RefNode::Entity { .. } => items.push(("outliner", tr("Select in Outliner"), |_, node, cx| {
                if let RefNode::Entity { id, .. } = node {
                    select_entity(id, cx);
                }
            })),
            RefNode::Project => {}
        }
        let mut list = div()
            .id("refs-menu")
            .occlude()
            .min_w(px(200.))
            .py_1()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        for (index, (icon, label, run)) in items.into_iter().enumerate() {
            let node = node.clone();
            list = list.child(
                div()
                    .id(("refs-menu-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)).text_color(rgb(0xffffff)))
                    .child(crate::icons::icon(icon, ui::TEXT, 13.))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.menu = None;
                        run(this, node.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        deferred(anchored().position(position).snap_to_window_with_margin(px(6.)).child(list)).into_any_element()
    }
}

/// The top left corner of a node: columns side by side, rows
/// centred around the chosen node.
fn node_origin(column: i32, row: usize, rows: usize) -> [f32; 2] {
    let offset = row as f32 - (rows as f32 - 1.) * 0.5;
    [column as f32 * COLUMN, offset * ROW]
}

/// Icon and colour of a node.
fn node_icon(node: &RefNode, index: Option<&ReferenceIndex>, entities: &HashMap<u64, EntityIcon>) -> (&'static str, u32) {
    match node {
        RefNode::Asset { path } => {
            let kind = index.and_then(|index| index.kind(path)).or_else(|| AssetKind::from_path(path));
            match kind {
                Some(kind) => (super::content_browser::kind_icon_name(kind), super::content_browser::kind_color(kind)),
                None => ("document", 0x9a9a9a),
            }
        }
        RefNode::Code { .. } => ("code", 0xdea584),
        RefNode::Entity { id, .. } => entities.get(id).map_or(("empty", 0x7a7a7a), |icon| (icon.svg_name(), icon.color())),
        RefNode::Project => ("startup", 0xb0a0d8),
    }
}

/// The second line of a node: the type, or where it is.
fn subtitle(node: &RefNode, index: Option<&ReferenceIndex>) -> SharedString {
    match node {
        RefNode::Asset { path } => {
            let kind = index.and_then(|index| index.kind(path)).or_else(|| AssetKind::from_path(path));
            let folder = path.rsplit_once('/').map(|(folder, _)| folder).unwrap_or("");
            let kind = kind.map(|kind| tr(kind_label(kind)).to_string()).unwrap_or_default();
            if folder.is_empty() { kind.into() } else { format!("{kind} · {folder}").into() }
        }
        RefNode::Code { path } => trf("Game code · {path}", &[("path", path)]).into(),
        RefNode::Entity { .. } => tr("Entity in the level"),
        RefNode::Project => tr("Start level (project settings)"),
    }
}

fn game_dir(cx: &App) -> Option<PathBuf> {
    ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.game_dir.clone().ok())
}

fn select_entity(id: u64, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| session.select(Some(id), cx));
    let workspace = Workspace::global(cx);
    cx.defer(move |cx| workspace.update(cx, |workspace, cx| workspace.show_panel_now(PanelKind::Outliner, cx)));
}

/// Brings the Reference Viewer to the front, centred on `node`, with a
/// fresh index (the assets or the level may have changed).
pub fn show_references(node: RefNode, cx: &mut App) {
    let panel = cx.global::<Panels>().reference_viewer.clone();
    panel.update(cx, |panel, cx| {
        panel.navigate(node, cx);
        panel.rebuild(cx);
    });
    let workspace = Workspace::global(cx);
    cx.defer(move |cx| workspace.update(cx, |workspace, cx| workspace.show_panel_now(PanelKind::ReferenceViewer, cx)));
}

/// The Reference Viewer of a level entity: its assets on the right.
pub fn show_entity_references(id: u64, name: String, cx: &mut App) {
    show_references(RefNode::Entity { id, name }, cx);
}

/// What is needed to build the index on another thread.
struct IndexJob {
    db: Arc<AssetDatabase>,
    manifest: Arc<Manifest>,
    content: PathBuf,
    game: Option<PathBuf>,
    start_level: Option<String>,
    actors: Vec<(String, String)>,
    instances: Vec<(u64, String, String)>,
}

impl IndexJob {
    fn new(open: &OpenProject, start_level: Option<String>, session: &Session) -> Self {
        let game = open.game_dir.clone().ok();
        let declared = |entry| Some((entry, crate::actors::source_of(entry, game.as_deref()?)?.0));
        Self {
            actors: session.actors.iter().filter_map(declared).map(|(entry, file)| (entry.actor.clone(), file)).collect(),
            instances: session.entities.iter().filter_map(|row| Some((row.id, row.name.clone().unwrap_or_default(), row.actor.clone()?))).collect(),
            db: open.db.clone(),
            manifest: open.manifest.clone(),
            content: open.content_dir(),
            game,
            start_level,
        }
    }

    fn input(&self, level: Option<oxide_protocol::editing::LevelAssets>) -> IndexInput {
        let assets = self
            .db
            .assets
            .values()
            .map(|record| AssetInfo {
                path: record.path.clone(),
                kind: record.kind,
                dependencies: record.dependencies.iter().filter_map(|guid| self.db.get(*guid).map(|dep| dep.path.clone())).collect(),
                text: names_assets(record.kind).then(|| crate::asset_actions::whole_text(&self.content, &record.path)).flatten(),
            })
            .collect();
        let mut code = Vec::new();
        if let Some(game) = &self.game {
            rust_files(&game.join("src"), &mut |file, text| {
                code.push((file.strip_prefix(game).unwrap_or(file).to_string_lossy().replace('\\', "/"), text.to_owned()));
            });
        }
        let entities = level
            .map(|level| {
                level
                    .entities
                    .into_iter()
                    .map(|entry| {
                        let mut assets: Vec<String> = entry.assets.iter().filter_map(|path| self.source_of(path)).collect();
                        assets.sort();
                        assets.dedup();
                        (entry.entity, entry.name, assets)
                    })
                    .filter(|(_, _, assets)| !assets.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        IndexInput { assets, code, start_level: self.start_level.clone(), entities, actors: self.actors.clone(), instances: self.instances.clone() }
    }

    /// The Content asset that a file loaded by the game comes from.
    fn source_of(&self, path: &str) -> Option<String> {
        if self.db.by_path(path).is_some() {
            return Some(path.to_owned());
        }
        let entry = self.manifest.entries.get(path)?;
        self.db.get(entry.source).map(|record| record.path.clone())
    }
}

/// The assets that name other assets in their text.
fn names_assets(kind: AssetKind) -> bool {
    use AssetKind::*;
    matches!(kind, Scene | Actor | Material | MaterialInstance | MaterialFunction | Effect | Ui | UiTheme | AnimGraph | AudioMixer | Terrain | Script)
}

fn rust_files(dir: &Path, visit: &mut dyn FnMut(&Path, &str)) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, visit);
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            visit(&path, &text);
        }
    }
}

panel_presentation!(ReferenceViewerPanel, PanelKind::ReferenceViewer);

impl BasePanel for ReferenceViewerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::ReferenceViewer.name()
    }
}

impl Render for ReferenceViewerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        {
            let rows = &Session::global(cx).read(cx).entities;
            let parents: std::collections::HashSet<u64> = rows.iter().filter_map(|row| row.parent).collect();
            self.entity_icons = rows.iter().map(|row| (row.id, crate::icons::classify(&row.kinds, parents.contains(&row.id)))).collect();
        }
        let toolbar = self.toolbar(cx);
        let graph = self.graph();
        let has_project = ProjectState::global(cx).read(cx).current.is_some();
        let message: Option<SharedString> = if !has_project {
            Some(tr("Open a project to see its references."))
        } else if self.history.is_empty() {
            Some(tr("Right-click an asset in the Content Browser, or an entity in the Outliner, and choose Show References."))
        } else if graph.is_none() {
            Some(tr("Finding references…"))
        } else {
            None
        };
        let body = match graph.as_deref() {
            Some(graph) if message.is_none() => self.render_graph(graph, window),
            _ => div().into_any_element(),
        };
        let menu = self.menu.clone().map(|(position, node)| self.render_menu(position, node, cx));
        // A lone node: say why, instead of leaving the graph empty.
        let lonely: Option<SharedString> = graph.as_deref().filter(|graph| graph.nodes.len() == 1 && message.is_none()).map(|_| match self.current() {
            Some(RefNode::Entity { .. }) => tr("This entity uses no asset of the project."),
            _ => tr("Nothing uses this, and it uses no other asset of the project."),
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::ReferenceViewer))
            .child(toolbar)
            .child(
                div()
                    .id("refs-canvas")
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .bg(rgb(0x1a1a1a))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.mouse_down(event, cx)))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, _, cx| this.mouse_down(event, cx)))
                    .on_mouse_down(MouseButton::Middle, cx.listener(|this, event: &MouseDownEvent, _, cx| this.mouse_down(event, cx)))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.mouse_move(event, cx)))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
                    .on_mouse_up(MouseButton::Right, cx.listener(|this, _, _, _| this.drag = None))
                    .on_mouse_up(MouseButton::Middle, cx.listener(|this, _, _, _| this.drag = None))
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.scroll(event, cx)))
                    .child(body)
                    .child(legend())
                    .when_some(lonely, |this, text| {
                        this.child(
                            div()
                                .absolute()
                                .bottom(px(48.))
                                .left_0()
                                .w_full()
                                .flex()
                                .justify_center()
                                .text_sm()
                                .text_color(rgb(ui::TEXT_DIM))
                                .child(text),
                        )
                    })
                    .when(self.building && message.is_none(), |this| {
                        this.child(div().absolute().top_2().right_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Updating…")))
                    })
                    .when_some(message, |this, text| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_6()
                                .text_sm()
                                .text_color(rgb(ui::TEXT_DIM))
                                .child(div().max_w(px(460.)).text_center().child(text)),
                        )
                    }),
            )
            .children(menu)
    }
}

/// How to read the arrows, at the bottom left.
fn legend() -> impl IntoElement {
    div()
        .absolute()
        .left_3()
        .bottom_2()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(4.))
        .bg(ui::with_alpha(0x101010, 0.8))
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .child(tr("Referenced by"))
        .child(div().text_color(rgb(EDGE_LIT)).child("──▶"))
        .child(div().text_color(rgb(ui::TEXT)).child(tr("Selected")))
        .child(div().text_color(rgb(EDGE_LIT)).child("──▶"))
        .child(tr("Uses"))
}
