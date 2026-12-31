//! The node canvas shared by the graph editors (materials, Live patches).
//!
//! An editor describes what it shows as a [`Scene`] (nodes with typed pins,
//! wires, comment boxes, decorations such as colour swatches, thumbnails,
//! live values and oscilloscopes) in graph units; this module draws it with a
//! [`Camera`] (zoom and pan), answers "what is under the mouse"
//! ([`Scene::hit_test`]) from the same geometry, and draws the node search
//! ([`search_menu`]). Interaction (what a click or a drag does) stays with
//! each editor, because it changes each editor's own document.
//!
//! GPUI has no transforms: every measure is multiplied by the zoom by hand.

use gpui_component::scroll::ScrollableElement as _;
use crate::i18n::{tr, tr_dyn};
use crate::ui;
use gpui::{
    AnyElement, Bounds, Context, Entity, Hsla, PathBuilder, Pixels, Point as ScreenPoint, RenderImage, ScrollEvent, SharedString, Window, canvas, div, fill,
    point, prelude::*, px, rgb, size,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

pub type Point = [f32; 2];

pub const HEADER: f32 = 26.;
pub const ROW: f32 = 22.;
pub const PADDING: f32 = 8.;
pub const REROUTE: f32 = 22.;
/// Radius within which a pin takes the mouse.
pub const PIN_GRAB: f32 = 10.;
pub const PIN_RADIUS: f32 = 5.;
pub const COMMENT_TITLE: f32 = 26.;
pub const COMMENT_HANDLE: f32 = 16.;
/// Between the arrows that join the same two nodes.
const ARROW_GAP: f32 = 18.;
/// Radius of the mark in the middle of an arrow.
const ARROW_MARK: f32 = 7.;
/// Distance within which a wire takes the mouse.
pub const LINK_GRAB: f32 = 6.;
pub const MIN_ZOOM: f32 = 0.15;
pub const MAX_ZOOM: f32 = 2.5;
/// Below this zoom the text of the nodes cannot be read: only the titles are drawn, of a size
/// that does not follow the zoom.
const TEXT_ZOOM: f32 = 0.55;
/// Below this one there is no room for the titles either.
const TITLE_ZOOM: f32 = 0.24;
pub const SELECTED: u32 = 0xf2a33a;
const NODE_BG: u32 = 0x2b2b2b;

// ---- Geometry -------------------------------------------------------------

/// The control points of the wire from an output (`from`) to an input (`to`).
pub fn link_curve(from: Point, to: Point) -> [Point; 4] {
    let reach = ((to[0] - from[0]).abs() * 0.5).clamp(30., 160.);
    [from, [from[0] + reach, from[1]], [to[0] - reach, to[1]], to]
}

pub fn bezier(curve: &[Point; 4], t: f32) -> Point {
    let u = 1. - t;
    let weights = [u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t];
    let mut point = [0.; 2];
    for (weight, control) in weights.iter().zip(curve) {
        point[0] += weight * control[0];
        point[1] += weight * control[1];
    }
    point
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f32 {
    let (abx, aby) = (b[0] - a[0], b[1] - a[1]);
    let length = abx * abx + aby * aby;
    let t = if length <= f32::EPSILON { 0. } else { (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / length).clamp(0., 1.) };
    let (dx, dy) = (p[0] - (a[0] + abx * t), p[1] - (a[1] + aby * t));
    (dx * dx + dy * dy).sqrt()
}

pub fn distance_to_curve(p: Point, curve: &[Point; 4]) -> f32 {
    const STEPS: usize = 24;
    let mut best = f32::MAX;
    let mut previous = curve[0];
    for step in 1..=STEPS {
        let current = bezier(curve, step as f32 / STEPS as f32);
        best = best.min(distance_to_segment(p, previous, current));
        previous = current;
    }
    best
}

pub fn inside(p: Point, origin: Point, size: Point) -> bool {
    p[0] >= origin[0] && p[1] >= origin[1] && p[0] <= origin[0] + size[0] && p[1] <= origin[1] + size[1]
}

// ---- Scene ----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Box,
    /// A small dot with pin `in` on the left half and `out` on the right.
    Reroute,
}

#[derive(Clone, Debug, Default)]
pub struct ScenePin {
    pub name: String,
    pub label: SharedString,
    pub color: u32,
    pub connected: bool,
    /// Row of the pin in the node (from 0).
    pub row: usize,
    /// Text after the label of an unconnected input (its value), and its colour.
    pub hint: Option<(SharedString, u32)>,
}

/// Something drawn inside a node, in node units from its corner.
#[derive(Clone)]
pub enum Decoration {
    /// A colour sample (with a "×N" label when brighter than white).
    Swatch { origin: Point, size: Point, color: Hsla, label: Option<SharedString> },
    /// A picture centred at the bottom of the node.
    Image { side: f32, image: Option<Arc<RenderImage>> },
    /// Lines of text (code).
    Text { origin: Point, text: SharedString, color: u32 },
    /// A labelled row with a value (a constant that no wire reaches).
    Row { row: usize, label: SharedString, value: SharedString, color: u32 },
    /// A bar at the bottom of the node: a live value.
    Meter { fraction: f32, label: SharedString, color: u32 },
    /// A horizontal gradient through colours evenly spaced (a colour ramp).
    Gradient { origin: Point, size: Point, colors: Vec<Hsla> },
}

#[derive(Clone, Default)]
pub struct SceneNode {
    pub id: u64,
    pub pos: Point,
    pub size: Point,
    pub shape: Shape,
    pub title: SharedString,
    pub header: u32,
    pub selected: bool,
    pub error: bool,
    /// Drawn dimmer (a node that is not running, a closed code block).
    pub dim: bool,
    pub inputs: Vec<ScenePin>,
    pub outputs: Vec<ScenePin>,
    /// Text above the node (a note, a doc comment).
    pub note: Option<SharedString>,
    /// A small mark on the right of the header (`@persistent`, a warning).
    pub badge: Option<(SharedString, u32)>,
    /// A clickable area inside the node (in node units): [`Hit::Hot`].
    pub hot: Option<(Point, Point)>,
    pub decorations: Vec<Decoration>,
}

impl SceneNode {
    /// Where a pin is, in the graph.
    pub fn pin_position(&self, pin: &str, output: bool) -> Option<Point> {
        if self.shape == Shape::Reroute {
            let x = if output { REROUTE } else { 0. };
            return Some([self.pos[0] + x, self.pos[1] + REROUTE / 2.]);
        }
        let list = if output { &self.outputs } else { &self.inputs };
        let row = list.iter().find(|p| p.name == pin)?.row;
        let x = if output { self.size[0] } else { 0. };
        Some([self.pos[0] + x, self.pos[1] + HEADER + row as f32 * ROW + ROW / 2.])
    }

    fn pin(&self, pin: &str, output: bool) -> Option<&ScenePin> {
        if output { &self.outputs } else { &self.inputs }.iter().find(|p| p.name == pin)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SceneWire {
    /// Output `from.1` of node `from.0` to input `to.1` of node `to.0`.
    pub from: (u64, String),
    pub to: (u64, String),
    pub color: u32,
    pub selected: bool,
    /// Recent values (oldest first) drawn as a small oscilloscope on the wire.
    pub scope: Option<Vec<f32>>,
}

/// An arrow from the border of a node to the border of another: a transition
/// between two states. Those between the same two nodes are drawn side by side.
#[derive(Clone, Debug, Default)]
pub struct SceneArrow {
    pub from: u64,
    pub to: u64,
    pub color: u32,
    pub selected: bool,
    /// Thicker for a moment: it has just happened (0–1).
    pub glow: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SceneComment {
    pub id: u64,
    pub pos: Point,
    pub size: Point,
    pub title: SharedString,
    pub color: [f32; 3],
    pub selected: bool,
}

#[derive(Clone, Default)]
pub struct Scene {
    pub nodes: Vec<SceneNode>,
    pub wires: Vec<SceneWire>,
    pub arrows: Vec<SceneArrow>,
    pub comments: Vec<SceneComment>,
}

/// What is at a point of the graph.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Pin { node: u64, pin: String, output: bool },
    Node(u64),
    /// The [`SceneNode::hot`] area of a node.
    Hot(u64),
    CommentTitle(u64),
    CommentResize(u64),
    /// Index in [`Scene::wires`].
    Wire(usize),
    /// Index in [`Scene::arrows`].
    Arrow(usize),
    Empty,
}

impl Scene {
    pub fn node(&self, id: u64) -> Option<&SceneNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    /// The curve of wire `index`, if both its pins exist.
    pub fn wire_curve(&self, index: usize) -> Option<[Point; 4]> {
        let wire = self.wires.get(index)?;
        let start = self.node(wire.from.0)?.pin_position(&wire.from.1, true)?;
        let end = self.node(wire.to.0)?.pin_position(&wire.to.1, false)?;
        Some(link_curve(start, end))
    }

    /// The two ends of arrow `index`, on the borders of its nodes.
    pub fn arrow_line(&self, index: usize) -> Option<(Point, Point)> {
        let arrow = self.arrows.get(index)?;
        let (from, to) = (self.node(arrow.from)?, self.node(arrow.to)?);
        let center = |node: &SceneNode| [node.pos[0] + node.size[0] / 2., node.pos[1] + node.size[1] / 2.];
        let (a, b) = (center(from), center(to));
        if arrow.from == arrow.to {
            // Back to itself: above the node.
            let y = from.pos[1] - ARROW_GAP;
            return Some(([a[0] - 24., y], [a[0] + 24., y]));
        }
        let same = |other: &&SceneArrow| other.from == arrow.from && other.to == arrow.to;
        let lane = self.arrows[..index].iter().filter(same).count() as f32;
        let count = self.arrows.iter().filter(same).count() as f32;
        let back = self.arrows.iter().any(|other| other.from == arrow.to && other.to == arrow.from);
        // On the right of its direction, so that those that go back are on the other side.
        let lane = if back { lane + 0.5 } else { lane - (count - 1.) / 2. };
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = (dx * dx + dy * dy).sqrt().max(1e-3);
        let (dx, dy) = (dx / length, dy / length);
        let side = [-dy * lane * ARROW_GAP, dx * lane * ARROW_GAP];
        // From a point inside the box, how far the border is.
        let leave = |node: &SceneNode, p: Point, dx: f32, dy: f32| {
            let axis = |p: f32, d: f32, low: f32, high: f32| if d.abs() < 1e-6 { f32::MAX } else { ((if d > 0. { high } else { low }) - p) / d };
            let x = axis(p[0], dx, node.pos[0], node.pos[0] + node.size[0]);
            x.min(axis(p[1], dy, node.pos[1], node.pos[1] + node.size[1])).max(0.)
        };
        let (a, b) = ([a[0] + side[0], a[1] + side[1]], [b[0] + side[0], b[1] + side[1]]);
        let (out, back_in) = (leave(from, a, dx, dy), leave(to, b, -dx, -dy));
        Some(([a[0] + dx * out, a[1] + dy * out], [b[0] - dx * back_in, b[1] - dy * back_in]))
    }

    /// What is under `p`: pins first, then nodes (the one drawn on top
    /// wins), wires, and comment boxes last.
    pub fn hit_test(&self, p: Point) -> Hit {
        for node in self.nodes.iter().rev() {
            if node.shape == Shape::Reroute {
                // Left half: input; right half: output. The centre moves the node.
                let center = [node.pos[0] + REROUTE / 2., node.pos[1] + REROUTE / 2.];
                let (dx, dy) = (p[0] - center[0], p[1] - center[1]);
                if dx.abs() <= REROUTE / 2. + 3. && dy.abs() <= REROUTE / 2. + 3. {
                    if dx.abs() < 5. {
                        return Hit::Node(node.id);
                    }
                    return Hit::Pin { node: node.id, pin: if dx > 0. { "out" } else { "in" }.to_owned(), output: dx > 0. };
                }
                continue;
            }
            let candidates = node.inputs.iter().map(|pin| (pin.name.as_str(), false)).chain(node.outputs.iter().map(|pin| (pin.name.as_str(), true)));
            for (name, output) in candidates {
                if let Some(position) = node.pin_position(name, output) {
                    let (dx, dy) = (p[0] - position[0], p[1] - position[1]);
                    if dx * dx + dy * dy <= PIN_GRAB * PIN_GRAB {
                        return Hit::Pin { node: node.id, pin: name.to_owned(), output };
                    }
                }
            }
        }
        for node in self.nodes.iter().rev() {
            if node.shape != Shape::Reroute && inside(p, node.pos, node.size) {
                if let Some((origin, size)) = node.hot
                    && inside(p, [node.pos[0] + origin[0], node.pos[1] + origin[1]], size)
                {
                    return Hit::Hot(node.id);
                }
                return Hit::Node(node.id);
            }
        }
        for index in (0..self.arrows.len()).rev() {
            if let Some((a, b)) = self.arrow_line(index) {
                let middle = [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.];
                let on_mark = (p[0] - middle[0]).hypot(p[1] - middle[1]) <= ARROW_MARK + 2.;
                if on_mark || distance_to_curve(p, &[a, a, b, b]) <= LINK_GRAB {
                    return Hit::Arrow(index);
                }
            }
        }
        for index in (0..self.wires.len()).rev() {
            if let Some(curve) = self.wire_curve(index)
                && distance_to_curve(p, &curve) <= LINK_GRAB
            {
                return Hit::Wire(index);
            }
        }
        for comment in self.comments.iter().rev() {
            let corner = [comment.pos[0] + comment.size[0] - COMMENT_HANDLE, comment.pos[1] + comment.size[1] - COMMENT_HANDLE];
            if inside(p, corner, [COMMENT_HANDLE, COMMENT_HANDLE]) {
                return Hit::CommentResize(comment.id);
            }
            if inside(p, comment.pos, [comment.size[0], COMMENT_TITLE]) {
                return Hit::CommentTitle(comment.id);
            }
        }
        Hit::Empty
    }

    /// The nodes whose corner is inside a rectangle given by two corners.
    pub fn nodes_in_rect(&self, a: Point, b: Point) -> Vec<u64> {
        let origin = [a[0].min(b[0]), a[1].min(b[1])];
        let extent = [(a[0] - b[0]).abs(), (a[1] - b[1]).abs()];
        self.nodes.iter().filter(|node| {
            // Any overlap selects.
            node.pos[0] < origin[0] + extent[0] && node.pos[0] + node.size[0] > origin[0] && node.pos[1] < origin[1] + extent[1] && node.pos[1] + node.size[1] > origin[1]
        }).map(|node| node.id).collect()
    }

    /// The rectangle (origin, size) around the given nodes and comments (all if empty).
    pub fn bounds(&self, ids: &[u64]) -> Option<(Point, Point)> {
        let mut min = [f32::MAX; 2];
        let mut max = [f32::MIN; 2];
        let mut any = false;
        let all = ids.is_empty();
        let items = self.nodes.iter().map(|n| (n.id, n.pos, n.size)).chain(self.comments.iter().map(|c| (c.id, c.pos, c.size)));
        for (id, pos, size) in items {
            if !all && !ids.contains(&id) {
                continue;
            }
            any = true;
            for axis in 0..2 {
                min[axis] = min[axis].min(pos[axis]);
                max[axis] = max[axis].max(pos[axis] + size[axis]);
            }
        }
        any.then(|| (min, [max[0] - min[0], max[1] - min[1]]))
    }
}

// ---- Camera ---------------------------------------------------------------

/// Screen = graph × zoom + pan (from the corner of the canvas).
#[derive(Clone)]
pub struct Camera {
    pub pan: [f32; 2],
    pub zoom: f32,
    /// Where the canvas was drawn last, in the window.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Default for Camera {
    fn default() -> Self {
        Self { pan: [0., 0.], zoom: 1., bounds: Rc::new(Cell::new(Bounds::default())) }
    }
}

impl Camera {
    /// A window position in the graph.
    pub fn to_graph(&self, position: ScreenPoint<Pixels>) -> Point {
        let origin = self.bounds.get().origin;
        [(f32::from(position.x - origin.x) - self.pan[0]) / self.zoom, (f32::from(position.y - origin.y) - self.pan[1]) / self.zoom]
    }

    /// A graph point on the canvas (from its corner).
    pub fn to_screen(&self, p: Point) -> ScreenPoint<Pixels> {
        point(px(p[0] * self.zoom + self.pan[0]), px(p[1] * self.zoom + self.pan[1]))
    }

    pub fn view_size(&self) -> [f32; 2] {
        let size = self.bounds.get().size;
        [f32::from(size.width), f32::from(size.height)]
    }

    /// Fits a rectangle of the graph in the view, the zoom kept in `[min, max]`.
    /// `false` while the canvas has not been laid out yet.
    pub fn frame(&mut self, origin: Point, extent: Point, min: f32, max: f32) -> bool {
        let [width, height] = self.view_size();
        if width < 50. || height < 50. {
            return false;
        }
        let margin = 60.;
        let fit = ((width - margin * 2.) / extent[0].max(1.)).min((height - margin * 2.) / extent[1].max(1.));
        self.zoom = fit.clamp(min, max);
        self.pan = [width * 0.5 - (origin[0] + extent[0] * 0.5) * self.zoom, height * 0.5 - (origin[1] + extent[1] * 0.5) * self.zoom];
        true
    }

    /// Wheel zoom around the cursor. `false` if nothing changed.
    pub fn scroll(&mut self, event: &ScrollEvent) -> bool {
        let delta = f32::from(event.delta.pixel_delta(px(20.)).y);
        if delta == 0. {
            return false;
        }
        let before = self.to_graph(event.position);
        self.zoom = (self.zoom * 1.0015f32.powf(delta * 3.)).clamp(MIN_ZOOM, MAX_ZOOM);
        // The point under the cursor stays where it is.
        let origin = self.bounds.get().origin;
        self.pan = [f32::from(event.position.x - origin.x) - before[0] * self.zoom, f32::from(event.position.y - origin.y) - before[1] * self.zoom];
        true
    }
}

// ---- Drawing --------------------------------------------------------------

/// What is drawn over the nodes while dragging.
#[derive(Clone, Default)]
pub struct Overlay {
    /// A wire being pulled: its curve (graph units) and colour.
    pub wire: Option<([Point; 4], u32)>,
    /// The selection rectangle (graph units).
    pub rubber: Option<(Point, Point)>,
}

fn scope_points(curve: &[Point; 4]) -> Point {
    bezier(curve, 0.5)
}

/// The scene as an element filling its parent (which must be `relative`).
pub fn render(scene: &Scene, camera: &Camera, overlay: &Overlay) -> AnyElement {
    let zoom = camera.zoom;
    let pan = camera.pan;
    let [view_w, view_h] = camera.view_size();
    let (view_w, view_h) = (view_w.max(1.), view_h.max(1.));
    let show_text = zoom >= TEXT_ZOOM;
    let show_titles = !show_text && zoom >= TITLE_ZOOM;
    let visible = |pos: Point, extent: Point| {
        let (x, y) = (pos[0] * zoom + pan[0], pos[1] * zoom + pan[1]);
        x < view_w + 40. && y < view_h + 40. && x + extent[0] * zoom > -40. && y + extent[1] * zoom > -40.
    };

    // ----- wires (under the nodes), with their oscilloscopes
    let mut curves: Vec<([ScreenPoint<Pixels>; 4], u32, bool)> = Vec::new();
    let mut scopes: Vec<(ScreenPoint<Pixels>, Vec<f32>, u32)> = Vec::new();
    for (index, wire) in scene.wires.iter().enumerate() {
        if let Some(curve) = scene.wire_curve(index) {
            curves.push((curve.map(|p| camera.to_screen(p)), wire.color, wire.selected));
            if let Some(values) = wire.scope.as_ref().filter(|v| v.len() > 1 && show_text) {
                scopes.push((camera.to_screen(scope_points(&curve)), values.clone(), wire.color));
            }
        }
    }
    // ----- arrows between states
    let arrows: Vec<_> = (0..scene.arrows.len())
        .filter_map(|index| {
            let (a, b) = scene.arrow_line(index)?;
            let arrow = &scene.arrows[index];
            Some((camera.to_screen(a), camera.to_screen(b), if arrow.selected { SELECTED } else { arrow.color }, if arrow.selected { 3. } else { 2. + 3. * arrow.glow }))
        })
        .collect();
    let bounds_cell = camera.bounds.clone();
    let background = canvas(
        move |bounds, _, _| bounds_cell.set(bounds),
        move |bounds: Bounds<Pixels>, _, window, _| {
            let origin = bounds.origin;
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            // Grid: thin lines every 20 units, stronger every 100.
            for (spacing, color) in [(20. * zoom, 0x202020u32), (100. * zoom, 0x282828)] {
                if spacing < 9. {
                    continue;
                }
                let mut x = pan[0].rem_euclid(spacing);
                while x < width {
                    window.paint_quad(fill(Bounds::new(point(origin.x + px(x), origin.y), size(px(1.), bounds.size.height)), rgb(color)));
                    x += spacing;
                }
                let mut y = pan[1].rem_euclid(spacing);
                while y < height {
                    window.paint_quad(fill(Bounds::new(point(origin.x, origin.y + px(y)), size(bounds.size.width, px(1.))), rgb(color)));
                    y += spacing;
                }
            }
            let at = |p: ScreenPoint<Pixels>| point(origin.x + p.x, origin.y + p.y);
            for (curve, color, selected) in &curves {
                let mut builder = PathBuilder::stroke(px(if *selected { 3. } else { 2. } * zoom.clamp(0.6, 1.4)));
                builder.move_to(at(curve[0]));
                builder.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(*color));
                }
            }
            for (a, b, color, width) in &arrows {
                let scale = zoom.clamp(0.6, 1.4);
                let (a, b) = (at(*a), at(*b));
                let (dx, dy) = (f32::from(b.x - a.x), f32::from(b.y - a.y));
                let length = dx.hypot(dy).max(1.);
                let (dx, dy) = (dx / length, dy / length);
                let on = |along: f32, side: f32| point(b.x - px(dx * along * scale + dy * side * scale), b.y - px(dy * along * scale - dx * side * scale));
                let mut line = PathBuilder::stroke(px(width * scale));
                line.move_to(a);
                line.line_to(on(9., 0.));
                let mut head = PathBuilder::fill();
                head.move_to(b);
                head.line_to(on(11., 5.5));
                head.line_to(on(11., -5.5));
                head.close();
                for path in [line.build(), head.build()].into_iter().flatten() {
                    window.paint_path(path, rgb(*color));
                }
                // The mark in the middle: what a click takes.
                let radius = px(ARROW_MARK * zoom);
                let middle = point((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
                let mark = Bounds::new(point(middle.x - radius, middle.y - radius), size(radius * 2., radius * 2.));
                window.paint_quad(gpui::quad(mark, radius, rgb(NODE_BG), px(1.5 * scale), rgb(*color), gpui::BorderStyle::default()));
                let sign = |along: f32, side: f32| point(middle.x + px((dx * along - dy * side) * zoom), middle.y + px((dy * along + dx * side) * zoom));
                let mut chevron = PathBuilder::stroke(px(1.5 * scale));
                chevron.move_to(sign(-2., -3.));
                chevron.line_to(sign(2., 0.));
                chevron.line_to(sign(-2., 3.));
                if let Ok(path) = chevron.build() {
                    window.paint_path(path, rgb(*color));
                }
            }
            // A small oscilloscope in the middle of a wire: recent values, scaled to their range.
            let (w, h) = (64. * zoom.clamp(0.6, 1.3), 26. * zoom.clamp(0.6, 1.3));
            for (center, values, color) in &scopes {
                let corner = point(origin.x + center.x - px(w * 0.5), origin.y + center.y - px(h * 0.5));
                window.paint_quad(gpui::quad(Bounds::new(corner, size(px(w), px(h))), px(3.), ui::with_alpha(0x111111, 0.92), px(1.), rgb(*color), gpui::BorderStyle::default()));
                let (low, high) = values.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
                let span = (high - low).max(1e-4);
                let mut builder = PathBuilder::stroke(px(1.2));
                for (i, value) in values.iter().enumerate() {
                    let x = corner.x + px(3. + (w - 6.) * i as f32 / (values.len() - 1) as f32);
                    let y = corner.y + px(3. + (h - 6.) * (1. - (value - low) / span));
                    if i == 0 {
                        builder.move_to(point(x, y));
                    } else {
                        builder.line_to(point(x, y));
                    }
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(0xe8e8e8));
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    let mut layer = div().absolute().top_0().left_0().size_full().child(background);

    // ----- comment boxes
    for comment in &scene.comments {
        if !visible(comment.pos, comment.size) {
            continue;
        }
        let at = camera.to_screen(comment.pos);
        let color = Hsla::from(gpui::Rgba { r: comment.color[0].clamp(0., 1.), g: comment.color[1].clamp(0., 1.), b: comment.color[2].clamp(0., 1.), a: 1. });
        let mut tint = color;
        tint.a = 0.16;
        let mut bar = color;
        bar.a = 0.7;
        layer = layer.child(
            div()
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(comment.size[0] * zoom))
                .h(px(comment.size[1] * zoom))
                .rounded(px(6. * zoom))
                .bg(tint)
                .border_1()
                .border_color(if comment.selected { rgb(SELECTED).into() } else { bar })
                .child(
                    div()
                        .h(px(COMMENT_TITLE * zoom))
                        .px(px(8. * zoom))
                        .flex()
                        .items_center()
                        .rounded_t(px(5. * zoom))
                        .bg(bar)
                        .text_size(px(13. * zoom))
                        .text_color(rgb(0xffffff))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(show_text, |title| title.child(comment.title.clone())),
                )
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom_0()
                        .w(px(COMMENT_HANDLE * zoom))
                        .h(px(COMMENT_HANDLE * zoom))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10. * zoom))
                        .text_color(bar)
                        .when(show_text, |handle| handle.child("◢")),
                ),
        );
        if show_titles {
            let title = div().absolute().left(at.x).top(at.y - px(17.)).w(px(comment.size[0] * zoom));
            layer = layer.child(title.overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).text_color(rgb(0xd0d0d0)).child(comment.title.clone()));
        }
    }

    // ----- nodes
    let mut pins_layer: Vec<AnyElement> = Vec::new();
    for node in &scene.nodes {
        if !visible(node.pos, node.size) {
            continue;
        }
        let at = camera.to_screen(node.pos);
        let border = if node.selected {
            SELECTED
        } else if node.error {
            ui::ERROR
        } else {
            0x101010
        };
        if node.shape == Shape::Reroute {
            let color = node.outputs.first().map_or(0x888888, |pin| pin.color);
            layer = layer.child(
                div()
                    .absolute()
                    .left(at.x + px(REROUTE * zoom * 0.2))
                    .top(at.y + px(REROUTE * zoom * 0.2))
                    .w(px(REROUTE * zoom * 0.6))
                    .h(px(REROUTE * zoom * 0.6))
                    .rounded_full()
                    .bg(rgb(color))
                    .border_2()
                    .border_color(rgb(if node.selected { SELECTED } else { 0x101010 })),
            );
            continue;
        }
        let extent = node.size;
        let mut element = div()
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(px(extent[0] * zoom))
            .h(px(extent[1] * zoom))
            .rounded(px(5. * zoom))
            .bg(rgb(NODE_BG))
            .when(node.dim, |el| el.opacity(0.75))
            .border_1()
            .border_color(rgb(border))
            .when(node.selected, |el| el.border_2())
            .child(
                div()
                    .h(px(HEADER * zoom))
                    .px(px(8. * zoom))
                    .flex()
                    .items_center()
                    .gap(px(4. * zoom))
                    .rounded_t(px(4. * zoom))
                    .bg(rgb(node.header))
                    .text_size(px(12. * zoom))
                    .text_color(rgb(0xffffff))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .when(show_text, |header| {
                        header
                            .child(div().flex_1().overflow_hidden().child(node.title.clone()))
                            .children(node.badge.clone().map(|(text, color)| div().flex_none().text_size(px(10. * zoom)).text_color(rgb(color)).child(text)))
                            .when(node.error, |header| header.child(div().text_color(rgb(0xffd0c8)).child("✕")))
                    }),
            )
            .when(show_titles, |element| {
                let line = || div().w_full().overflow_hidden().whitespace_nowrap().text_ellipsis().text_center();
                // The second line where there is room for it.
                let badge = node.badge.clone().filter(|_| (extent[1] - HEADER) * zoom > 26.);
                let titles = div().absolute().left_0().right_0().bottom_0().top(px(HEADER * zoom)).px(px(5.)).flex().flex_col().items_center().justify_center();
                let titles = titles.text_size(px(10.)).line_height(px(12.)).text_color(rgb(if node.error { 0xffb0a0 } else { 0xe0e0e0 }));
                element.child(titles.child(line().child(node.title.clone())).children(badge.map(|(text, color)| line().text_color(rgb(color)).child(text))))
            });
        // Pin labels.
        if show_text {
            for pin in &node.inputs {
                element = element.child(
                    div()
                        .absolute()
                        .left(px(11. * zoom))
                        .top(px((HEADER + pin.row as f32 * ROW) * zoom))
                        .h(px(ROW * zoom))
                        .max_w(px(extent[0] * zoom * 0.72))
                        .flex()
                        .items_center()
                        .gap(px(5. * zoom))
                        .text_size(px(11. * zoom))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(pin.label.clone())
                        .children(pin.hint.clone().map(|(hint, color)| div().text_color(rgb(color)).child(hint))),
                );
            }
            for pin in &node.outputs {
                element = element.child(
                    div()
                        .absolute()
                        .right(px(11. * zoom))
                        .top(px((HEADER + pin.row as f32 * ROW) * zoom))
                        .h(px(ROW * zoom))
                        .flex()
                        .items_center()
                        .text_size(px(11. * zoom))
                        .whitespace_nowrap()
                        .child(pin.label.clone()),
                );
            }
        }
        for decoration in &node.decorations {
            element = match decoration {
                Decoration::Swatch { origin, size: extent2, color, label } => element.child(
                    div()
                        .absolute()
                        .left(px(origin[0] * zoom))
                        .top(px(origin[1] * zoom))
                        .w(px(extent2[0] * zoom))
                        .h(px(extent2[1] * zoom))
                        .rounded(px(3. * zoom))
                        .border_1()
                        .border_color(rgb(0x151515))
                        .cursor_pointer()
                        .bg(*color)
                        .when_some(label.clone().filter(|_| show_text), |swatch, label| {
                            swatch.child(
                                div()
                                    .absolute()
                                    .right(px(3. * zoom))
                                    .bottom(px(3. * zoom))
                                    .px(px(4. * zoom))
                                    .rounded(px(2. * zoom))
                                    .bg(ui::with_alpha(0x000000, 0.65))
                                    .text_size(px(10. * zoom))
                                    .text_color(rgb(0xffffff))
                                    .child(label),
                            )
                        }),
                ),
                Decoration::Gradient { origin, size: extent2, colors } => element.child(
                    gradient_bar(colors)
                        .absolute()
                        .left(px(origin[0] * zoom))
                        .top(px(origin[1] * zoom))
                        .w(px(extent2[0] * zoom))
                        .h(px(extent2[1] * zoom))
                        .rounded(px(3. * zoom))
                        .border_1()
                        .border_color(rgb(0x151515)),
                ),
                Decoration::Image { side, image } => {
                    let side_px = side * zoom;
                    let picture: AnyElement = match image {
                        Some(image) => gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side_px)).into_any_element(),
                        None => div().size(px(side_px)).bg(rgb(0x161616)).into_any_element(),
                    };
                    element.child(
                        div()
                            .absolute()
                            .left(px((extent[0] - side) * 0.5 * zoom))
                            .bottom(px(PADDING * zoom))
                            .size(px(side_px))
                            .rounded(px(3. * zoom))
                            .overflow_hidden()
                            .child(picture),
                    )
                }
                Decoration::Text { origin, text, color } => element.when(show_text, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(origin[0] * zoom))
                            .top(px(origin[1] * zoom))
                            .w(px((extent[0] - origin[0] * 2.) * zoom))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .text_size(px(11. * zoom))
                            .font_family(ui::MONO_FONT)
                            .text_color(rgb(*color))
                            .children(text.lines().map(|line| div().h(px(ROW * zoom)).flex().items_center().whitespace_nowrap().child(SharedString::from(line.to_owned())))),
                    )
                }),
                Decoration::Row { row, label, value, color } => element.when(show_text, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(11. * zoom))
                            .right(px(8. * zoom))
                            .top(px((HEADER + *row as f32 * ROW) * zoom))
                            .h(px(ROW * zoom))
                            .flex()
                            .items_center()
                            .gap(px(5. * zoom))
                            .text_size(px(11. * zoom))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(div().flex_none().text_color(rgb(0x9a9a9a)).child(label.clone()))
                            .child(div().flex_1().overflow_hidden().text_color(rgb(*color)).child(value.clone())),
                    )
                }),
                Decoration::Meter { fraction, label, color } => element.child(
                    div()
                        .absolute()
                        .left(px(6. * zoom))
                        .right(px(6. * zoom))
                        .bottom(px(2. * zoom))
                        .h(px(4. * zoom))
                        .rounded(px(2. * zoom))
                        .bg(rgb(0x1a1a1a))
                        .child(div().h_full().rounded(px(2. * zoom)).w(gpui::relative(fraction.clamp(0., 1.))).bg(rgb(*color)))
                        .when(show_text && !label.is_empty(), |meter| {
                            meter.child(
                                div()
                                    .absolute()
                                    .right_0()
                                    .bottom(px(5. * zoom))
                                    .text_size(px(10. * zoom))
                                    .text_color(rgb(0xd8d8d8))
                                    .whitespace_nowrap()
                                    .child(label.clone()),
                            )
                        }),
                ),
            };
        }
        layer = layer.child(element);
        // The note above the node.
        if show_text && let Some(note) = &node.note {
            layer = layer.child(
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y - px(17. * zoom))
                    .max_w(px(extent[0] * zoom * 1.6))
                    .overflow_hidden()
                    .text_size(px(11. * zoom))
                    .text_color(rgb(0xb8b090))
                    .whitespace_nowrap()
                    .child(note.clone()),
            );
        }
        // Pins: circles on the border, filled when connected.
        let radius = (PIN_RADIUS * zoom).max(2.5);
        let all = node.inputs.iter().map(|pin| (pin, false)).chain(node.outputs.iter().map(|pin| (pin, true)));
        for (pin, output) in all {
            let Some(position) = node.pin_position(&pin.name, output) else { continue };
            let center = camera.to_screen(position);
            pins_layer.push(
                div()
                    .absolute()
                    .left(center.x - px(radius))
                    .top(center.y - px(radius))
                    .size(px(radius * 2.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(pin.color))
                    .bg(rgb(if pin.connected { pin.color } else { 0x161616 }))
                    .into_any_element(),
            );
        }
    }
    layer = layer.children(pins_layer);

    // ----- over the nodes: the wire being pulled and the selection rectangle
    let wire = overlay.wire.map(|(curve, color)| (curve.map(|p| camera.to_screen(p)), color));
    let rubber = overlay.rubber.map(|(a, b)| (camera.to_screen(a), camera.to_screen(b)));
    if wire.is_some() || rubber.is_some() {
        layer = layer.child(
            canvas(
                |_, _, _| {},
                move |bounds: Bounds<Pixels>, _, window, _| {
                    let origin = bounds.origin;
                    let at = |p: ScreenPoint<Pixels>| point(origin.x + p.x, origin.y + p.y);
                    if let Some((curve, color)) = &wire {
                        let mut builder = PathBuilder::stroke(px(2.5));
                        builder.move_to(at(curve[0]));
                        builder.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                        if let Ok(path) = builder.build() {
                            window.paint_path(path, rgb(*color));
                        }
                    }
                    if let Some((a, b)) = rubber {
                        let (a, b) = (at(a), at(b));
                        let rect = Bounds::from_corners(point(a.x.min(b.x), a.y.min(b.y)), point(a.x.max(b.x), a.y.max(b.y)));
                        window.paint_quad(gpui::quad(rect, px(0.), ui::with_alpha(ui::ACCENT, 0.12), px(1.), rgb(ui::ACCENT), gpui::BorderStyle::default()));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
    }
    layer.into_any_element()
}

/// The overlay curve of a wire pulled from a pin to the mouse.
pub fn pulled_wire(scene: &Scene, node: u64, pin: &str, output: bool, mouse: Point) -> Option<([Point; 4], u32)> {
    let node = scene.node(node)?;
    let start = node.pin_position(pin, output)?;
    let color = node.pin(pin, output).map_or(0x888888, |p| p.color);
    let curve = if output { link_curve(start, mouse) } else { link_curve(mouse, start) };
    Some((curve, color))
}

// ---- Node search ----------------------------------------------------------

/// One entry of the node search.
#[derive(Clone, Debug)]
pub struct MenuItem {
    pub title: SharedString,
    pub category: SharedString,
    pub color: u32,
    pub description: SharedString,
    /// Drawn instead of the category dot (an icon of `crate::icons`).
    pub icon: Option<&'static str>,
    /// A shortcut shown at the right of the entry ("S + Click").
    pub shortcut: Option<SharedString>,
}

/// Where and how the search is drawn.
pub struct SearchMenu<'a> {
    pub id: &'static str,
    /// Top left, in pixels from the corner of the canvas.
    pub at: ScreenPoint<Pixels>,
    pub view: [f32; 2],
    pub header: Option<SharedString>,
    pub input: &'a Entity<InputState>,
    pub items: &'a [MenuItem],
    /// Searching: no category headers, the category after the title.
    pub searching: bool,
    pub selected: usize,
}

/// The node search: a text box and the entries, grouped by category.
pub fn search_menu<V: 'static>(
    menu: SearchMenu<'_>,
    cx: &mut Context<V>,
    pick: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    close: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
) -> AnyElement {
    const WIDTH: f32 = 300.;
    const HEIGHT: f32 = 340.;
    let selected = menu.selected.min(menu.items.len().saturating_sub(1));
    let left = f32::from(menu.at.x).min(menu.view[0] - WIDTH - 8.).max(4.);
    let top = f32::from(menu.at.y).min(menu.view[1] - HEIGHT - 8.).max(4.);
    let mut list = div().id(SharedString::from(format!("{}-list", menu.id))).flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scrollbar();
    let mut category = SharedString::default();
    for (index, item) in menu.items.iter().enumerate().take(160) {
        if !menu.searching && item.category != category {
            category = item.category.clone();
            list = list.child(div().px_2().pt_1().text_xs().text_color(rgb(0x6f6f6f)).child(tr_dyn(&category)));
        }
        let pick = pick.clone();
        list = list.child(
            div()
                .id((SharedString::from(format!("{}-entry", menu.id)), index))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(2.))
                .text_xs()
                .cursor_pointer()
                .when(index == selected, |row| row.bg(rgb(ui::SELECTED)).text_color(rgb(0xffffff)))
                .when(index != selected, |row| row.hover(|row| row.bg(rgb(ui::ROW_HOVER))))
                .child(match item.icon {
                    Some(icon) => crate::icons::icon(icon, item.color, 12.).into_any_element(),
                    None => div().w(px(8.)).h(px(8.)).mx(px(2.)).flex_none().rounded_full().bg(rgb(item.color)).into_any_element(),
                })
                .child(div().flex_none().child(tr_dyn(&item.title)))
                .when(menu.searching, |row| row.child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(rgb(0x7a7a7a)).child(tr_dyn(&item.category))))
                .when(!menu.searching, |row| row.child(div().flex_1()))
                .children(item.shortcut.clone().map(key_badge))
                .on_click(cx.listener(move |this, _, window, cx| pick(this, index, window, cx))),
        );
    }
    if menu.items.is_empty() {
        list = list.child(div().p_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No nodes match.")));
    }
    let description = menu.items.get(selected).map(|item| item.description.clone());
    div()
        .id(menu.id)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .occlude()
        .flex()
        .flex_col()
        .bg(rgb(0x262626))
        .border_1()
        .border_color(rgb(0x4a4a4a))
        .rounded(px(5.))
        .shadow_lg()
        // Clicks inside the menu do not reach the canvas.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(gpui::MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down_out(cx.listener(move |this, _, window, cx| close(this, window, cx)))
        .children(menu.header.map(|text| div().px_2().pt_1().text_xs().text_color(rgb(ui::ACCENT)).child(text)))
        .child(div().p_2().child(Input::new(menu.input).xsmall()))
        .child(list)
        .children(description.filter(|d| !d.is_empty()).map(|text| div().px_2().py_1().border_t_1().border_color(rgb(0x3a3a3a)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr_dyn(&text))))
        .into_any_element()
}

/// A gradient through `colors`, evenly spaced from left to right: one linear
/// piece between each two of them.
pub fn gradient_bar(colors: &[Hsla]) -> gpui::Div {
    let mut bar = div().flex().overflow_hidden();
    match colors {
        [] => {}
        [only] => bar = bar.bg(*only),
        _ => {
            for pair in colors.windows(2) {
                bar = bar.child(div().flex_1().h_full().bg(gpui::linear_gradient(90., gpui::linear_color_stop(pair[0], 0.), gpui::linear_color_stop(pair[1], 1.))));
            }
        }
    }
    bar
}

/// A shortcut drawn as a key cap ("S + Click").
pub fn key_badge(text: SharedString) -> impl IntoElement {
    div().flex_none().px(px(4.)).rounded(px(3.)).border_1().border_color(rgb(0x4a4a4a)).bg(rgb(0x1e1e1e)).text_color(rgb(0x9a9a9a)).text_size(px(10.)).child(text)
}

/// Words of the query all found in `haystack` (case ignored).
pub fn matches_words(query: &str, haystack: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| haystack.contains(word))
}

/// A hint at the bottom of an empty canvas.
pub fn empty_hint(text: SharedString) -> AnyElement {
    div().absolute().left(px(16.)).bottom(px(12.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_go_from_border_to_border_side_by_side() {
        let node = |id: u64, x: f32| SceneNode { id, pos: [x, 0.], size: [100., 40.], ..Default::default() };
        let arrow = |from, to| SceneArrow { from, to, ..Default::default() };
        let mut scene = Scene { nodes: vec![node(1, 0.), node(2, 300.)], arrows: vec![arrow(1, 2)], ..Default::default() };
        assert_eq!(scene.arrow_line(0), Some(([100., 20.], [300., 20.])));
        assert_eq!(scene.hit_test([200., 22.]), Hit::Arrow(0));
        assert_eq!(scene.hit_test([200., 60.]), Hit::Empty);
        // One that goes back is on the other side.
        scene.arrows.push(arrow(2, 1));
        let ((_, first), (_, second)) = (scene.arrow_line(0).unwrap(), scene.arrow_line(1).unwrap());
        assert!(first[1] > 20. && second[1] < 20., "{first:?} {second:?}");
        assert_eq!((first[0], second[0]), (300., 100.));
        assert_eq!(scene.hit_test([200., second[1]]), Hit::Arrow(1));
        // Two in the same direction do not cover each other, and one to itself is above.
        scene.arrows = vec![arrow(1, 2), arrow(1, 2), arrow(1, 1)];
        assert!((scene.arrow_line(0).unwrap().0[1] - scene.arrow_line(1).unwrap().0[1]).abs() >= ARROW_GAP - 1.);
        assert!(scene.arrow_line(2).unwrap().0[1] < 0.);
    }

    fn pin(name: &str, row: usize) -> ScenePin {
        ScenePin { name: name.into(), row, ..Default::default() }
    }

    fn scene() -> Scene {
        Scene {
            nodes: vec![
                SceneNode { id: 1, pos: [0., 0.], size: [190., 100.], inputs: vec![pin("a", 0), pin("b", 1)], outputs: vec![pin("out", 0)], hot: Some(([8., 34.], [100., 40.])), ..Default::default() },
                SceneNode { id: 2, pos: [400., 0.], size: [190., 80.], inputs: vec![pin("x", 0)], ..Default::default() },
                SceneNode { id: 3, pos: [100., 300.], size: [REROUTE, REROUTE], shape: Shape::Reroute, inputs: vec![pin("in", 0)], outputs: vec![pin("out", 0)], ..Default::default() },
            ],
            wires: vec![SceneWire { from: (1, "out".into()), to: (2, "x".into()), ..Default::default() }],
            arrows: vec![],
            comments: vec![SceneComment { id: 9, pos: [-200., -200.], size: [150., 120.], ..Default::default() }],
        }
    }

    #[test]
    fn things_are_hit_where_they_are_drawn() {
        let scene = scene();
        let a = scene.nodes[0].pin_position("a", false).unwrap();
        assert_eq!(a, [0., HEADER + ROW / 2.]);
        assert_eq!(scene.hit_test([a[0] + 3., a[1] - 2.]), Hit::Pin { node: 1, pin: "a".into(), output: false });
        assert_eq!(scene.hit_test([190., HEADER + ROW / 2.]), Hit::Pin { node: 1, pin: "out".into(), output: true });
        assert_eq!(scene.hit_test([20., 40.]), Hit::Hot(1));
        assert_eq!(scene.hit_test([150., 90.]), Hit::Node(1));
        let middle = bezier(&scene.wire_curve(0).unwrap(), 0.5);
        assert_eq!(scene.hit_test([middle[0], middle[1] + 2.]), Hit::Wire(0));
        assert_eq!(scene.hit_test([-150., -190.]), Hit::CommentTitle(9));
        assert_eq!(scene.hit_test([-55., -85.]), Hit::CommentResize(9));
        assert_eq!(scene.hit_test([100. + REROUTE / 2., 311.]), Hit::Node(3));
        assert_eq!(scene.hit_test([100. + REROUTE, 311.]), Hit::Pin { node: 3, pin: "out".into(), output: true });
        assert_eq!(scene.hit_test([1000., 1000.]), Hit::Empty);
    }

    #[test]
    fn rectangles_and_bounds() {
        let scene = scene();
        assert_eq!(scene.nodes_in_rect([-10., -10.], [50., 50.]), vec![1]);
        assert_eq!(scene.nodes_in_rect([500., 500.], [350., -20.]), vec![2]);
        let (origin, extent) = scene.bounds(&[]).unwrap();
        assert_eq!(origin, [-200., -200.]);
        assert_eq!(extent, [790., 522.]);
        assert!(scene.bounds(&[42]).is_none());
        assert!(matches_words("band aud", "Audio Band inputs"));
        assert!(!matches_words("lfo", "Audio Band"));
    }
}
