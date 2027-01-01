//! Vertex Paint (`docs/vertex-paint.md`): the brush that colours the vertices of the
//! objects of the level, like the vertex paint of the usual Mesh Paint mode. The brush
//! chosen here is used with the mouse in the viewport; the game paints
//! (`oxide_runtime::vertex_paint`) and sends back every stroke for the undo.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::brp::BrpClient;
use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::material::picker::{ColorPicker, PickerEvent};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, Entity, FocusHandle, Focusable as _, Pixels, Point, Render, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_protocol::ComponentEdit;
use oxide_protocol::paint::{ClearPaint, CopyPaint, FillPaint, PaintBrush, PaintState, PaintTool, PaintView, PaintedObject, methods};
use oxide_render::material_graph::core::Value;
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Swatch {
    Paint,
    Erase,
}

/// Where what is typed into a field ends up.
#[derive(Clone)]
pub enum Target {
    Brush(fn(&mut PaintBrush, f32)),
}

/// A brush value: name, explanation, limits, and how it is read and written.
struct Dial {
    key: &'static str,
    label: &'static str,
    tip: &'static str,
    range: [f64; 2],
    /// More room for the small values.
    wide: bool,
    get: fn(&PaintBrush) -> f32,
    set: fn(&mut PaintBrush, f32),
}

const DIALS: [Dial; 3] = [
    Dial {
        key: "paint-size",
        label: "Size",
        tip: "Radius of the brush, in meters ([ and ] in the viewport)",
        range: [0.01, 100.],
        wide: true,
        get: |b| b.radius,
        set: |b, v| b.radius = v,
    },
    Dial {
        key: "paint-strength",
        label: "Strength",
        tip: "How quickly the brush works",
        range: [0., 1.],
        wide: false,
        get: |b| b.strength,
        set: |b, v| b.strength = v,
    },
    Dial {
        key: "paint-falloff",
        label: "Falloff",
        tip: "How soft the edge of the brush is",
        range: [0., 1.],
        wide: false,
        get: |b| b.falloff,
        set: |b, v| b.falloff = v,
    },
];

const CHANNELS: [(&str, &str); 4] = [("R", "Red"), ("G", "Green"), ("B", "Blue"), ("A", "Alpha")];

pub struct VertexPaintPanel {
    focus: FocusHandle,
    scroll: ScrollHandle,
    state: Option<PaintState>,
    in_flight: bool,
    last: Option<Instant>,
    /// The game being talked to: if it restarts it no longer knows the brush.
    client: Option<Arc<BrpClient>>,
    brush: PaintBrush,
    active: bool,
    view: Option<PaintView>,
    /// The brush changed here and the game does not know yet.
    changed: bool,
    sending: bool,
    /// A read started before a change does not erase it.
    revision: u64,
    /// The object whose colours Paste gives to the others.
    copied: Option<(u64, String)>,
    /// What the last action said went wrong.
    problem: Option<String>,
    fields: Fields<Target>,
    picker: Option<(Entity<ColorPicker>, Point<Pixels>, Subscription)>,
}

impl VertexPaintPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |this, _, cx| {
            // Another selection: its objects are read at once.
            this.last = None;
            cx.notify();
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            state: None,
            in_flight: false,
            last: None,
            client: None,
            brush: PaintBrush::default(),
            active: false,
            view: None,
            changed: false,
            sending: false,
            revision: 0,
            copied: None,
            problem: None,
            fields: Fields::default(),
            picker: None,
        }
    }

    fn talking_to(&self, client: &Option<Arc<BrpClient>>) -> bool {
        match (client, &self.client) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// A new game: it is given the chosen brush again.
    fn reconnect(&mut self, cx: &mut Context<Self>) {
        let client = Session::global(cx).read(cx).client();
        if self.talking_to(&client) {
            return;
        }
        self.client = client;
        self.changed = self.active || self.view.is_some();
        self.sending = false;
        self.last = None;
        self.in_flight = false;
        self.state = None;
        // The entities of another game have other numbers.
        self.copied = None;
        self.push(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reconnect(cx);
        let Some(client) = self.client.clone() else { return };
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        self.in_flight = true;
        self.last = Some(Instant::now());
        let revision = self.revision;
        let asked = Some(client.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { Ok::<PaintState, anyhow::Error>(serde_json::from_value(client.call(methods::STATE, None)?)?) }).await;
            this.update(cx, |this, cx| {
                if !this.talking_to(&asked) {
                    return;
                }
                this.in_flight = false;
                if let Ok(state) = result {
                    // What the game knows wins (Esc, the size from the keys), if nothing changed here.
                    if this.revision == revision && !this.changed && !this.sending {
                        this.active = state.tool.brush.is_some();
                        this.view = state.tool.view;
                        if let Some(brush) = &state.tool.brush {
                            this.brush = brush.clone();
                        }
                    }
                    this.state = Some(state);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Changes the brush and tells the game.
    fn change(&mut self, change: impl FnOnce(&mut Self), cx: &mut Context<Self>) {
        change(self);
        self.changed = true;
        self.revision += 1;
        self.push(cx);
        cx.notify();
    }

    fn push(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| self.changed && !self.sending) else { return };
        self.changed = false;
        self.sending = true;
        let tool = self.tool();
        let asked = Some(client.clone());
        cx.spawn(async move |this, cx| {
            let _ = cx.background_executor().spawn(async move { client.call(methods::TOOL, Some(serde_json::to_value(tool)?)) }).await;
            this.update(cx, |this, cx| {
                if this.talking_to(&asked) {
                    this.sending = false;
                    this.revision += 1;
                    this.push(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn tool(&self) -> PaintTool {
        PaintTool { brush: self.active.then(|| self.brush.clone()), view: self.view }
    }

    /// The brush as the panel shows it, chosen or not.
    pub fn brush(&self) -> &PaintBrush {
        &self.brush
    }

    /// The brush and the view chosen from outside (control API).
    pub fn choose(&mut self, brush: PaintBrush, active: bool, view: Option<PaintView>, cx: &mut Context<Self>) {
        self.reconnect(cx);
        self.change(
            |this| {
                this.brush = brush;
                this.active = active;
                this.view = view;
            },
            cx,
        );
    }

    /// Runs an action on the objects; the changes go into the history as one step.
    fn act(&mut self, method: &'static str, request: impl Serialize, cx: &mut Context<Self>) {
        let (Some(client), Ok(params)) = (self.client.clone(), serde_json::to_value(request)) else { return };
        self.problem = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { Ok::<Vec<ComponentEdit>, anyhow::Error>(serde_json::from_value(client.call(method, Some(params))?)?) }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(edits) => Session::global(cx).update(cx, |session, cx| session.record_component_edits(edits, cx)),
                    Err(err) => this.problem = Some(err.to_string()),
                }
                this.last = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn brush_section(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let painting = self.active && !self.brush.erase;
        let erasing = self.active && self.brush.erase;
        let tools = div()
            .flex()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                // A second click on the tool leaves it.
                ui::icon_button("paint-paint", "vertex-paint", Some(tr("Paint")), painting, cx.listener(move |this, _, _, cx| {
                    this.change(|this| (this.active, this.brush.erase) = (!painting, false), cx);
                }))
                .tooltip(ui::tooltip(tr("Paint the object under the mouse. Hold Shift to erase. Esc puts the brush down."))),
            )
            .child(
                ui::icon_button("paint-erase", "erase", Some(tr("Erase")), erasing, cx.listener(move |this, _, _, cx| {
                    this.change(|this| (this.active, this.brush.erase) = (!erasing, true), cx);
                }))
                .tooltip(ui::tooltip(tr("Paint the erase color. Hold Shift to paint."))),
            );
        let mut out = div()
            .flex()
            .flex_col()
            .child(title(tr("Brush")))
            .child(tools)
            .child(self.swatch(Swatch::Paint, "Color", "What the brush paints", cx))
            .child(self.swatch(Swatch::Erase, "Erase Color", "What Erase and Shift paint instead", cx));
        let mut channels = div().flex().gap_1();
        for (i, (letter, name)) in CHANNELS.into_iter().enumerate() {
            let on = self.brush.channels[i];
            channels = channels.child(
                ui::tool_button(SharedString::from(format!("paint-channel-{letter}")), letter, on, cx.listener(move |this, _, _, cx| {
                    this.change(|this| this.brush.channels[i] = !on, cx);
                }))
                .tooltip(ui::tooltip(trf("Paint the {channel} channel. When off, it stays as it is.", &[("channel", &tr(name))]))),
            );
        }
        out = out.child(row("paint-channels", "Channels", "A material can read each channel for something else: moss in red, wet in green", channels.into_any_element()));
        for dial in &DIALS {
            let [min, max] = dial.range;
            let options = NumberOptions::range(min, max).slider(min, max, if dial.wide { 3. } else { 1. });
            let number = fields::number_field(self, dial.key, (dial.get)(&self.brush).into(), None, options, Target::Brush(dial.set), window, cx);
            out = out.child(row(dial.key, dial.label, dial.tip, number));
        }
        let back = self.brush.back_faces;
        let toggle = ui::checkbox("paint-back-faces", back).on_click(cx.listener(move |this, _, _, cx| this.change(|this| this.brush.back_faces = !back, cx)));
        out.child(row("paint-back", "Back Faces", "Paint also the surfaces that face away, inside the brush", toggle.into_any_element())).into_any_element()
    }

    fn swatch(&self, which: Swatch, label: &'static str, tip: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let color = match which {
            Swatch::Paint => self.brush.color,
            Swatch::Erase => self.brush.erase_color,
        };
        let id = if which == Swatch::Paint { "paint-color" } else { "paint-erase-color" };
        let shown = fields::swatch_color([color[0], color[1], color[2], 1.0]);
        let swatch = fields::color_swatch(SharedString::from(id), shown).on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.pick(which, event.position(), window, cx)));
        let numbers = color.map(|v| format!("{v:.2}")).join("  ");
        let field = div().flex().flex_1().items_center().gap_2().child(swatch).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(numbers));
        row(id, label, tip, field.into_any_element())
    }

    fn pick(&mut self, which: Swatch, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let color = match which {
            Swatch::Paint => self.brush.color,
            Swatch::Erase => self.brush.erase_color,
        };
        let picker = cx.new(|cx| ColorPicker::new(color, true, cx));
        picker.read(cx).focus_handle(cx).focus(window, cx);
        let subscription = cx.subscribe(&picker, move |this, _, event: &PickerEvent, cx| match event {
            PickerEvent::Begin | PickerEvent::End => {}
            PickerEvent::Change(rgba) => {
                let color = rgba.map(|v| v.clamp(0.0, 1.0));
                this.change(
                    |this| match which {
                        Swatch::Paint => this.brush.color = color,
                        Swatch::Erase => this.brush.erase_color = color,
                    },
                    cx,
                );
            }
            PickerEvent::Close => {
                this.picker = None;
                cx.notify();
            }
        });
        self.picker = Some((picker, at, subscription));
        cx.notify();
    }

    fn view_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut buttons = div().flex().flex_wrap().gap_1().px_2().py_1();
        let views = std::iter::once(None).chain(PaintView::ALL.map(Some));
        for (i, view) in views.enumerate() {
            let (label, tip) = match view {
                None => ("Materials", "Show the selected objects with their materials"),
                Some(PaintView::Colors) => ("Colors", "Show the vertex colors of the selected objects"),
                Some(view) => (view.label(), "Show one channel of the selected objects, black to white"),
            };
            buttons = buttons.child(
                ui::tool_button(SharedString::from(format!("paint-view-{i}")), tr(label), self.view == view, cx.listener(move |this, _, _, cx| this.change(|this| this.view = view, cx)))
                    .tooltip(ui::tooltip(tr(tip))),
            );
        }
        div().flex().flex_col().child(title(tr("View"))).child(buttons).into_any_element()
    }

    fn objects_section(&self, objects: &[PaintedObject], cx: &mut Context<Self>) -> AnyElement {
        let mut out = div().flex().flex_col().child(title(tr("Selected Objects")));
        if objects.is_empty() {
            return out.child(note(tr("Paint an object in the viewport, or select one with a mesh."))).into_any_element();
        }
        for object in objects {
            let count = match object.vertices {
                None => tr("Reading…"),
                Some(0) => tr("Cannot be painted"),
                Some(vertices) => trf("{painted} of {vertices} vertices painted", &[("painted", &object.painted.to_string()), ("vertices", &vertices.to_string())]).into(),
            };
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.))
                    .text_sm()
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(object.name.clone()))
                    .child(div().flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(count)),
            );
        }
        let entities: Vec<u64> = objects.iter().map(|object| object.entity).collect();
        let (fill, clear, paste) = (entities.clone(), entities.clone(), entities);
        let from = objects.last().map(|object| (object.entity, object.name.clone()));
        let copied = self.copied.clone();
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                ui::tool_button("paint-fill", tr("Fill"), false, cx.listener(move |this, _, _, cx| {
                    let brush = &this.brush;
                    let color = if brush.erase { brush.erase_color } else { brush.color };
                    let request = FillPaint { entities: fill.clone(), color, channels: brush.channels };
                    this.act(methods::FILL, request, cx);
                }))
                .tooltip(ui::tooltip(tr("Give every vertex the color of the brush, in the channels that are on"))),
            )
            .child(
                ui::tool_button("paint-copy", tr("Copy"), false, cx.listener(move |this, _, _, cx| {
                    this.copied = from.clone();
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Take the vertex colors of this object, to paste them on others with the same model"))),
            )
            .when_some(copied, |this, (from, name)| {
                this.child(
                    ui::tool_button("paint-paste", tr("Paste"), false, cx.listener(move |this, _, _, cx| {
                        this.act(methods::COPY, CopyPaint { from, to: paste.clone() }, cx);
                    }))
                    .tooltip(ui::tooltip(trf("Give the selected objects the vertex colors of {name}", &[("name", &name)]))),
                )
            })
            .child(
                ui::tool_button("paint-clear", tr("Remove"), false, cx.listener(move |this, _, _, cx| {
                    this.act(methods::CLEAR, ClearPaint { entities: clear.clone() }, cx);
                }))
                .tooltip(ui::tooltip(tr("Take the paint off: the vertices go back to the colors of the model"))),
            );
        out = out.child(actions);
        out.into_any_element()
    }
}

fn title(text: SharedString) -> gpui::Div {
    ui::section_title(text).gap_2().mt_1()
}

fn note(text: SharedString) -> gpui::Div {
    div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text)
}

fn row(id: &'static str, label: &'static str, tip: &'static str, field: AnyElement) -> AnyElement {
    let label = ui::property_label(tr(label), 0).id(SharedString::from(format!("label|{id}"))).tooltip(ui::tooltip(tr(tip)));
    ui::property_row(label, field).into_any_element()
}

impl FieldHost for VertexPaintPanel {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, _: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Target::Brush(set) = *target;
        if let FieldEdit::Number(value) = edit {
            self.change(|this| set(&mut this.brush, value as f32), cx);
        }
    }

    fn open_color(&mut self, _: &Target, _: &Value, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) {}
}

panel_presentation!(VertexPaintPanel, PanelKind::VertexPaint);

impl BasePanel for VertexPaintPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::VertexPaint.name()
    }

    // Whoever looks at another panel expects the mouse to select, and the materials.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if !active && (self.active || self.view.is_some()) {
            self.change(|this| (this.active, this.view) = (false, None), cx);
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.active || self.view.is_some() {
            self.change(|this| (this.active, this.view) = (false, None), cx);
        }
    }
}

impl Render for VertexPaintPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let message = |text: SharedString| div().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element();
        let body = if Session::global(cx).read(cx).playing {
            message(tr("Stop playing to paint."))
        } else if let Some(state) = self.state.clone() {
            let mut body = div().flex().flex_col().child(self.brush_section(window, cx)).child(self.view_section(cx)).child(self.objects_section(&state.objects, cx));
            if let Some(problem) = &self.problem {
                body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::WARN)).child(problem.clone()));
            }
            body.child(note(tr("The paint belongs to the object in the level, not to its model. Materials read it with the Vertex Color node."))).into_any_element()
        } else {
            message(tr("The level is loading…"))
        };
        let scroll = self.scroll.clone();
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::VertexPaint))
            .child(fields::scrub_listeners(cx))
            .child(ui::scroll_column("vertex-paint", &scroll, |this| this.pr_3().child(body)))
            .children(self.picker.as_ref().map(|(picker, at, _)| crate::material::editor::picker_overlay(picker.clone(), *at)))
    }
}
