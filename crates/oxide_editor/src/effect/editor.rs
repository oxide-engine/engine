//! L'editor di un effetto: anteprima a sinistra, moduli (o testo) a destra.

use super::document::Document;
use super::modules::{self, Field, MODULES, Module, Scale, Widget};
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
    AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    Pixels, Point, Render, ScrollEvent, SharedString, Subscription, Window, canvas, div, img, prelude::*, px, relative, rgb,
};
use gpui_component::input::{Editor as TextEditor, EditorState, InputEvent};
use oxide_render::effect_model::EffectModel;
use oxide_render::material_graph::core::Value;
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

const LABEL_WIDTH: f32 = 112.;
const SIDE: std::ops::RangeInclusive<f32> = 330. ..=760.;
/// Pixel di movimento prima che un click su un colore diventi un trascinamento.
const CLICK_SLOP: f32 = 3.;

type Measured = Rc<Cell<Bounds<Pixels>>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    field: &'static str,
    index: usize,
}

enum Drag {
    Orbit(Point<Pixels>),
    Pan(Point<Pixels>),
    /// Il bordo fra anteprima e moduli.
    Side { start: Pixels, width: f32 },
    Slider { field: &'static str, bounds: Bounds<Pixels>, scale: Scale },
    /// Il colore di mezzo: trascinato cambia posizione, cliccato si modifica.
    Middle { bounds: Bounds<Pixels>, start: Point<Pixels>, moved: bool },
    Size { field: &'static str, bounds: Bounds<Pixels>, top: f32 },
}

struct TextMode {
    editor: Entity<EditorState>,
    /// Il testo che la casella mostra.
    shown: String,
    /// La prima modifica ha già preso il suo passo di annulla.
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
    collapsed: HashSet<&'static str>,
    side: f32,
    /// Il testo al posto dei moduli.
    as_text: bool,
    text: Option<TextMode>,
    window: Option<gpui::WindowId>,
}

/// Stessi caratteri, a parte i fine riga.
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
        // Il file può cambiare altrove (pannello Particles, un editor esterno).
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
            // Un file che non si legge si può solo correggere come testo.
            as_text: doc.error.is_some(),
            doc,
            fields: Fields::default(),
            picker: None,
            drag: None,
            collapsed: HashSet::new(),
            side: 440.,
            text: None,
            window: None,
        }
    }

    pub fn as_text(&self) -> bool {
        self.as_text
    }

    /// Fra i moduli e il testo. Un testo non valido resta un testo.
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

    /// Il testo intero del file, sostituito.
    pub fn replace_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.reset_editing();
        self.doc.replace_text(text);
        self.as_text |= self.doc.error.is_some();
        cx.notify();
    }

    /// Scrive il file: il gioco aggiorna gli effetti della scena.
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

    /// La bozza del documento segue ciò che si vede (pallino, conferma alla chiusura).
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
            Drag::Slider { field, bounds, scale } => {
                let value = scale.value(share(bounds));
                self.doc.set_live(field, &Value::Float(value));
            }
            Drag::Middle { bounds, start, moved } => {
                if !*moved && f32::from(at.x - start.x).abs() < CLICK_SLOP {
                    return;
                }
                if !std::mem::replace(moved, true) {
                    self.doc.checkpoint();
                }
                let time = (share(bounds) * 100.).round() / 100.;
                self.doc.set_live("color_mid_time", &Value::Float(time.clamp(0.01, 0.99)));
            }
            Drag::Size { field, bounds, top } => {
                let height = 1. - (at.y - bounds.origin.y) / bounds.size.height.max(px(1.));
                let size = (height.clamp(0., 1.) * *top * 1000.).round() / 1000.;
                self.doc.set_live(field, &Value::Float(size));
            }
        }
        cx.notify();
    }

    fn drag_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.drag.take() {
            None => return,
            Some(Drag::Middle { moved: false, start, .. }) => self.pick_color("color_mid", start, window, cx),
            Some(Drag::Slider { .. } | Drag::Size { .. } | Drag::Middle { .. }) => self.doc.settle(),
            Some(_) => {}
        }
        cx.notify();
    }

    fn pick_color(&mut self, field: &'static str, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Value::Color(color)) = self.doc.model().get(field) else { return };
        // L'opacità di una luce non vuol dire nulla.
        let picker = cx.new(|cx| ColorPicker::new(color, field != "light.color", cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| {
            match event {
                PickerEvent::Begin => this.doc.checkpoint(),
                PickerEvent::Change(rgba) => {
                    this.doc.set_live(field, &Value::Color(*rgba));
                }
                PickerEvent::End => this.doc.settle(),
                PickerEvent::Close => this.picker = None,
            }
            cx.notify();
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }

    /// Il movimento e il rilascio si ascoltano sempre: con un click veloce il
    /// rilascio arriva prima del disegno che segue la pressione.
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

    // ----- barre e anteprima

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
                // Quanti pixel fisici ha il pannello: l'immagine si rende così.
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

    // ----- i campi

    /// Una barra con la parte piena: il click e il trascinamento cambiano il valore.
    fn slider(&mut self, field: &'static str, value: f32, scale: Scale, cx: &mut Context<Self>) -> AnyElement {
        let measured: Measured = Default::default();
        let measure = measured.clone();
        let filled = relative(scale.position(value));
        let dragging = matches!(&self.drag, Some(Drag::Slider { field: dragged, .. }) if *dragged == field);
        div()
            .id(SharedString::from(format!("fx-slider-{field}")))
            .flex_1()
            .min_w(px(50.))
            .h(px(20.))
            .flex()
            .items_center()
            .relative()
            .cursor_pointer()
            .child(canvas(move |bounds, _, _| measure.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(ui::INPUT_BG))
                    .child(div().absolute().left_0().top_0().h_full().w(filled).rounded_full().bg(rgb(ui::ACCENT)))
                    .child(div().absolute().top(px(-4.)).left(filled).ml(px(-6.)).size(px(12.)).rounded_full().bg(rgb(if dragging { 0xffffff } else { 0xc8c8c8 }))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.doc.checkpoint();
                    this.drag = Some(Drag::Slider { field, bounds: measured.get(), scale });
                    this.drag_to(event.position, cx);
                }),
            )
            .into_any_element()
    }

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

    /// Il colore lungo la vita: la barra e i tre colori, quello di mezzo mobile.
    fn gradient(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.doc.model().clone();
        let measured: Measured = Default::default();
        let measure = measured.clone();
        let painted = model.clone();
        let middle = model.color_mid_time.clamp(0., 1.);
        let picking = self.picker.is_some();
        let end = |field: &'static str, color: [f32; 4], left: f32, tip: &'static str, cx: &mut Context<Self>| {
            Self::swatch(format!("fx-{field}"), color)
                .absolute()
                .left(relative(left))
                .ml(px(-9.))
                .size(px(18.))
                .when(!picking, |s| s.tooltip(ui::tooltip(tr(tip))))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.pick_color(field, event.position(), window, cx)))
        };
        let start_swatch = end("color_start", model.color_start.0, 0., "Color and opacity at birth", cx);
        let end_swatch = end("color_end", model.color_end.0, 1., "Color and opacity at the end of life", cx);
        let middle_swatch = Self::swatch("fx-color_mid".into(), model.color_mid.0)
            .absolute()
            .left(relative(middle))
            .ml(px(-9.))
            .size(px(18.))
            .rounded_full()
            .when(self.picker.is_none(), |s| s.tooltip(ui::tooltip(tr("Color and opacity halfway: click to change it, drag to move it"))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag = Some(Drag::Middle { bounds: measured.get(), start: event.position, moved: false });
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

    /// La dimensione lungo la vita, con i due estremi trascinabili.
    fn size_curve(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.doc.model().clone();
        // Trascinando, la scala resta ferma sotto il mouse.
        let top = match &self.drag {
            Some(Drag::Size { top, .. }) => *top,
            _ => widgets::size_top(&model),
        };
        let measured: Measured = Default::default();
        let measure = measured.clone();
        let painted = model.clone();
        let handle = |field: &'static str, size: f32, left: f32, tip: &'static str, cx: &mut Context<Self>| {
            let measured = measured.clone();
            div()
                .id(SharedString::from(format!("fx-curve-{field}")))
                .absolute()
                .left(relative(left))
                .top(relative(1. - (size / top).clamp(0., 1.)))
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
                        this.drag = Some(Drag::Size { field, bounds: measured.get(), top });
                        cx.notify();
                    }),
                )
        };
        let start = handle("size_start", model.size_start, 0., "Drag to change the size at birth", cx);
        let end = handle("size_end", model.size_end, 1., "Drag to change the size at the end of life", cx);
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

    /// La texture delle particelle.
    fn texture_field(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fields::text_field(self, "texture", path, "textures/name.png", Target { field: "texture", index: 0 }, window, cx)
    }

    fn number(
        &mut self,
        field: &'static str,
        index: usize,
        value: f32,
        letter: Option<(&'static str, u32)>,
        min: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options = NumberOptions { min: min.map(f64::from), max: modules::limits(field).1.map(f64::from), ..Default::default() };
        let axis = letter.map(|(letter, color)| (letter, Hsla::from(rgb(color))));
        fields::number_field(self, &format!("{field}|{index}"), f64::from(value), axis, options, Target { field, index }, window, cx)
    }

    fn toggle(&mut self, field: &'static str, on: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!("fx-toggle-{field}")))
            .w(px(30.))
            .h(px(16.))
            .flex_none()
            .p(px(2.))
            .flex()
            .when(on, |this| this.justify_end())
            .rounded_full()
            .bg(rgb(if on { ui::ACCENT } else { 0x4a4a4a }))
            .cursor_pointer()
            .child(div().size(px(12.)).rounded_full().bg(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.doc.set(field, &Value::Bool(!on));
                cx.notify();
            }))
            .into_any_element()
    }

    fn control(&mut self, field: &'static Field, value: &Value, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let name = field.name;
        let row = || div().flex().flex_1().min_w(px(0.)).items_center().gap_1();
        Some(match (field.widget, value) {
            (Widget::Slider(scale), _) => {
                let current = number_of(value);
                let slider = self.slider(name, current, scale, cx);
                let number = self.number(name, 0, current, None, modules::limits(name).0, window, cx);
                row().gap_3().child(slider).child(div().w(px(62.)).flex_none().flex().child(number)).into_any_element()
            }
            (Widget::Range { min }, Value::Vec2(range)) => {
                let low = self.number(name, 0, range[0], Some(("Min", ui::TEXT_DIM)), min, window, cx);
                let high = self.number(name, 1, range[1], Some(("Max", ui::TEXT_DIM)), min, window, cx);
                row().child(low).child(high).into_any_element()
            }
            (Widget::Vector { min }, Value::Vec3(vector)) => {
                let mut row = row();
                for (index, axis) in [("X", ui::AXIS_X), ("Y", ui::AXIS_Y), ("Z", ui::AXIS_Z)].into_iter().enumerate() {
                    row = row.child(self.number(name, index, vector[index], Some(axis), min, window, cx));
                }
                row.into_any_element()
            }
            (Widget::Choice(choices), Value::Text(current)) => {
                let mut row = row().flex_wrap();
                for (index, (choice, label)) in choices.iter().copied().enumerate() {
                    row = row.child(ui::tool_button(
                        SharedString::from(format!("fx-{name}-{index}")),
                        tr(label),
                        choice == current,
                        cx.listener(move |this, _, _, cx| {
                            this.doc.set(name, &Value::Text(choice.to_owned()));
                            cx.notify();
                        }),
                    ));
                }
                row.into_any_element()
            }
            (Widget::Toggle, Value::Bool(on)) => row().child(self.toggle(name, *on, cx)).into_any_element(),
            (Widget::Color, Value::Color(color)) => row()
                .child(
                    Self::swatch(format!("fx-{name}"), *color)
                        .h(px(20.))
                        .w_full()
                        .border_1()
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.pick_color(name, event.position(), window, cx))),
                )
                .into_any_element(),
            (Widget::Texture, Value::Texture(path)) => self.texture_field(path, window, cx),
            _ => return None,
        })
    }

    fn row(&mut self, field: &'static Field, saved: &EffectModel, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        match field.widget {
            Widget::Gradient => return Some(self.gradient(cx)),
            Widget::SizeCurve => return Some(self.size_curve(cx)),
            _ => {}
        }
        let name = field.name;
        let value = self.doc.model().get(name)?;
        let control = self.control(field, &value, window, cx)?;
        let original = saved.get(name).filter(|original| *original != value);
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py(px(3.))
                .child(
                    div()
                        .id(SharedString::from(format!("fx-label-{name}")))
                        .w(px(LABEL_WIDTH))
                        .flex_none()
                        .text_xs()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(tr(field.label))
                        .tooltip(ui::tooltip(tr(field.tip))),
                )
                .child(control)
                .child(div().w(px(26.)).flex_none().text_size(px(10.)).text_color(rgb(ui::TEXT_DIM)).whitespace_nowrap().child(field.unit))
                .child(div().id(SharedString::from(format!("fx-reset-{name}"))).w(px(14.)).flex_none().when_some(original, |reset, original| {
                    reset
                        .cursor_pointer()
                        .opacity(0.6)
                        .hover(|style| style.opacity(1.))
                        .tooltip(ui::tooltip(tr("Back to the saved value")))
                        .child(icons::icon("restart", 0xc8c8c8, 11.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.doc.set(name, &original);
                            cx.notify();
                        }))
                }))
                .into_any_element(),
        )
    }

    /// Più particelle di quante ce ne stanno: lo si dice, con il rimedio.
    fn capacity_warning(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let model = self.doc.model();
        let needed = model.steady_count().ceil();
        if needed <= model.capacity as f32 || needed > 1_000_000. {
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

    fn module(&mut self, module: &'static Module, saved: &EffectModel, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let switch = module.switch.map(|name| (name, self.doc.model().get(name) == Some(Value::Bool(true))));
        let active = switch.is_none_or(|(_, on)| on);
        let open = active && !self.collapsed.contains(module.key);
        let key = module.key;
        let mut body = div().flex().flex_col().when(open, |body| body.pt_1().pb_2());
        if open {
            for field in module.fields {
                if (field.shown)(self.doc.model()) {
                    body = body.children(self.row(field, saved, window, cx));
                }
            }
            if key == "emission" {
                body = body.children(self.capacity_warning(cx));
            }
        }
        let toggle = switch.map(|(name, on)| self.toggle(name, on, cx));
        div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .id(SharedString::from(format!("fx-module-{key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(28.))
                    .bg(rgb(0x2e2e2e))
                    .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                    .cursor_pointer()
                    .child(div().w(px(10.)).text_size(px(9.)).text_color(rgb(ui::TEXT_DIM)).child(if open { "▼" } else { "▶" }))
                    .child(icons::icon(module.icon, if active { 0xe0a03f } else { 0x7a7a7a }, 14.))
                    .child(div().flex_1().text_sm().text_color(rgb(if active { ui::TEXT } else { ui::TEXT_DIM })).child(tr(module.title)))
                    .children(toggle)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if active && !this.collapsed.remove(key) {
                            this.collapsed.insert(key);
                        }
                        cx.notify();
                    })),
            )
            .child(body)
            .into_any_element()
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
                    // Il testo messo da qui (annulla, Revert) non è una modifica.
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

    fn begin_scrub(&mut self, _: &Target, _: &mut Context<Self>) {
        self.doc.checkpoint();
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.doc.model().get(target.field) else { return };
        let after = match edit {
            FieldEdit::Number(number) => fields::with_component(&before, target.index, number),
            FieldEdit::Text(text) => Value::Texture(text),
        };
        if live {
            self.doc.set_live(target.field, &after);
        } else {
            // Un trascinamento tornato al punto di partenza non lascia passi.
            self.doc.set(target.field, &after);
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
        // In un'altra finestra (documento staccato) le caselle di testo si rifanno.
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
            let saved = self.doc.saved().clone();
            let mut list = div().id("fx-modules").size_full().overflow_y_scroll();
            for module in MODULES {
                list = list.child(self.module(module, &saved, window, cx));
            }
            list.into_any_element()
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
