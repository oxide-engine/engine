//! The editor of an effect: preview on the left, the stack of modules (or the
//! text) on the right.

use gpui_component::scroll::ScrollableElement as _;
use super::document::Document;
use super::modules;
use super::preview::{self, Preview, SPEEDS};
use super::widgets;
use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::material::picker::{ColorPicker, PickerEvent};
use crate::panels::asset_document;
use crate::project::ProjectState;
use crate::session::Session;
use crate::workspace::Workspace;
use crate::{actions, icons, ui};
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, Point, Render, ScrollEvent, SharedString, Subscription, Window, canvas, div, img, prelude::*, px, relative, rgb,
};
use gpui_component::input::{Editor as TextEditor, EditorState, InputEvent};
use oxide_project::AssetKind;
use oxide_render::effect_model::{AssetHint, ColorOverLife, EffectDef, MAX_CAPACITY, MODULE_KINDS, Module, Param, SizeOverLife, Stage, Widget};
use oxide_render::material_graph::core::Value;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

const SIDE: std::ops::RangeInclusive<f32> = 330. ..=760.;
/// Pixels of movement before a click on a colour becomes a drag.
const CLICK_SLOP: f32 = 3.;

type Measured = Rc<Cell<Bounds<Pixels>>>;

/// A parameter (`gravity.acceleration`, `capacity`) and the component of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    path: SharedString,
    index: usize,
}

enum Drag {
    Orbit(Point<Pixels>),
    Pan(Point<Pixels>),
    /// The border between preview and modules.
    Side { start: Pixels, width: f32 },
    /// The middle colour of a Color over Life: dragged it moves, clicked it changes.
    Middle { module: String, bounds: Bounds<Pixels>, start: Point<Pixels>, moved: bool },
    /// An end of a Size over Life (the full path of the parameter).
    Size { path: String, bounds: Bounds<Pixels>, top: f32 },
}

struct TextMode {
    editor: Entity<EditorState>,
    /// The text the box shows.
    shown: String,
    /// The first edit has already taken its undo step.
    edited: bool,
    _subscription: Subscription,
}

pub struct EffectEditor {
    focus: FocusHandle,
    pub doc: Document,
    pub preview: Preview,
    fields: Fields<Target>,
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
    drag: Option<Drag>,
    /// Closed modules, by id.
    collapsed: HashSet<String>,
    /// The module the keyboard acts on (Delete, Alt+↑/↓), by index.
    selected: Option<usize>,
    /// The stage whose list of modules to add is open.
    adding: Option<Stage>,
    side: f32,
    /// The text in place of the modules.
    as_text: bool,
    text: Option<TextMode>,
    window: Option<gpui::WindowId>,
}

/// Same characters, apart from line endings.
fn same_text(a: &str, b: &str) -> bool {
    a == b || a.replace("\r\n", "\n") == b.replace("\r\n", "\n")
}

fn number_of(value: &Value) -> f32 {
    match value {
        Value::Int(i) => *i as f32,
        Value::Float(x) => *x,
        _ => 0.,
    }
}

impl EffectEditor {
    pub fn new(doc: Document, cx: &mut Context<Self>) -> Self {
        // The file may change elsewhere (Particles panel, an external editor).
        cx.observe(&ProjectState::global(cx), |this, _, cx| {
            if this.doc.follow_file() {
                this.picker = None;
                cx.notify();
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            preview: Preview::new(doc.model()),
            // A file that cannot be read can only be fixed as text.
            as_text: doc.error.is_some(),
            doc,
            fields: Fields::default(),
            picker: None,
            drag: None,
            collapsed: HashSet::new(),
            selected: None,
            adding: None,
            side: 440.,
            text: None,
            window: None,
        }
    }

    pub fn as_text(&self) -> bool {
        self.as_text
    }

    /// Between the modules and the text. An invalid text stays a text.
    pub fn set_as_text(&mut self, on: bool, cx: &mut Context<Self>) -> bool {
        if !on && self.doc.error.is_some() {
            return false;
        }
        self.doc.settle();
        self.as_text = on;
        self.text = None;
        self.picker = None;
        cx.notify();
        true
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        self.step(Document::undo, cx)
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        self.step(Document::redo, cx)
    }

    fn step(&mut self, step: fn(&mut Document) -> bool, cx: &mut Context<Self>) -> bool {
        self.reset_editing();
        let done = step(&mut self.doc);
        self.as_text |= self.doc.error.is_some();
        cx.notify();
        done
    }

    fn reset_editing(&mut self) {
        self.picker = None;
        self.drag = None;
        if let Some(text) = &mut self.text {
            text.edited = false;
        }
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.reset_editing();
        self.doc.revert();
        cx.notify();
    }

    /// The whole text of the file, replaced.
    pub fn replace_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.reset_editing();
        self.doc.replace_text(text);
        self.as_text |= self.doc.error.is_some();
        cx.notify();
    }

    /// Writes the file: the game updates the effects of the scene.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self.sync_draft(cx);
        let path = self.doc.path.clone();
        match asset_document::save_draft(&path, cx) {
            Ok(()) => {
                self.doc.mark_saved();
                Self::tab_changed(cx);
                ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
                cx.notify();
                true
            }
            Err(error) => {
                let error = format!("{error:#}");
                Session::global(cx).update(cx, |session, _| {
                    session.log.editor(crate::log::Level::Error, trf("Cannot save {path}: {error}", &[("path", &path), ("error", &error)]));
                });
                crate::toasts::Toast::error(trf("Cannot save {path}", &[("path", &path)])).text(error).show(cx);
                false
            }
        }
    }

    fn tab_changed(cx: &mut Context<Self>) {
        let workspace = Workspace::global(cx);
        cx.defer(move |cx| workspace.update(cx, |_, cx| cx.notify()));
    }

    /// The document's draft follows what is shown (dot, confirmation on close).
    pub fn sync_draft(&mut self, cx: &mut Context<Self>) {
        if self.doc.sync_draft() {
            Self::tab_changed(cx);
        }
    }

    // ----- mouse

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.drag else { return };
        let share = |bounds: &Bounds<Pixels>| ((at.x - bounds.origin.x) / bounds.size.width.max(px(1.))).clamp(0., 1.);
        match drag {
            Drag::Orbit(last) => {
                let delta = at - *last;
                *last = at;
                self.preview.orbit(f32::from(delta.x), f32::from(delta.y));
            }
            Drag::Pan(last) => {
                let delta = at - *last;
                *last = at;
                self.preview.pan(f32::from(delta.x), f32::from(delta.y));
            }
            Drag::Side { start, width } => self.side = (*width - f32::from(at.x - *start)).clamp(*SIDE.start(), *SIDE.end()),
            Drag::Middle { module, bounds, start, moved } => {
                if !*moved && f32::from(at.x - start.x).abs() < CLICK_SLOP {
                    return;
                }
                if !std::mem::replace(moved, true) {
                    self.doc.checkpoint();
                }
                let time = (share(bounds) * 100.).round() / 100.;
                let path = format!("{module}.middle_time");
                self.doc.set_live(&path, &Value::Float(time.clamp(0.01, 0.99)));
            }
            Drag::Size { path, bounds, top } => {
                let height = 1. - (at.y - bounds.origin.y) / bounds.size.height.max(px(1.));
                let size = (height.clamp(0., 1.) * *top * 1000.).round() / 1000.;
                let path = path.clone();
                self.doc.set_live(&path, &Value::Float(size));
            }
        }
        cx.notify();
    }

    fn drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag.take() {
            None => return,
            Some(Drag::Middle { moved: false, start, module, .. }) => self.pick_color(format!("{module}.middle"), start, window, cx),
            Some(Drag::Size { .. } | Drag::Middle { .. }) => self.doc.settle(),
            Some(_) => {}
        }
        cx.notify();
    }

    fn pick_color(&mut self, field: String, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Value::Color(color)) = self.doc.model().get(&field) else { return };
        // The opacity of a light means nothing.
        let light = self.doc.model().resolve(&field).is_some_and(|path| path.starts_with("light"));
        let picker = cx.new(|cx| ColorPicker::new(color, !light, cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| {
            match event {
                PickerEvent::Begin => this.doc.checkpoint(),
                PickerEvent::Change(rgba) => {
                    this.doc.set_live(&field, &Value::Color(*rgba));
                }
                PickerEvent::End => this.doc.settle(),
                PickerEvent::Close => this.picker = None,
            }
            cx.notify();
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }

    /// Movement and release are always listened to: with a fast click the
    /// release arrives before the draw that follows the press.
    fn mouse_listeners(cx: &mut Context<Self>) -> AnyElement {
        let editor = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = editor.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| this.drag_to(event.position, cx));
                    }
                });
                let released = editor.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.drag_end(window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    // ----- bars and preview

    fn toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let dirty = self.doc.is_dirty();
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                ui::tool_button("fx-save", if dirty { tr("● Save") } else { tr("Save") }, dirty, cx.listener(|this, _, _, cx| {
                    this.save(cx);
                }))
                .tooltip(ui::tooltip(tr("Save the effect and update it in the level"))),
            )
            .child(
                ui::tool_button("fx-revert", tr("Revert"), false, cx.listener(|this, _, _, cx| this.revert(cx)))
                    .tooltip(ui::tooltip(tr("Go back to the saved effect")))
                    .when(!dirty, |b| b.opacity(0.45)),
            )
            .child(
                ui::tool_button("fx-undo", tr("↶ Undo"), false, cx.listener(|this, _, _, cx| {
                    this.undo(cx);
                }))
                .when(!self.doc.can_undo(), |b| b.opacity(0.45)),
            )
            .child(
                ui::tool_button("fx-redo", tr("↷ Redo"), false, cx.listener(|this, _, _, cx| {
                    this.redo(cx);
                }))
                .when(!self.doc.can_redo(), |b| b.opacity(0.45)),
            )
            .child(div().flex_1())
            .child(
                ui::icon_button("fx-text", "document", Some(tr("Edit as Text")), self.as_text, cx.listener(|this, _, _, cx| {
                    this.set_as_text(!this.as_text, cx);
                }))
                .tooltip(ui::tooltip(if self.as_text && self.doc.error.is_some() {
                    tr("Fix the text to go back to the modules")
                } else {
                    tr("Show the effect as text instead of modules")
                })),
            )
            .into_any_element()
    }

    fn preview_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let preview = &self.preview;
        let (paused, speed) = (preview.paused, preview.speed);
        let mut speeds = div().flex().items_center().gap(px(2.));
        for (index, value) in SPEEDS.into_iter().enumerate() {
            speeds = speeds.child(
                ui::tool_button(("fx-speed", index), format!("{value}×"), speed == value, cx.listener(move |this, _, _, cx| {
                    this.preview.speed = value;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Playback speed of the preview"))),
            );
        }
        let alive = preview.alive.to_string();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(0x2a2a2a))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .child(
                ui::icon_button("fx-restart", "restart", Some(tr("Restart")), false, cx.listener(|this, _, _, cx| {
                    this.preview.restart();
                    this.preview.paused = false;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Play the effect from the beginning"))),
            )
            .child(ui::icon_button(
                "fx-pause",
                if paused { "play" } else { "pause" },
                Some(if paused { tr("Play") } else { tr("Pause") }),
                paused,
                cx.listener(|this, _, _, cx| {
                    this.preview.paused = !this.preview.paused;
                    cx.notify();
                }),
            ))
            .child(
                ui::icon_button("fx-loop", "loop", Some(tr("Loop")), preview.looping, cx.listener(|this, _, _, cx| {
                    this.preview.looping = !this.preview.looping;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Start over when the effect ends"))),
            )
            .child(speeds)
            .child(
                ui::icon_button("fx-floor", "snap-grid", Some(tr("Floor")), preview.floor, cx.listener(|this, _, _, cx| {
                    this.preview.floor = !this.preview.floor;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Show the floor grid: one square is a meter"))),
            )
            .child(
                ui::tool_button("fx-view", tr("Reset View"), false, cx.listener(|this, _, _, cx| {
                    this.preview.reset_view(this.doc.model());
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Frame the whole effect"))),
            )
            .child(div().flex_1())
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).whitespace_nowrap().child(trf("{count} particles", &[("count", &alive)])))
            .into_any_element()
    }

    fn picture(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let preview = &self.preview;
        let picture: AnyElement = match &preview.image {
            Some(image) => img(image.clone()).size_full().object_fit(ObjectFit::Contain).when(!preview.connected, |i| i.opacity(0.4)).into_any_element(),
            None => {
                let text = match &preview.error {
                    Some(error) => SharedString::from(error.clone()),
                    None if Session::global(cx).read(cx).client().is_none() => tr("The preview appears as soon as the game is ready"),
                    None => tr("Loading the preview…"),
                };
                div().size_full().flex().items_center().justify_center().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
            }
        };
        let editor = cx.entity().downgrade();
        div()
            .id("fx-picture")
            .flex_1()
            .min_h(px(0.))
            .relative()
            .overflow_hidden()
            .bg(rgb(0x15161a))
            .cursor(CursorStyle::OpenHand)
            .child(
                // How many physical pixels the panel has: the image is rendered at that size.
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        let side = |length: Pixels| ((f32::from(length) * scale / 8.).floor() as u32 * 8).max(64);
                        let wanted = [side(bounds.size.width), side(bounds.size.height)];
                        let _ = editor.update(cx, |this, _| this.preview.wanted = wanted);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(picture)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.drag = Some(if event.modifiers.shift { Drag::Pan(event.position) } else { Drag::Orbit(event.position) });
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, _, _| this.drag = Some(Drag::Pan(event.position))))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, event: &MouseDownEvent, _, _| this.drag = Some(Drag::Pan(event.position))))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.preview.zoom(f32::from(event.delta.pixel_delta(px(20.)).y) / 40.);
                cx.notify();
            }))
            .into_any_element()
    }

    // ----- the stack of modules

    /// A bar with a colour: a click changes it.
    fn swatch(id: String, color: [f32; 4]) -> gpui::Stateful<gpui::Div> {
        div()
            .id(SharedString::from(id))
            .rounded(px(3.))
            .border_2()
            .border_color(rgb(0xd0d0d0))
            .hover(|s| s.border_color(rgb(0xffffff)))
            .cursor_pointer()
            .bg(fields::swatch_color(color))
    }

    /// Color over Life: the bar and its three colours, the middle one movable.
    fn gradient(&mut self, id: &str, color: &ColorOverLife, cx: &mut Context<Self>) -> AnyElement {
        let measured: Measured = Default::default();
        let measure = measured.clone();
        let painted = color.clone();
        let middle = color.middle_time.clamp(0., 1.);
        let picking = self.picker.is_some();
        let end = |param: &str, value: [f32; 4], left: f32, tip: &'static str, cx: &mut Context<Self>| {
            let path = format!("{id}.{param}");
            Self::swatch(format!("fx-{path}"), value)
                .absolute()
                .left(relative(left))
                .ml(px(-9.))
                .size(px(18.))
                .when(!picking, |s| s.tooltip(ui::tooltip(tr(tip))))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.pick_color(path.clone(), event.position(), window, cx)))
        };
        let start_swatch = end("start", color.start.0, 0., "Color and opacity at birth", cx);
        let end_swatch = end("end", color.end.0, 1., "Color and opacity at the end of life", cx);
        let module = id.to_owned();
        let middle_swatch = Self::swatch(format!("fx-{id}.middle"), color.middle.0)
            .absolute()
            .left(relative(middle))
            .ml(px(-9.))
            .size(px(18.))
            .rounded_full()
            .when(!picking, |s| s.tooltip(ui::tooltip(tr("Color and opacity halfway: click to change it, drag to move it"))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some(Drag::Middle { module: module.clone(), bounds: measured.get(), start: event.position, moved: false });
                }),
            );
        div()
            .px(px(22.))
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(canvas(move |bounds, _, _| measure.set(bounds), move |bounds, _, window, _| widgets::paint_gradient(bounds, &painted, window)).w_full().h(px(26.)))
            .child(div().relative().w_full().h(px(20.)).child(start_swatch).child(end_swatch).child(middle_swatch))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(div().ml(px(-10.)).child(tr("Birth")))
                    .child(div().mr(px(-10.)).child(tr("Death"))),
            )
            .into_any_element()
    }

    /// Size over Life, with the two ends draggable.
    fn size_curve(&mut self, id: &str, size: &SizeOverLife, cx: &mut Context<Self>) -> AnyElement {
        // While dragging, the scale stays still under the mouse.
        let top = match &self.drag {
            Some(Drag::Size { path, top, .. }) if path.starts_with(&format!("{id}.")) => *top,
            _ => widgets::size_top(size),
        };
        let measured: Measured = Default::default();
        let measure = measured.clone();
        let painted = size.clone();
        let handle = |param: &str, value: f32, left: f32, tip: &'static str, cx: &mut Context<Self>| {
            let measured = measured.clone();
            let path = format!("{id}.{param}");
            div()
                .id(SharedString::from(format!("fx-curve-{path}")))
                .absolute()
                .left(relative(left))
                .top(relative(1. - (value / top).clamp(0., 1.)))
                .ml(px(-6.))
                .mt(px(-6.))
                .size(px(12.))
                .rounded_full()
                .border_2()
                .border_color(rgb(0xffffff))
                .bg(rgb(ui::ACCENT))
                .cursor(CursorStyle::ResizeUpDown)
                .tooltip(ui::tooltip(tr(tip)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.doc.checkpoint();
                        this.drag = Some(Drag::Size { path: path.clone(), bounds: measured.get(), top });
                        cx.notify();
                    }),
                )
        };
        let start = handle("start", size.start, 0., "Drag to change the size at birth", cx);
        let end = handle("end", size.end, 1., "Drag to change the size at the end of life", cx);
        div()
            .px(px(22.))
            .py_2()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(64.))
                    .bg(rgb(0x191919))
                    .child(
                        canvas(move |bounds, _, _| measure.set(bounds), move |bounds, _, window, _| widgets::paint_size(bounds, &painted, top, window))
                            .absolute()
                            .size_full(),
                    )
                    .child(start)
                    .child(end),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn number(
        &mut self,
        path: &SharedString,
        index: usize,
        value: f32,
        letter: Option<(&'static str, u32)>,
        param: &Param,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options = NumberOptions { min: param.min.map(f64::from), max: param.max.map(f64::from), ..Default::default() };
        let axis = letter.map(|(letter, color)| (letter, Hsla::from(rgb(color))));
        fields::number_field(self, &format!("{path}|{index}"), f64::from(value), axis, options, Target { path: path.clone(), index }, window, cx)
    }

    fn toggle(&mut self, id: String, on: bool, tip: SharedString, set: impl Fn(&mut Self, bool) + 'static, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!("fx-toggle-{id}")))
            .w(px(30.))
            .h(px(16.))
            .flex_none()
            .p(px(2.))
            .flex()
            .when(on, |this| this.justify_end())
            .rounded_full()
            .bg(rgb(if on { ui::ACCENT } else { 0x4a4a4a }))
            .cursor_pointer()
            .tooltip(ui::tooltip(tip))
            .child(div().size(px(12.)).rounded_full().bg(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                set(this, !on);
                cx.notify();
            }))
            .into_any_element()
    }

    fn control(&mut self, path: SharedString, param: &'static Param, value: &Value, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let row = || div().flex().flex_1().min_w(px(0.)).items_center().gap_1();
        Some(match (param.widget, value) {
            (Widget::Number { slider, power }, _) => {
                // One field: the bar goes from `slider.0` to
                // `slider.1`, beyond it the number is typed (up to the limits).
                let options = NumberOptions {
                    min: param.min.map(f64::from),
                    max: param.max.map(f64::from),
                    slider: Some((slider.0.into(), slider.1.into())),
                    power: power.into(),
                    integer: matches!(value, Value::Int(_)),
                    angle: param.unit == "°",
                    ..Default::default()
                };
                let key = format!("{path}|0");
                let number = fields::number_field(self, &key, number_of(value).into(), None, options, Target { path, index: 0 }, window, cx);
                row().child(number).into_any_element()
            }
            (Widget::Range, Value::Vec2(range)) => {
                let low = self.number(&path, 0, range[0], Some(("Min", ui::TEXT_DIM)), param, window, cx);
                let high = self.number(&path, 1, range[1], Some(("Max", ui::TEXT_DIM)), param, window, cx);
                row().child(low).child(high).into_any_element()
            }
            (Widget::Vector, Value::Vec3(vector)) => {
                let mut row = row();
                for (index, axis) in [("X", ui::AXIS_X), ("Y", ui::AXIS_Y), ("Z", ui::AXIS_Z)].into_iter().enumerate() {
                    row = row.child(self.number(&path, index, vector[index], Some(axis), param, window, cx));
                }
                row.into_any_element()
            }
            (Widget::Choice(choices), Value::Text(current)) => {
                let mut row = row().flex_wrap().gap(px(3.));
                for (index, (choice, label)) in choices.iter().copied().enumerate() {
                    let path = path.clone();
                    row = row.child(
                        ui::tool_button(SharedString::from(format!("fx-{path}-{index}")), tr(label), choice == current, cx.listener(move |this, _, _, cx| {
                            this.doc.set(&path, &Value::Text(choice.to_owned()));
                            cx.notify();
                        }))
                        .px(px(6.)),
                    );
                }
                row.into_any_element()
            }
            (Widget::Toggle, Value::Bool(on)) => {
                let set = move |this: &mut Self, on: bool| {
                    this.doc.set(&path, &Value::Bool(on));
                };
                row().child(self.toggle(param.name.to_owned(), *on, tr(param.tip), set, cx)).into_any_element()
            }
            (Widget::Color, Value::Color(color)) => {
                let key = format!("fx-{path}");
                row()
                    .child(Self::swatch(key, *color).h(px(20.)).w_full().border_1().on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        this.pick_color(path.to_string(), event.position(), window, cx)
                    })))
                    .into_any_element()
            }
            (Widget::Asset(hint), Value::Texture(file)) => {
                let kinds = match hint {
                    AssetHint::Texture => vec![AssetKind::Texture],
                    AssetHint::Model => vec![AssetKind::Gltf],
                    AssetHint::VectorField => vec![AssetKind::VectorField],
                };
                fields::asset_field(&path, file, kinds, Target { path: path.clone(), index: 0 }, cx)
            }
            _ => return None,
        })
    }

    /// A parameter: label, control, unit and the way back to the saved value.
    fn row(&mut self, path: SharedString, param: &'static Param, saved: &EffectDef, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let value = self.doc.model().get(&path)?;
        let control = self.control(path.clone(), param, &value, window, cx)?;
        let original = saved.get(&path).filter(|original| *original != value);
        let label = ui::property_label(tr(param.label), 0).id(SharedString::from(format!("fx-label-{path}"))).tooltip(ui::tooltip(tr(param.tip)));
        Some(
            ui::property_row(
                label,
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap_2()
                    .child(control)
                    .child(div().w(px(26.)).flex_none().text_size(px(10.)).text_color(rgb(ui::TEXT_DIM)).whitespace_nowrap().child(param.unit))
                    .child(div().id(SharedString::from(format!("fx-reset-{path}"))).w(px(14.)).flex_none().when_some(original, |reset, original| {
                        reset
                            .cursor_pointer()
                            .opacity(0.6)
                            .hover(|style| style.opacity(1.))
                            .tooltip(ui::tooltip(tr("Back to the saved value")))
                            .child(icons::icon("restart", 0xc8c8c8, 11.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.doc.set(&path, &original);
                                cx.notify();
                            }))
                    })),
            )
            .into_any_element(),
        )
    }

    /// More particles than fit: said, with the remedy.
    fn capacity_warning(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.doc.model();
        let needed = model.steady_count().ceil();
        if needed <= model.capacity as f32 || needed > MAX_CAPACITY as f32 {
            return None;
        }
        let count = fields::format_number(f64::from(needed));
        Some(
            div()
                .mx_3()
                .my_1()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(3.))
                .bg(ui::with_alpha(ui::WARN, 0.12))
                .text_xs()
                .child(icons::icon("warning", ui::WARN, 13.))
                .child(div().flex_1().child(trf("The effect needs {count} particles: some disappear too early", &[("count", &count)])))
                .child(ui::tool_button("fx-capacity-fix", tr("Raise Max"), false, cx.listener(move |this, _, _, cx| {
                    this.doc.set("capacity", &Value::Float(needed));
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    /// The capacity of the emitter: how many particles live at the same time.
    fn capacity(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        const PARAM: Param = Param {
            name: "capacity",
            label: "Max Particles",
            unit: "",
            tip: "Particles alive at the same time, at most. Beyond it the oldest disappear",
            widget: Widget::Number { slider: (1., 100_000.), power: 4. },
            min: Some(1.),
            max: Some(MAX_CAPACITY as f32),
        };
        let saved = self.doc.saved().clone();
        let mut body = div().flex().flex_col().py_1();
        body = body.children(self.row("capacity".into(), &PARAM, &saved, window, cx));
        body.children(self.capacity_warning(cx)).into_any_element()
    }

    /// The header of a stage, with its button to add a module.
    fn stage_header(&mut self, stage: Stage, cx: &mut Context<Self>) -> AnyElement {
        let adding = self.adding == Some(stage);
        let title = tr(stage.title());
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(26.))
            .bg(rgb(0x232323))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(div().flex_1().text_xs().font_weight(gpui::FontWeight::BOLD).text_color(rgb(0xe0a03f)).child(title.clone()))
            .child(
                ui::icon_button(SharedString::from(format!("fx-add-{}", stage.key())), "create", Some(tr("Add")), adding, cx.listener(move |this, _, window, cx| {
                    this.adding = if this.adding == Some(stage) { None } else { Some(stage) };
                    this.focus.focus(window, cx);
                    cx.notify();
                }))
                .tooltip(ui::tooltip(trf("Add a module to {stage}", &[("stage", &title)]))),
            )
            .into_any_element()
    }

    /// The kinds of module a stage can have, to add one.
    fn catalog(&mut self, stage: Stage, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().py_1().bg(rgb(0x1e1e1e)).border_b_1().border_color(rgb(ui::BORDER));
        for kind in MODULE_KINDS.iter().filter(|kind| kind.stage == stage) {
            let key = kind.key;
            list = list.child(
                div()
                    .id(SharedString::from(format!("fx-catalog-{key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                    .child(icons::icon(kind.icon, 0xe0a03f, 14.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_sm().child(tr(kind.title)))
                            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(kind.description))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_module(key, None, cx);
                    })),
            );
        }
        list.into_any_element()
    }

    fn module(&mut self, index: usize, id: &str, saved: &EffectDef, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(module) = self.doc.model().modules.get(index).cloned() else { return div().into_any_element() };
        let info = module.info();
        let on = module.enabled();
        let open = on && !self.collapsed.contains(id);
        let selected = self.selected == Some(index);
        let title = match id.rsplit_once('_').filter(|(_, n)| n.parse::<u32>().is_ok()) {
            Some((_, n)) => format!("{} {n}", tr(info.title)),
            None => tr(info.title).to_string(),
        };
        let mut body = div().flex().flex_col().when(open, |body| body.pt_1().pb_2());
        if open {
            match &module {
                Module::ColorOverLife(color) => body = body.child(self.gradient(id, color, cx)),
                Module::SizeOverLife(size) => body = body.child(self.size_curve(id, size, cx)),
                _ => {}
            }
            for param in info.params {
                if modules::shown(&module, param.name) && !modules::drawn_by_widget(&module, param.name) {
                    body = body.children(self.row(format!("{id}.{}", param.name).into(), param, saved, window, cx));
                }
            }
        }
        let collapse_id = id.to_owned();
        let toggle = self.toggle(
            format!("module-{id}"),
            on,
            tr("Switch the module on or off: off, it stays in the stack and does nothing"),
            move |this, on| {
                this.enable_module(index, on);
            },
            cx,
        );
        let small = |name: &str, icon: &'static str, tip: SharedString, enabled: bool, action: fn(&mut Self, usize, &mut Context<Self>)| {
            ui::icon_button(SharedString::from(format!("fx-{name}-{index}")), icon, None, false, cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.focus.focus(window, cx);
                action(this, index, cx);
            }))
            .tooltip(ui::tooltip(tip))
            .when(!enabled, |b| b.opacity(0.35))
        };
        let (can_up, can_down) = (self.neighbour(index, -1).is_some(), self.neighbour(index, 1).is_some());
        let up = small("up", "move-up", tr("Move the module up (Alt+↑)"), can_up, |this, index, cx| {
            this.move_module(index, -1, cx);
        });
        let down = small("down", "move-down", tr("Move the module down (Alt+↓)"), can_down, |this, index, cx| {
            this.move_module(index, 1, cx);
        });
        let remove = small("remove", "trash", tr("Remove the module (Delete)"), true, |this, index, cx| {
            this.remove_module(index, cx);
        });
        div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .id(SharedString::from(format!("fx-module-{id}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(28.))
                    .bg(rgb(if selected { 0x37414f } else { 0x2e2e2e }))
                    .when(selected, |header| header.border_l_2().border_color(rgb(ui::ACCENT)))
                    .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                    .cursor_pointer()
                    .child(
                        div()
                            .id(SharedString::from(format!("fx-collapse-{id}")))
                            .w(px(12.))
                            .text_size(px(9.))
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(if open { "▼" } else { "▶" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.collapsed.remove(&collapse_id) {
                                    this.collapsed.insert(collapse_id.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .child(icons::icon(info.icon, if on { 0xe0a03f } else { 0x7a7a7a }, 14.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(if on { 0xe8e8e8 } else { ui::TEXT_DIM }))
                            .child(title),
                    )
                    .child(toggle)
                    .child(up)
                    .child(down)
                    .child(remove)
                    .tooltip(ui::tooltip(tr(info.description)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.selected = Some(index);
                        this.focus.focus(window, cx);
                        cx.notify();
                    })),
            )
            .child(body)
            .into_any_element()
    }

    /// The modules, grouped by stage: Emitter, Particle Spawn, Particle Update, Render.
    fn stack(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let saved = self.doc.saved().clone();
        let ids = self.doc.model().module_ids();
        let stages: Vec<(Stage, Vec<usize>)> =
            Stage::ALL.iter().map(|&stage| (stage, self.doc.model().stage(stage).map(|(index, _)| index).collect())).collect();
        let mut list = div().id("fx-modules").size_full().overflow_y_scrollbar();
        for (stage, indices) in stages {
            list = list.child(self.stage_header(stage, cx));
            if self.adding == Some(stage) {
                list = list.child(self.catalog(stage, cx));
            }
            if stage == Stage::Emit {
                list = list.child(self.capacity(window, cx));
            }
            for index in indices {
                list = list.child(self.module(index, &ids[index], &saved, window, cx));
            }
        }
        list.into_any_element()
    }

    // ----- changes to the stack

    /// The module of the same stage before (`-1`) or after (`1`) this one.
    fn neighbour(&self, index: usize, step: i32) -> Option<usize> {
        let model = self.doc.model();
        let stage = model.modules.get(index)?.info().stage;
        let same: Vec<usize> = model.stage(stage).map(|(i, _)| i).collect();
        let at = same.iter().position(|i| *i == index)?;
        same.get(at.checked_add_signed(step as isize)?).copied()
    }

    pub fn add_module(&mut self, key: &str, index: Option<usize>, cx: &mut Context<Self>) -> Option<usize> {
        let added = self.doc.edit_stack(|def| def.add_module(key, index));
        if added.is_some() {
            self.selected = added;
            self.adding = None;
        }
        cx.notify();
        added
    }

    pub fn remove_module(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        let done = self.doc.edit_stack(|def| def.remove_module(index)).is_some();
        if done {
            self.selected = None;
            self.picker = None;
        }
        cx.notify();
        done
    }

    /// One place up or down inside its stage.
    pub fn move_module(&mut self, index: usize, step: i32, cx: &mut Context<Self>) -> bool {
        let Some(to) = self.neighbour(index, step) else { return false };
        self.move_module_to(index, to, cx)
    }

    pub fn move_module_to(&mut self, index: usize, to: usize, cx: &mut Context<Self>) -> bool {
        let done = self.doc.edit_stack(|def| def.move_module(index, to).then_some(())).is_some();
        if done && self.selected == Some(index) {
            self.selected = Some(to);
        }
        cx.notify();
        done
    }

    pub fn enable_module(&mut self, index: usize, on: bool) -> bool {
        self.doc
            .edit_stack(|def| {
                let module = def.modules.get_mut(index)?;
                module.set_enabled(on);
                Some(())
            })
            .is_some()
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Selects a module (`None`: none) and opens or closes it.
    pub fn select_module(&mut self, index: Option<usize>, collapsed: Option<bool>, cx: &mut Context<Self>) {
        self.selected = index.filter(|i| *i < self.doc.model().modules.len());
        if let (Some(index), Some(collapsed)) = (self.selected, collapsed) {
            let id = self.doc.model().module_ids()[index].clone();
            if collapsed {
                self.collapsed.insert(id);
            } else {
                self.collapsed.remove(&id);
            }
        }
        cx.notify();
    }

    pub fn is_collapsed(&self, id: &str) -> bool {
        self.collapsed.contains(id)
    }

    /// Delete and Alt+↑/↓ on the selected module, when no field has the keyboard.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.as_text || !self.focus.is_focused(window) {
            return;
        }
        let Some(index) = self.selected else { return };
        let keys = &event.keystroke;
        let handled = match (keys.key.as_str(), keys.modifiers.alt) {
            ("delete", false) => self.remove_module(index, cx),
            ("up", true) => self.move_module(index, -1, cx),
            ("down", true) => self.move_module(index, 1, cx),
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn text_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let text = self.doc.text().to_owned();
        match &mut self.text {
            None => {
                let editor = cx.new(|cx| EditorState::new(window, cx).language("ron").default_value(text.clone()));
                let subscription = cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let typed = editor.read(cx).value().to_string();
                    let Some(mode) = &mut this.text else { return };
                    // Text set from here (undo, Revert) is not an edit.
                    if same_text(&typed, &mode.shown) {
                        return;
                    }
                    mode.shown = typed.clone();
                    if !std::mem::replace(&mut mode.edited, true) {
                        this.doc.checkpoint();
                    }
                    this.doc.set_text(typed);
                    cx.notify();
                });
                self.text = Some(TextMode { editor, shown: text, edited: false, _subscription: subscription });
            }
            Some(mode) if !same_text(&mode.shown, &text) => {
                mode.shown = text.clone();
                mode.editor.update(cx, |editor, cx| editor.set_value(text, window, cx));
            }
            Some(_) => {}
        }
        let editor = self.text.as_ref().map(|mode| mode.editor.clone());
        let error = self.doc.error.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(error.map(|error| div().px_3().py_1().bg(ui::with_alpha(ui::ERROR, 0.15)).text_xs().text_color(rgb(ui::ERROR)).child(error)))
            .children(editor.map(|editor| div().flex_1().min_h(px(0.)).child(TextEditor::new(&editor).h_full())))
            .into_any_element()
    }
}

impl FieldHost for EffectEditor {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn begin_scrub(&mut self, _: &Target, _: &mut Context<Self>) {
        self.doc.checkpoint();
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.doc.model().get(&target.path) else { return };
        let after = match edit {
            FieldEdit::Number(number) => fields::with_component(&before, target.index, number),
            FieldEdit::Text(text) => Value::Texture(text),
        };
        if live {
            self.doc.set_live(&target.path, &after);
        } else {
            // A drag back to where it started leaves no step.
            self.doc.set(&target.path, &after);
            self.doc.settle();
        }
        cx.notify();
    }
}

impl Focusable for EffectEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EffectEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // In another window (detached document) the text boxes are rebuilt.
        let window_id = window.window_handle().window_id();
        if self.window != Some(window_id) {
            self.window = Some(window_id);
            self.fields = Fields::default();
            self.text = None;
        }
        preview::tick(self, window, cx);
        self.sync_draft(cx);

        let toolbar = self.toolbar(cx);
        let picture = self.picture(cx);
        let bar = self.preview_bar(cx);
        let side: AnyElement = if self.as_text {
            self.text_view(window, cx)
        } else {
            self.stack(window, cx)
        };
        let splitter = div()
            .id("fx-splitter")
            .w(px(5.))
            .h_full()
            .flex_none()
            .bg(rgb(ui::BORDER))
            .hover(|style| style.bg(rgb(ui::ACCENT)))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some(Drag::Side { start: event.position.x, width: this.side });
                }),
            );
        let focus = self.focus.clone();
        div()
            .track_focus(&focus)
            .key_context("EffectEditor")
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| {
                this.undo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| {
                this.redo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(picture).child(bar))
                    .child(splitter)
                    .child(div().w(px(self.side)).flex_none().h_full().min_h(px(0.)).child(side)),
            )
            .children(self.picker.as_ref().map(|(picker, at, _)| crate::material::editor::picker_overlay(picker.clone(), *at)))
            .child(Self::mouse_listeners(cx))
            .child(fields::scrub_listeners(cx))
    }
}
