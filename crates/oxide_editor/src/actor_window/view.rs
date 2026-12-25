//! The picture of an actor's window and what the mouse does on it: the view turns, slides
//! and gets nearer, a click selects, the handles move the selected objects.

use super::editor::ActorEditor;
use super::gizmo::{self, Change, Gizmo, Handle, Lens};
use crate::panels::content_browser::DraggedAsset;
use crate::session::Session;
use crate::{icons, ui};
use crate::i18n::tr;
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, DispatchPhase, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point,
    RenderImage, ScrollEvent, SharedString, Window, canvas, div, img, point, prelude::*, px, rgb,
};
use oxide_axes::glam::{Quat, Vec2, Vec3};
use oxide_protocol::GizmoMode;
use oxide_protocol::actors::{ActorViewParams, ActorViewReply, ObjectPlace};
use std::sync::Arc;
use std::time::{Duration, Instant};

const YAW: f32 = 145.;
const PITCH: f32 = 22.;
/// Pixels of movement before a press becomes a drag.
const CLICK_SLOP: f32 = 3.;
/// Size of the icon of an object with nothing to see, and how near a click takes it.
const MARKER: f32 = 22.;
/// While an edge is being dragged the image is not redone at every pixel.
const RESIZE_INTERVAL: Duration = Duration::from_millis(200);

enum Mouse {
    /// On the empty part of the view, or on an object: a click, or the start of an orbit.
    Orbit { from: Point<Pixels>, last: Point<Pixels>, moved: bool },
    Pan(Point<Pixels>),
    Handle(gizmo::Drag),
}

pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    /// `None`: all of the actor is in the picture.
    pub distance: Option<f32>,
    pub target: Option<Vec3>,
    pub floor: bool,
    /// The handles follow the axes of the object, not those of the actor.
    pub local: bool,
    image: Option<Arc<RenderImage>>,
    /// Replaced images, to remove from the GPU at the next draw.
    stale: Vec<Arc<RenderImage>>,
    pub reply: ActorViewReply,
    pub known: (String, u64),
    bounds: Bounds<Pixels>,
    /// Pixels of the panel, and those of the requested image.
    wanted: [u32; 2],
    size: [u32; 2],
    resized: Option<Instant>,
    mouse: Option<Mouse>,
    /// The handle under the pointer.
    hover: Option<Handle>,
    /// A click to answer: where, and whether it adds to the selection.
    pub pick: Option<(Vec2, bool)>,
    pub busy_until: Instant,
}

impl View {
    pub fn new() -> Self {
        Self {
            yaw: YAW,
            pitch: PITCH,
            distance: None,
            target: None,
            floor: true,
            local: false,
            image: None,
            stale: Vec::new(),
            reply: ActorViewReply::default(),
            known: Default::default(),
            bounds: Bounds::default(),
            wanted: [0; 2],
            size: [0; 2],
            resized: None,
            mouse: None,
            hover: None,
            pick: None,
            busy_until: Instant::now(),
        }
    }

    /// Something moves: pictures are asked for without pauses for a while.
    pub fn touch(&mut self) {
        self.busy_until = Instant::now() + Duration::from_millis(600);
    }

    pub fn show_all(&mut self) {
        (self.distance, self.target) = (None, None);
        self.touch();
    }

    /// Looks at some places from near enough to fill the picture.
    pub fn look_at(&mut self, places: &[ObjectPlace]) {
        let Some(count) = Some(places.len()).filter(|count| *count > 0) else { return self.show_all() };
        let center = places.iter().map(|place| Vec3::from(place.at)).sum::<Vec3>() / count as f32;
        let radius = places.iter().map(|place| Vec3::from(place.at).distance(center)).fold(0., f32::max);
        self.target = Some(center);
        self.distance = Some((radius * 4.).max(self.reply.fit_distance * 0.5).max(0.3));
        self.touch();
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw = (self.yaw - dx * 0.4).rem_euclid(360.);
        self.pitch = (self.pitch + dy * 0.4).clamp(-89., 89.);
        self.touch();
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let lens = self.lens();
        let target = self.target.unwrap_or(self.reply.fit_target.into());
        let scale = lens.metres(1., target);
        self.target = Some(target - oxide_axes::look_right(lens.rotation) * dx * scale + lens.rotation * Vec3::Y * dy * scale);
        self.distance.get_or_insert(self.reply.fit_distance);
        self.touch();
    }

    pub fn zoom(&mut self, steps: f32) {
        let now = self.distance.unwrap_or(self.reply.fit_distance.max(0.1));
        self.distance = Some((now * 1.12f32.powf(-steps)).clamp(0.05, 5000.));
        self.touch();
    }

    pub fn lens(&self) -> Lens {
        Lens::new(&self.reply, Vec2::new(self.bounds.size.width.into(), self.bounds.size.height.into()))
    }

    fn inside(&self, at: Point<Pixels>) -> Vec2 {
        Vec2::new((at.x - self.bounds.origin.x).into(), (at.y - self.bounds.origin.y).into())
    }

    /// What to ask the game for. `None` as long as the panel has no size.
    pub fn params(&mut self, session: &str, selection: &[u64]) -> Option<ActorViewParams> {
        if self.wanted[0] == 0 {
            return None;
        }
        if self.size != self.wanted && self.resized.is_none_or(|at| at.elapsed() > RESIZE_INTERVAL) {
            self.size = self.wanted;
            self.resized = Some(Instant::now());
            self.touch();
        }
        let size = Vec2::new(self.bounds.size.width.into(), self.bounds.size.height.into()).max(Vec2::ONE);
        Some(ActorViewParams {
            session: session.to_owned(),
            size: self.size,
            yaw: self.yaw,
            pitch: self.pitch,
            distance: self.distance,
            target: self.target.map(Into::into),
            selection: selection.to_vec(),
            floor: self.floor,
            pick: self.pick.map(|(at, _)| (at / size).into()),
        })
    }

    /// `true` if there is something new to draw.
    pub fn receive(&mut self, reply: ActorViewReply, image: Option<Arc<RenderImage>>) -> bool {
        let changed = image.is_some() || reply.places != self.reply.places || reply.eye != self.reply.eye || reply.rotation != self.reply.rotation;
        if let Some(image) = image {
            self.known = (reply.shared.clone(), reply.frame);
            self.stale.extend(self.image.replace(image));
        }
        self.reply = reply;
        changed
    }

    fn drop_stale(&mut self, window: &mut Window) {
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// `true` while a handle is being dragged.
    pub fn dragging(&self) -> bool {
        matches!(self.mouse, Some(Mouse::Handle(_)))
    }
}

/// The handles on the last selected object. The root has none: an actor has no place of its own.
fn gizmo_of(editor: &ActorEditor, cx: &gpui::App) -> Option<Gizmo> {
    let main = editor.selection.last().filter(|entity| **entity != editor.tree.root)?;
    let place = editor.view.reply.places.iter().find(|place| place.entity == *main)?;
    let mode = Session::global(cx).read(cx).gizmo_mode;
    Some(Gizmo::new(mode, place.at.into(), Quat::from_array(place.rotation), editor.view.local, &editor.view.lens()))
}

impl ActorEditor {
    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let at = event.position;
        self.view.mouse = Some(match event.button {
            MouseButton::Left if event.modifiers.shift && !event.modifiers.control => Mouse::Pan(at),
            MouseButton::Left => {
                let from = self.view.inside(at);
                match gizmo_of(self, cx).and_then(|gizmo| Some((gizmo, gizmo.hit(from, &self.view.lens())?))) {
                    Some((gizmo, handle)) => {
                        self.move_objects(Change::default(), true, cx);
                        Mouse::Handle(gizmo::Drag::new(gizmo, handle, from))
                    }
                    None => Mouse::Orbit { from: at, last: at, moved: false },
                }
            }
            _ => Mouse::Pan(at),
        });
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let at = event.position;
        let (inside, lens) = (self.view.inside(at), self.view.lens());
        if self.view.mouse.is_some() && event.pressed_button.is_none() {
            // The release happened outside the window.
            self.view.mouse = None;
            return cx.notify();
        }
        match &mut self.view.mouse {
            Some(Mouse::Orbit { from, last, moved }) => {
                let far = (at.x - from.x).abs().max((at.y - from.y).abs());
                if *moved || far > px(CLICK_SLOP) {
                    let by = at - *last;
                    (*last, *moved) = (at, true);
                    self.view.orbit(by.x.into(), by.y.into());
                }
            }
            Some(Mouse::Pan(last)) => {
                let by = at - *last;
                *last = at;
                self.view.pan(by.x.into(), by.y.into());
            }
            Some(Mouse::Handle(drag)) => {
                let snap = Session::global(cx).read(cx).snap;
                if let Some(change) = drag.change(inside, &snap, &lens) {
                    self.move_objects(change, false, cx);
                }
            }
            None => {
                let hover = self.view.bounds.contains(&at).then(|| gizmo_of(self, cx)?.hit(inside, &lens)).flatten();
                if hover == self.view.hover {
                    return;
                }
                self.view.hover = hover;
            }
        }
        cx.notify();
    }

    fn release(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(Mouse::Orbit { from, moved: false, .. }) = self.view.mouse.take() {
            let at = self.view.inside(from);
            let adds = event.modifiers.control || event.modifiers.shift;
            match self.marker_at(at) {
                Some(entity) => self.choose(entity, adds, cx),
                None => self.view.pick = Some((at, adds)),
            }
            self.view.touch();
        }
        cx.notify();
    }

    /// The object with nothing to see whose icon is there.
    fn marker_at(&self, at: Vec2) -> Option<u64> {
        let lens = self.view.lens();
        let markers = self.view.reply.places.iter().filter(|place| place.hidden).filter_map(|place| Some((place.entity, lens.project(place.at.into())?.distance(at))));
        markers.filter(|(_, far)| *far < MARKER * 0.6).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(entity, _)| entity)
    }

    /// Esc during a drag: everything back to where it was.
    pub(super) fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let dragging = self.view.dragging();
        if dragging {
            self.view.mouse = None;
            self.move_objects(Change::default(), false, cx);
        }
        dragging
    }

    /// The picture with the handles and the icons, as big as its place.
    pub(super) fn render_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.view.drop_stale(window);
        let lens = self.view.lens();
        let connected = self.is_open(cx);
        let picture: AnyElement = match &self.view.image {
            Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Fill).when(!connected, |image| image.opacity(0.4)).into_any_element(),
            None => {
                let text = self.error.clone().map_or_else(|| tr("Loading the actor…"), SharedString::from);
                div().size_full().flex().items_center().justify_center().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
            }
        };
        let markers: Vec<AnyElement> = self
            .view
            .reply
            .places
            .iter()
            .filter(|place| place.hidden)
            .filter_map(|place| {
                let at = lens.project(place.at.into())?;
                let index = self.tree.objects.iter().position(|object| object.entity == place.entity)?;
                let object = &self.tree.objects[index];
                let (icon, color) = crate::actor_tree::icon_of(object, false, cx);
                // An object that only holds others needs no icon of its own.
                if icon == icons::EntityIcon::Empty.svg_name() || icon == icons::EntityIcon::Group.svg_name() {
                    return None;
                }
                let selected = self.selection.contains(&place.entity);
                Some(
                    div()
                        .absolute()
                        .left(px(at.x - MARKER * 0.5))
                        .top(px(at.y - MARKER * 0.5))
                        .size(px(MARKER))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(ui::with_alpha(if selected { ui::SELECTED } else { 0x101010 }, 0.7))
                        .child(icons::icon(icon, color, 14.))
                        .into_any_element(),
                )
            })
            .collect();
        let gizmo = gizmo_of(self, cx);
        let active = match &self.view.mouse {
            Some(Mouse::Handle(drag)) => Some(drag.handle),
            _ => self.view.hover,
        };
        let me = cx.entity().downgrade();
        let measured = me.clone();
        let cursor = match (&self.view.mouse, active) {
            (Some(Mouse::Pan(_)), _) => CursorStyle::ClosedHand,
            (_, Some(_)) => CursorStyle::PointingHand,
            _ => CursorStyle::Arrow,
        };
        div()
            .id("actor-view")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(0x202125))
            .cursor(cursor)
            .child(picture)
            .children(markers)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        // How many physical pixels the panel has: the image is rendered that way.
                        let side = |length: Pixels| ((f32::from(length) * scale / 8.).floor() as u32 * 8).max(64);
                        let wanted = [side(bounds.size.width), side(bounds.size.height)];
                        let _ = measured.update(cx, |this, _| (this.view.bounds, this.view.wanted) = (bounds, wanted));
                    },
                    move |bounds, _, window, _| {
                        if let Some(gizmo) = gizmo {
                            paint(&gizmo, active, &lens, bounds, window);
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(self.view_note())
            .drag_over::<DraggedAsset>(|style, _, _, _| style.border_2().border_color(rgb(ui::ACCENT)))
            .on_drop(cx.listener(|this, asset: &DraggedAsset, window, cx| {
                let at = this.view.inside(window.mouse_position());
                this.drop_asset(asset, None, Some(at), cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::press))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::press))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.view.zoom(f32::from(event.delta.pixel_delta(px(20.)).y) / 40.);
                cx.notify();
            }))
            .child(
                // The mouse is followed over the whole window: a drag goes on outside the picture.
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let moved = me.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |this, cx| this.mouse_move(event, cx));
                            }
                        });
                        let pressed = me.clone();
                        window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = pressed.update(cx, |this, _| this.pressed = true);
                            }
                        });
                        let released = me.clone();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = released.update(cx, |this, cx| {
                                    this.pressed = false;
                                    this.release(event, cx);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .into_any_element()
    }

    /// Where a dropped asset goes: on the ground of the actor, under the pointer.
    pub(super) fn ground_at(&self, at: Vec2) -> Option<Vec3> {
        let lens = self.view.lens();
        let point = lens.on_plane(at, Vec3::ZERO, Vec3::Z)?;
        // Almost parallel to the ground it would land very far.
        (point.distance(lens.eye) < self.view.reply.fit_distance.max(1.) * 6.).then_some(point)
    }
}

const LIT: u32 = 0xffd23a;

fn paint(gizmo: &Gizmo, active: Option<Handle>, lens: &Lens, bounds: Bounds<Pixels>, window: &mut Window) {
    let to_screen = |at: Vec3| lens.project(at).map(|at| point(bounds.origin.x + px(at.x), bounds.origin.y + px(at.y)));
    let color = |handle: Handle, axis: usize| -> Hsla { if active == Some(handle) { rgb(LIT).into() } else { ui::axis_color(axis).into() } };
    let Some(center) = to_screen(gizmo.at) else { return };
    if gizmo.mode == GizmoMode::Rotate {
        for axis in 0..3 {
            let handle = Handle::Axis(axis);
            let ring: Vec<_> = gizmo.ring(axis, lens).into_iter().filter_map(to_screen).collect();
            stroke(&ring, if active == Some(handle) { 3.5 } else { 2.5 }, color(handle, axis), window);
        }
        return;
    }
    if gizmo.mode == GizmoMode::Translate {
        for across in 0..3 {
            let handle = Handle::Plane(across);
            let corners: Vec<_> = gizmo.plane(across).into_iter().filter_map(to_screen).collect();
            if corners.len() == 4 {
                let color = color(handle, across);
                fill(&corners, color.opacity(if active == Some(handle) { 0.6 } else { 0.3 }), window);
                stroke(&[corners[0], corners[1], corners[2], corners[3], corners[0]], 1.5, color, window);
            }
        }
    }
    for axis in 0..3 {
        let handle = Handle::Axis(axis);
        let Some(end) = to_screen(gizmo.at + gizmo.axes.col(axis) * gizmo.length) else { continue };
        let color = color(handle, axis);
        stroke(&[center, end], if active == Some(handle) { 4. } else { 3. }, color, window);
        let way = Vec2::new((end.x - center.x).into(), (end.y - center.y).into()).normalize_or_zero();
        let side = way.perp();
        let at = |along: f32, across: f32| point(end.x + px(way.x * along + side.x * across), end.y + px(way.y * along + side.y * across));
        if gizmo.mode == GizmoMode::Scale {
            fill(&[at(-5., -5.), at(5., -5.), at(5., 5.), at(-5., 5.)], color, window);
        } else {
            fill(&[at(12., 0.), at(-3., 5.5), at(-3., -5.5)], color, window);
        }
    }
    let middle: Hsla = if active == Some(Handle::Center) { rgb(LIT).into() } else { rgb(0xe8e8e8).into() };
    let half = if gizmo.mode == GizmoMode::Scale { 5. } else { 3. };
    let corner = |x: f32, y: f32| point(center.x + px(x * half), center.y + px(y * half));
    fill(&[corner(-1., -1.), corner(1., -1.), corner(1., 1.), corner(-1., 1.)], middle, window);
}

fn stroke(points: &[Point<Pixels>], width: f32, color: Hsla, window: &mut Window) {
    let mut line = PathBuilder::stroke(px(width));
    draw(&mut line, points);
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
}

fn fill(points: &[Point<Pixels>], color: Hsla, window: &mut Window) {
    let mut shape = PathBuilder::fill();
    draw(&mut shape, points);
    shape.close();
    if let Ok(path) = shape.build() {
        window.paint_path(path, color);
    }
}

fn draw(builder: &mut PathBuilder, points: &[Point<Pixels>]) {
    for (index, at) in points.iter().enumerate() {
        if index == 0 { builder.move_to(*at) } else { builder.line_to(*at) }
    }
}
