//! The curve editor: an easing curve (`oxide_curve::Ease`) drawn large, with its
//! two handles to drag, the named presets, a dot that moves as the curve says,
//! the four numbers and the text of CSS (`docs/curves.md`).
//!
//! It is made to be used wherever something goes from one state to another over
//! time (a camera transition today, a sequencer or an animation tomorrow): it
//! knows nothing of what the curve is for. It emits [`CurveEvent`] and the host
//! writes the value. A whole drag sits between a `Begin` and an `End`: a single
//! undo step. [`thumbnail`] draws a curve small, for a row or a button.
//!
//! In Details every field of type `oxide_spline::EaseCurve` uses it by itself.

use crate::i18n::{tr, tr_dyn};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::ui;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, Context, DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, SharedString, Window, canvas, div, fill, point, prelude::*, px, relative, rgb, size,
};
use oxide_curve::{Ease, PRESETS, REACH};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: f32 = 300.;
const PLOT_WIDTH: f32 = WIDTH - 26.;
const PLOT_HEIGHT: f32 = 210.;
/// Room left and right of the plot, for the handles at the edges.
const MARGIN: f32 = 12.;
/// Pixels around a handle that still take it.
const GRAB: f32 = 14.;
/// Straight pieces of a drawn curve.
const PIECES: usize = 48;
/// The curve and its handles.
const CURVE_COLOR: u32 = 0xf0f0f0;
const HANDLE_COLORS: [u32; 2] = [0xff9f43, 0x4fc3f7];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveEvent {
    /// An edit begins (a drag, a preset or a typed value).
    Begin,
    Change(Ease),
    End,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    X1,
    Y1,
    X2,
    Y2,
    Css,
}

pub struct CurveEditor {
    focus: FocusHandle,
    ease: Ease,
    /// The handle being dragged (0: the one of the start).
    drag: Option<usize>,
    /// What the plot shows from bottom to top: it stays still during a drag.
    view: (f32, f32),
    plot: Rc<Cell<Bounds<Pixels>>>,
    fields: Fields<Field>,
    /// A numeric field is being dragged: the `Begin` has already gone out.
    scrub_open: bool,
}

impl EventEmitter<CurveEvent> for CurveEditor {}

/// The range to show so that the handles are inside, with some room.
fn view_for(ease: &Ease) -> (f32, f32) {
    let low = ease.y1.min(ease.y2).min(0.0);
    let high = ease.y1.max(ease.y2).max(1.0);
    (low.min(-0.1) - 0.15, high.max(1.1) + 0.15)
}

/// Where a point of the curve is in the plot, in pixels from its corner.
fn to_plot(view: (f32, f32), width: f32, height: f32, (x, y): (f32, f32)) -> (f32, f32) {
    let across = MARGIN + x * (width - 2. * MARGIN);
    (across, height * (1. - (y - view.0) / (view.1 - view.0)))
}

fn from_plot(view: (f32, f32), width: f32, height: f32, (x, y): (f32, f32)) -> (f32, f32) {
    ((x - MARGIN) / (width - 2. * MARGIN), view.0 + (1. - y / height) * (view.1 - view.0))
}

/// The name of a curve: its preset, or `Custom`.
pub fn name(ease: &Ease) -> SharedString {
    ease.preset().map_or_else(|| tr("Custom"), |preset| tr_dyn(preset.name))
}

/// A curve drawn small; it fills what it is put in.
pub fn thumbnail(ease: Ease, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let points: Vec<(f32, f32)> = (0..=24).map(|step| ease.point(step as f32 / 24.)).collect();
            let low = points.iter().fold(0f32, |low, p| low.min(p.1));
            let high = points.iter().fold(1f32, |high, p| high.max(p.1));
            let at = |(x, y): (f32, f32)| {
                let pad = 3.;
                let (width, height) = (f32::from(bounds.size.width) - 2. * pad, f32::from(bounds.size.height) - 2. * pad);
                point(bounds.origin.x + px(pad + x * width), bounds.origin.y + px(pad + (1. - (y - low) / (high - low)) * height))
            };
            stroke(points.into_iter().map(at), 1.5, rgb(color).into(), window);
        },
    )
    .size_full()
}

fn stroke(points: impl IntoIterator<Item = Point<Pixels>>, width: f32, color: Hsla, window: &mut Window) {
    let mut line = PathBuilder::stroke(px(width));
    for (index, at) in points.into_iter().enumerate() {
        if index == 0 { line.move_to(at) } else { line.line_to(at) }
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
}

/// The editor next to the point `at` of the window, over everything.
pub fn overlay(editor: Entity<CurveEditor>, at: Point<Pixels>) -> impl IntoElement {
    gpui::deferred(gpui::anchored().position(point(at.x + px(14.), at.y + px(10.))).snap_to_window_with_margin(px(8.)).child(editor)).with_priority(2)
}

impl CurveEditor {
    pub fn new(ease: Ease, cx: &mut Context<Self>) -> Self {
        let ease = ease.sanitized();
        Self { focus: cx.focus_handle(), ease, drag: None, view: view_for(&ease), plot: Rc::default(), fields: Fields::default(), scrub_open: false }
    }

    /// The value changed elsewhere (undo): shown, not emitted.
    pub fn show(&mut self, ease: Ease, cx: &mut Context<Self>) {
        let ease = ease.sanitized();
        if self.drag.is_none() && !self.scrub_open && ease != self.ease {
            self.ease = ease;
            self.view = view_for(&ease);
            cx.notify();
        }
    }

    /// A drag or a typed value is going on.
    pub fn is_editing(&self) -> bool {
        self.drag.is_some() || self.scrub_open
    }

    /// Sets a whole curve as one edit.
    pub fn choose(&mut self, ease: Ease, cx: &mut Context<Self>) {
        cx.emit(CurveEvent::Begin);
        self.ease = ease.sanitized();
        cx.emit(CurveEvent::Change(self.ease));
        self.end(cx);
    }

    fn end(&mut self, cx: &mut Context<Self>) {
        self.view = view_for(&self.ease);
        cx.emit(CurveEvent::End);
        cx.notify();
    }

    fn handle(&self, index: usize) -> (f32, f32) {
        if index == 0 { (self.ease.x1, self.ease.y1) } else { (self.ease.x2, self.ease.y2) }
    }

    fn set_handle(&mut self, index: usize, (x, y): (f32, f32)) {
        // Three decimals: what is written is what is read.
        let round = |value: f32| (value * 1000.).round() / 1000.;
        let (x, y) = (round(x.clamp(0., 1.)), round(y.clamp(REACH.0, REACH.1)));
        if index == 0 { (self.ease.x1, self.ease.y1) = (x, y) } else { (self.ease.x2, self.ease.y2) = (x, y) }
    }

    /// The handle nearest to a press; far from both, the one of that half.
    fn grabbed(&self, at: (f32, f32), width: f32, height: f32) -> usize {
        let distance = |index: usize| {
            let (x, y) = to_plot(self.view, width, height, self.handle(index));
            (x - at.0).hypot(y - at.1)
        };
        let (first, second) = (distance(0), distance(1));
        if first.min(second) <= GRAB {
            return usize::from(second < first);
        }
        usize::from(at.0 > width / 2.)
    }

    fn local(&self, position: Point<Pixels>) -> ((f32, f32), f32, f32) {
        let bounds = self.plot.get();
        let at = (f32::from(position.x - bounds.origin.x), f32::from(position.y - bounds.origin.y));
        (at, f32::from(bounds.size.width).max(1.), f32::from(bounds.size.height).max(1.))
    }

    fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let (at, width, height) = self.local(event.position);
        self.drag = Some(self.grabbed(at, width, height));
        cx.emit(CurveEvent::Begin);
        self.drag_to(event.position, event.modifiers.shift, cx);
    }

    fn drag_to(&mut self, position: Point<Pixels>, snap: bool, cx: &mut Context<Self>) {
        let Some(index) = self.drag else { return };
        let (at, width, height) = self.local(position);
        let (mut x, mut y) = from_plot(self.view, width, height, at);
        if snap {
            // Shift: steps of a tenth.
            (x, y) = ((x * 10.).round() / 10., (y * 10.).round() / 10.);
        }
        self.set_handle(index, (x, y));
        cx.emit(CurveEvent::Change(self.ease));
        cx.notify();
    }

    fn plot(&self, cx: &mut Context<Self>) -> AnyElement {
        let (ease, view, cell) = (self.ease, self.view, self.plot.clone());
        let held = self.drag;
        let picture = canvas(
            move |bounds, _, _| cell.set(bounds),
            move |bounds, _, window, _| {
                let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let at = |p: (f32, f32)| {
                    let (x, y) = to_plot(view, width, height, p);
                    point(bounds.origin.x + px(x), bounds.origin.y + px(y))
                };
                // Between start and end the ground is lighter: outside it the curve goes past them.
                let (top, bottom) = (at((0., 1.)), at((1., 0.)));
                window.paint_quad(fill(Bounds::from_corners(top, bottom), rgb(0x1e1e1e)));
                for line in 0..=4 {
                    let part = line as f32 / 4.;
                    let ink = rgb(if line % 4 == 0 { 0x474747 } else { 0x2b2b2b });
                    let (across, up) = (at((0., part)), at((part, 1.)));
                    window.paint_quad(fill(Bounds::new(across, size(bottom.x - top.x, px(1.))), ink));
                    window.paint_quad(fill(Bounds::new(up, size(px(1.), bottom.y - top.y)), ink));
                }
                let ends = [(0., 0.), (1., 1.)];
                let handles = [(ease.x1, ease.y1), (ease.x2, ease.y2)];
                for index in 0..2 {
                    stroke([at(ends[index]), at(handles[index])], 1.5, rgb(HANDLE_COLORS[index]).into(), window);
                }
                stroke((0..=PIECES).map(|step| at(ease.point(step as f32 / PIECES as f32))), 2.5, rgb(CURVE_COLOR).into(), window);
                let dot = |centre: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window| {
                    let corner = point(centre.x - px(radius), centre.y - px(radius));
                    window.paint_quad(fill(Bounds::new(corner, size(px(radius * 2.), px(radius * 2.))), color).corner_radii(px(radius)));
                };
                for index in 0..2 {
                    dot(at(ends[index]), 3.5, rgb(CURVE_COLOR).into(), window);
                    let radius = if held == Some(index) { 8. } else { 6.5 };
                    dot(at(handles[index]), radius, rgb(0x101010).into(), window);
                    dot(at(handles[index]), radius - 1.5, rgb(HANDLE_COLORS[index]).into(), window);
                }
            },
        )
        .size_full();
        div()
            .id("curve-plot")
            .w(px(PLOT_WIDTH))
            .h(px(PLOT_HEIGHT))
            .rounded(px(4.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(ui::BORDER))
            .bg(rgb(ui::DARK_BG))
            .cursor_pointer()
            .child(picture)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(event, cx)))
            .into_any_element()
    }

    /// A dot that goes from left to right as the curve says, over and over.
    fn motion(&self) -> AnyElement {
        const RUN: f32 = 0.75;
        // Room for the curves that go past the ends.
        const PAD: f32 = 0.16;
        let ease = self.ease;
        div()
            .relative()
            .w_full()
            .h(px(14.))
            .child(div().absolute().top(px(6.)).left(relative(PAD)).right(relative(PAD)).h(px(2.)).rounded_full().bg(rgb(0x474747)))
            .child(
                div().absolute().top(px(1.)).ml(px(-6.)).size(px(12.)).rounded_full().bg(rgb(ui::ACCENT)).with_animation(
                    "curve-motion",
                    Animation::new(Duration::from_millis(1800)).repeat(),
                    move |dot, delta| {
                        // A pause at each end.
                        let way = ease.at((delta - (1. - RUN) / 2.) / RUN);
                        dot.left(relative((PAD + way * (1. - 2. * PAD)).clamp(0.02, 0.98)))
                    },
                ),
            )
            .into_any_element()
    }

    fn presets(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.ease.preset();
        // The presets come in threes (in, out, in and out): a column each.
        let mut grid = div().flex().gap(px(4.));
        for (family, presets) in PRESETS.chunks(3).enumerate() {
            let mut column = div().flex().flex_col().flex_1().gap(px(4.));
            for (index, preset) in presets.iter().enumerate() {
                let on = current.is_some_and(|current| current.name == preset.name);
                column = column.child(
                    div()
                        .id(("curve-preset", family * 3 + index))
                        .h(px(26.))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(rgb(if on { ui::ACCENT } else { 0x3c3c3c }))
                        .bg(rgb(if on { 0x1d3d5e } else { 0x1a1a1a }))
                        .hover(|this| this.bg(rgb(0x3d3d3d)))
                        .cursor_pointer()
                        .child(thumbnail(preset.ease, if on { 0xffffff } else { 0xc8c8c8 }))
                        .tooltip(ui::tooltip(tr_dyn(preset.name)))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(preset.ease, cx))),
                );
            }
            grid = grid.child(column);
        }
        grid.into_any_element()
    }
}

impl FieldHost for CurveEditor {
    type Target = Field;

    fn fields(&mut self) -> &mut Fields<Field> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn begin_scrub(&mut self, _: &Field, cx: &mut Context<Self>) {
        self.scrub_open = true;
        cx.emit(CurveEvent::Begin);
    }

    fn apply_field(&mut self, field: &Field, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let mut ease = self.ease;
        match (field, edit) {
            (Field::Css, FieldEdit::Text(text)) => match Ease::parse(&text) {
                Some(typed) => ease = typed,
                // Not a curve: the box goes back to the one there was.
                None => return cx.notify(),
            },
            (Field::X1, FieldEdit::Number(value)) => ease.x1 = value as f32,
            (Field::Y1, FieldEdit::Number(value)) => ease.y1 = value as f32,
            (Field::X2, FieldEdit::Number(value)) => ease.x2 = value as f32,
            (Field::Y2, FieldEdit::Number(value)) => ease.y2 = value as f32,
            _ => return,
        }
        if !live && !self.scrub_open {
            cx.emit(CurveEvent::Begin);
        }
        self.ease = ease.sanitized();
        cx.emit(CurveEvent::Change(self.ease));
        if !live {
            self.scrub_open = false;
            self.end(cx);
        }
        cx.notify();
    }
}

impl Focusable for CurveEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CurveEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ease = self.ease;
        let across = NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.005), no_bar: true, ..Default::default() };
        let up = NumberOptions { min: Some(f64::from(REACH.0)), max: Some(f64::from(REACH.1)), step: Some(0.005), no_bar: true, ..Default::default() };
        let mut numbers = div().flex().gap_1();
        for (key, field, value, options, handle, letter) in [
            ("x1", Field::X1, ease.x1, across, 0, "X"),
            ("y1", Field::Y1, ease.y1, up, 0, "Y"),
            ("x2", Field::X2, ease.x2, across, 1, "X"),
            ("y2", Field::Y2, ease.y2, up, 1, "Y"),
        ] {
            let axis = Some((letter, rgb(HANDLE_COLORS[handle]).into()));
            numbers = numbers.child(fields::number_field(self, key, f64::from((value * 1000.).round()) / 1000., axis, options, field, window, cx));
        }
        let css = fields::text_field(self, "css", &ease.css(), "0.4, 0, 0.2, 1", Field::Css, window, cx);
        let plot = self.plot(cx);
        let presets = self.presets(cx);

        div()
            .id("curve-editor")
            .track_focus(&self.focus)
            .occlude()
            .w(px(WIDTH))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(6.))
            .shadow_lg()
            .text_color(rgb(ui::TEXT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(CurveEvent::Close)))
            // While typing in a field, Escape is an action of the field: we catch it first.
            .capture_action(cx.listener(|_, _: &gpui_component::input::Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(CurveEvent::Close);
            }))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(CurveEvent::Close);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(crate::icons::icon("curve", 0xd0d0d0, 14.))
                    .child(div().flex_1().child(name(&ease)))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Shift: steps of 0.1"))),
            )
            .child(plot)
            .child(self.motion())
            .child(presets)
            .child(numbers)
            .child(div().flex().items_center().gap_1().child(div().w(px(36.)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child("CSS")).child(css))
            .child({
                // The drag continues outside the editor too.
                let editor = cx.entity().downgrade();
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let moved = editor.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = moved.update(cx, |this, cx| this.drag_to(event.position, event.modifiers.shift, cx));
                            }
                        });
                        let released = editor.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = released.update(cx, |this, cx| {
                                    if this.drag.take().is_some() {
                                        this.end(cx);
                                    }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            .child(fields::scrub_listeners(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plot_goes_there_and_back() {
        let view = view_for(&Ease::named("Back Out").unwrap());
        for at in [(0., 0.), (1., 1.), (0.34, 1.56), (0.5, -0.2)] {
            let (x, y) = to_plot(view, 274., 210., at);
            let back = from_plot(view, 274., 210., (x, y));
            assert!((back.0 - at.0).abs() < 1e-4 && (back.1 - at.1).abs() < 1e-4, "{at:?} -> {back:?}");
        }
    }

    #[test]
    fn every_handle_of_the_presets_is_in_view() {
        for preset in PRESETS {
            let view = view_for(&preset.ease);
            for handle in [(preset.ease.x1, preset.ease.y1), (preset.ease.x2, preset.ease.y2)] {
                let (x, y) = to_plot(view, PLOT_WIDTH, PLOT_HEIGHT, handle);
                assert!((0. ..=PLOT_WIDTH).contains(&x) && (7. ..=PLOT_HEIGHT - 7.).contains(&y), "{}: {x} {y}", preset.name);
            }
        }
    }
}
