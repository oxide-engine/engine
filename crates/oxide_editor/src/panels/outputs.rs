//! Outputs: the windows the show is seen on (`docs/live.md`, "Phase 4
//! decisions").
//!
//! - Toolbar: open or close the output windows, add, duplicate and remove
//!   outputs, start and end the show, launch the show without the editor,
//!   undo and redo.
//! - A list of the outputs with what each is doing now (window, monitor,
//!   picture, Spout, recording).
//! - The selected output: window (off, fullscreen, a rectangle of a
//!   monitor), picture (main camera, a named camera, test pattern, Spout),
//!   canvas region, warp (corners, grid, handles on the output itself), edge
//!   blend, brightness, Spout name and recording.
//!
//! Reads `oxide.live.outputs` about fifteen times a second while the panel
//! is visible; every change goes to the game, which owns the file
//! (`Content/live/outputs.ron`) and its undo.

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::material::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, FocusHandle, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_protocol::outputs::{MonitorRef, MonitorRow, OutputConfig, OutputRow, OutputSource, OutputWindow, OutputsState, SpoutSender, methods};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(66);
/// How often the Spout senders of the computer are listed (only while an
/// output takes its picture from Spout).
const SENDERS_REFRESH: Duration = Duration::from_secs(2);

/// What a field of the panel changes.
#[derive(Clone)]
pub enum Target {
    /// A field of the output's settings, by its path from the root (the
    /// last part takes the value).
    Path { output: String, path: Vec<&'static str>, integer: bool },
    /// One of `x, y, width, height` of the canvas region.
    Region { output: String, index: usize },
    /// Width or height of the canvas.
    Canvas { output: String, index: usize },
    /// X or Y of a warp corner.
    Corner { output: String, corner: usize, axis: usize },
    /// Columns or rows of the warp grid.
    Grid { output: String, axis: usize },
}

pub struct OutputsPanel {
    focus: FocusHandle,
    state: Option<OutputsState>,
    /// The game has no Live module (or one without outputs).
    missing: bool,
    in_flight: bool,
    stale: bool,
    last: Option<Instant>,
    generation: Option<u64>,
    error: Option<String>,
    /// The output shown below the list.
    selected: Option<String>,
    senders: Vec<SpoutSender>,
    senders_at: Option<Instant>,
    fields: Fields<Target>,
}

impl OutputsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            state: None,
            missing: false,
            in_flight: false,
            stale: false,
            last: None,
            generation: None,
            error: None,
            selected: None,
            senders: Vec::new(),
            senders_at: None,
            fields: Fields::default(),
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = Session::global(cx).read(cx);
        let generation = session.generation();
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.state = None;
            self.missing = false;
        }
        if self.in_flight || self.fields.scrubbing() || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = session.client() else { return };
        let wants_senders = self.senders_at.is_none_or(|t| t.elapsed() > SENDERS_REFRESH)
            && self.state.as_ref().is_some_and(|s| s.outputs.iter().any(|o| matches!(o.config.source, OutputSource::Spout { .. })));
        if wants_senders {
            self.senders_at = Some(Instant::now());
        }
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let state: OutputsState = serde_json::from_value(client.call(methods::STATE, None)?)?;
                    let senders = if wants_senders {
                        client.call(methods::SPOUT_SENDERS, None).ok().and_then(|v| serde_json::from_value::<Vec<SpoutSender>>(v).ok())
                    } else {
                        None
                    };
                    Ok::<_, anyhow::Error>((state, senders))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((state, senders)) => {
                        if let Some(senders) = senders {
                            this.senders = senders;
                        }
                        this.take_state(state);
                        this.stale = false;
                        this.error = None;
                        this.missing = false;
                    }
                    Err(err) => {
                        let text = format!("{err:#}");
                        this.missing = text.contains("not found") || text.contains("Method");
                        this.stale = this.state.is_some() && !this.missing;
                        this.error = Some(text);
                    }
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

    fn take_state(&mut self, state: OutputsState) {
        let exists = |name: &str| state.outputs.iter().any(|o| o.config.name == name);
        if !self.selected.as_deref().is_some_and(exists) {
            self.selected = state.outputs.first().map(|o| o.config.name.clone());
        }
        self.state = Some(state);
    }

    /// Sends a request; the answer (the state) replaces the one shown.
    fn send(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                match result.and_then(|value| Ok(serde_json::from_value::<OutputsState>(value)?)) {
                    Ok(state) if method == methods::ADD => {
                        // The new output is the last one: show it.
                        this.selected = state.outputs.last().map(|o| o.config.name.clone());
                        this.take_state(state);
                    }
                    Ok(state) => this.take_state(state),
                    Err(err) => Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Warn, format!("{err:#}"))),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set(&mut self, output: &str, changes: Value, live: bool, cx: &mut Context<Self>) {
        self.send(methods::SET, json!({ "output": output, "changes": changes, "live": live }), cx);
    }

    fn config(&self, output: &str) -> Option<&OutputConfig> {
        self.state.as_ref()?.outputs.iter().map(|o| &o.config).find(|c| c.name == output)
    }

    fn number(&mut self, key: String, value: f64, options: NumberOptions, target: Target, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        fields::number_field(self, &key, value, None, options, target, window, cx)
    }

    fn axis_number(&mut self, key: String, value: f64, axis: usize, options: NumberOptions, target: Target, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let letter = (["X", "Y", "W", "H"][axis.min(3)], ui::axis_color(axis.min(2)).into());
        fields::number_field(self, &key, value, Some(letter), options, target, window, cx)
    }
}

/// `{"a": {"b": value}}` for the path `a.b`.
fn nested(path: &[&str], value: Value) -> Value {
    path.iter().rev().fold(value, |inner, key| json!({ (*key): inner }))
}

impl FieldHost for OutputsPanel {
    type Target = Target;

    fn fields(&mut self) -> &mut Fields<Target> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn apply_field(&mut self, target: &Target, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        match (target.clone(), edit) {
            (Target::Path { output, path, integer }, FieldEdit::Number(value)) => {
                let value = if integer { json!(value.round() as i64) } else { json!(value) };
                self.set(&output, nested(&path, value), live, cx);
            }
            (Target::Path { output, path, .. }, FieldEdit::Text(text)) => {
                if path == ["name"] && !text.trim().is_empty() {
                    self.selected = Some(text.trim().to_owned());
                }
                self.set(&output, nested(&path, json!(text)), live, cx);
            }
            (Target::Region { output, index }, FieldEdit::Number(value)) => {
                let Some(mut region) = self.config(&output).map(|c| c.region) else { return };
                region[index] = value as f32;
                self.set(&output, json!({ "region": region }), live, cx);
            }
            (Target::Canvas { output, index }, FieldEdit::Number(value)) => {
                let Some(mut canvas) = self.config(&output).map(|c| c.canvas) else { return };
                canvas[index] = value.round().max(16.) as u32;
                self.set(&output, json!({ "canvas": canvas }), live, cx);
            }
            (Target::Corner { output, corner, axis }, FieldEdit::Number(value)) => {
                let Some(mut corners) = self.config(&output).map(|c| c.warp.corners) else { return };
                corners[corner][axis] = value as f32;
                self.set(&output, json!({ "warp": { "corners": corners } }), live, cx);
            }
            (Target::Grid { output, axis }, FieldEdit::Number(value)) => {
                if live {
                    return;
                }
                let Some(mut grid) = self.config(&output).map(|c| c.warp.grid) else { return };
                grid[axis] = value.round().clamp(2., 33.) as u32;
                self.set(&output, json!({ "warp": { "grid": grid } }), false, cx);
            }
            _ => {}
        }
    }
}

panel_presentation!(OutputsPanel, PanelKind::Outputs);

impl BasePanel for OutputsPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Outputs.name()
    }
}

fn label(text: impl Into<SharedString>) -> gpui::Div {
    ui::property_label(div().child(text.into()), 0)
}

fn row(name: impl Into<SharedString>, editor: impl IntoElement) -> AnyElement {
    ui::property_row(label(name), editor).into_any_element()
}

fn dim(text: impl Into<SharedString>) -> gpui::Div {
    div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text.into())
}

fn monitor_text(monitor: &MonitorRow) -> String {
    let primary = if monitor.primary { tr(" (primary)").to_string() } else { String::new() };
    // Windows names them like a device path before the name (DISPLAY1).
    let name = monitor.name.trim_start_matches(|c: char| !c.is_alphanumeric());
    format!("{}: {name} {}×{}{primary}", monitor.index + 1, monitor.width, monitor.height)
}

fn monitor_ref(monitor: &MonitorRow) -> Value {
    json!({ "index": monitor.index, "name": monitor.name })
}

/// Is `wanted` this monitor? By name, else by index, else the primary one
/// (as the game does).
fn is_monitor(wanted: &MonitorRef, monitor: &MonitorRow) -> bool {
    match (wanted.name.trim(), wanted.index) {
        ("", Some(index)) => index == monitor.index,
        ("", None) => monitor.primary,
        (name, _) => name == monitor.name,
    }
}

impl Render for OutputsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let (connected, showing, launched) = Session::global(cx).update(cx, |session, _| (session.client().is_some(), session.showing(), session.launched_show_running()));
        let state = self.state.clone();

        let open = state.as_ref().is_some_and(|s| s.open);
        let selected = self.selected.clone();
        let mut toolbar = div().flex().flex_wrap().items_center().gap_1().px_2().py_1();
        if state.is_some() {
            toolbar = toolbar
                .child(
                    ui::icon_button("outputs-open", "outputs", Some(if open { tr("Close Outputs") } else { tr("Open Outputs") }), open, cx.listener(move |this, _, _, cx| {
                        this.send(methods::OPEN, json!({ "open": !open }), cx)
                    }))
                    .tooltip(ui::tooltip(tr("Open the output windows to set them up (the show opens them by itself)"))),
                )
                .child(ui::icon_button("outputs-add", "create", Some(tr("Add")), false, cx.listener(|this, _, _, cx| this.send(methods::ADD, json!({}), cx))).tooltip(ui::tooltip(tr("Add an output"))))
                .when_some(selected.clone(), |toolbar, name| {
                    let copy = name.clone();
                    toolbar
                        .child(ui::icon_button("outputs-duplicate", "duplicate", None, false, cx.listener(move |this, _, _, cx| this.send(methods::ADD, json!({ "copy_of": copy }), cx))).tooltip(ui::tooltip(tr("Duplicate the selected output"))))
                        .child(ui::icon_button("outputs-remove", "trash", None, false, cx.listener(move |this, _, _, cx| this.send(methods::REMOVE, json!({ "output": name }), cx))).tooltip(ui::tooltip(tr("Remove the selected output"))))
                })
                .child(div().w(px(8.)))
                .child(ui::icon_button("outputs-undo", "arrow-left", None, false, cx.listener(|this, _, _, cx| this.send(methods::UNDO, json!({ "redo": false }), cx))).tooltip(ui::tooltip(tr("Undo the last change of the outputs"))))
                .child(ui::icon_button("outputs-redo", "arrow-right", None, false, cx.listener(|this, _, _, cx| this.send(methods::UNDO, json!({ "redo": true }), cx))).tooltip(ui::tooltip(tr("Redo"))));
        }
        let show_tip = crate::actions::tip(&tr("Play with every enabled output fullscreen on its monitor; the editor stays here"), "live.show", cx);
        toolbar = toolbar
            .child(div().w(px(8.)))
            .child(
                ui::icon_button("outputs-show", "show-mode", Some(if showing { tr("End Show") } else { tr("Start Show") }), showing, cx.listener(move |_, _, _, cx| {
                    Session::global(cx).update(cx, |session, cx| {
                        if showing {
                            session.stop_show(cx);
                        } else if let Err(err) = session.start_show(cx) {
                            session.log_editor(crate::log::Level::Warn, format!("{err:#}"));
                        }
                    })
                }))
                .tooltip(ui::tooltip(show_tip)),
            );
        toolbar = if launched {
            toolbar.child(
                ui::icon_button("outputs-launched", "stop", Some(tr("Close Launched Show")), true, cx.listener(|_, _, _, cx| {
                    if let Err(err) = Session::global(cx).update(cx, |session, _| session.close_launched_show()) {
                        crate::toasts::Toast::error(format!("{err:#}")).show(cx);
                    }
                }))
                .tooltip(ui::tooltip(tr("Close the show running without the editor"))),
            )
        } else {
            toolbar.child(
                ui::icon_button("outputs-launch", "show-launch", Some(tr("Launch Without Editor")), false, cx.listener(|_, _, _, cx| {
                    match Session::global(cx).update(cx, |session, cx| session.launch_show(cx)) {
                        Ok(_) => crate::toasts::Toast::info(tr("The show runs on its own: you can close the editor")).show(cx),
                        Err(err) => crate::toasts::Toast::error(format!("{err:#}")).show(cx),
                    };
                }))
                .tooltip(ui::tooltip(tr("Run the built game on its own in show mode: it keeps going when the editor is closed"))),
            )
        };

        let mut body = div().id("outputs-body").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scrollbar().pb_3();
        match (&state, connected) {
            (_, false) => body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…"))),
            (_, true) if self.missing => body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("This game has no Live outputs."))),
            (None, true) => {
                let text = match &self.error {
                    Some(error) => trf("The game does not answer: {error}", &[("error", error)]),
                    None => tr("Listening…").to_string(),
                };
                body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text))
            }
            // One column inside the scrolling one: rows keep their height.
            (Some(state), true) => body = body.child(self.render_state(div().flex().flex_col().flex_none(), state.clone(), window, cx)),
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Outputs))
            .child(fields::scrub_listeners(cx))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(toolbar))
            .child(body)
    }
}

impl OutputsPanel {
    fn render_state(&mut self, mut body: gpui::Div, state: OutputsState, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        if let Some(error) = &state.error {
            body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(error.clone()));
        }
        if state.show {
            body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::WARN)).child(tr("Show mode: the outputs are fullscreen and take no handles")));
        }
        body = body.child(ui::section_title(tr("Outputs")));
        if state.outputs.is_empty() {
            body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No outputs yet: Add makes one, a window that shows the main camera.")));
        }
        for (index, output) in state.outputs.iter().enumerate() {
            body = body.child(self.render_row(index, output, cx));
        }
        if let Some(output) = self.selected.clone().and_then(|name| state.outputs.iter().find(|o| o.config.name == name).cloned()) {
            // Fields of other outputs go: their boxes would show old values.
            let prefix = format!("{}|", output.config.name);
            self.fields.retain(|key| key.starts_with(&prefix));
            body = self.render_output(body, &state, &output, window, cx);
        }
        if let Some(file) = &state.file {
            body = body.child(dim(trf("Saved in {file}", &[("file", file)])).px_2().pt_2());
        }
        body
    }

    fn render_row(&mut self, index: usize, output: &OutputRow, cx: &mut Context<Self>) -> AnyElement {
        let config = &output.config;
        let name = config.name.clone();
        let chosen = self.selected.as_deref() == Some(name.as_str());
        let status = if !config.enabled {
            tr("off").to_string()
        } else if output.open {
            let monitor = output.monitor.clone().unwrap_or_default();
            trf("{w}×{h} on {monitor}", &[("w", &output.size[0]), ("h", &output.size[1]), ("monitor", &monitor)])
        } else if matches!(config.window, OutputWindow::Off) {
            tr("no window").to_string()
        } else {
            tr("closed").to_string()
        };
        let enabled = config.enabled;
        let toggle_name = name.clone();
        let pick_name = name.clone();
        div()
            .id(SharedString::from(format!("output-row-{index}")))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(26.))
            .border_b_1()
            .border_color(rgb(ui::ROW_LINE))
            .when(chosen, |this| this.bg(rgb(ui::SELECTED)))
            .when(!chosen, |this| this.hover(|s| s.bg(rgb(ui::ROW_HOVER))))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(pick_name.clone());
                cx.notify();
            }))
            .child(
                ui::checkbox(SharedString::from(format!("output-enabled-{index}")), enabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set(&toggle_name, json!({ "enabled": !enabled }), false, cx)
                    }))
                    .tooltip(ui::tooltip(tr("The output is used (window, Spout, show)"))),
            )
            .child(crate::icons::icon("outputs", if output.open { ui::OK } else { ui::TEXT_DIM }, 13.))
            .child(div().flex_1().text_sm().truncate().child(name))
            .when(output.recording.is_some(), |this| this.child(crate::icons::icon("record", ui::ERROR, 12.)))
            .when(output.spout_fps > 0.0, |this| this.child(crate::icons::icon("spout", ui::ACCENT, 12.)))
            .child(dim(status))
            .when_some(output.error.clone(), |this, error| this.child(crate::icons::icon("warning", ui::WARN, 12.)).tooltip(ui::tooltip(SharedString::from(error))))
            .into_any_element()
    }

    fn render_output(&mut self, mut body: gpui::Div, state: &OutputsState, output: &OutputRow, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let config = output.config.clone();
        let name = config.name.clone();
        let key = |field: &str| format!("{name}|{field}");
        let path = |path: Vec<&'static str>, integer: bool| Target::Path { output: name.clone(), path, integer };

        // Output.
        body = body.child(ui::section_title(trf("Output: {name}", &[("name", &name)])));
        let name_field = fields::text_field(self, &key("name"), &name, "", path(vec!["name"], false), window, cx);
        body = body.child(row(tr("Name"), name_field));
        let brightness = self.number(key("brightness"), config.brightness as f64, NumberOptions::range(0., 4.).slider(0., 2., 1.), path(vec!["brightness"], false), window, cx);
        body = body.child(row(tr("Brightness"), brightness));
        if let Some(error) = &output.error {
            body = body.child(div().px_2().py_1().text_xs().text_color(rgb(ui::WARN)).child(error.clone()));
        }

        // Window.
        body = body.child(ui::section_title(tr("Window")));
        let placements: [(&'static str, SharedString, &'static str); 3] = [
            ("off", tr("Off"), "No window: the picture still goes to Spout and recordings"),
            ("fullscreen", tr("Fullscreen"), "Borderless, the whole monitor"),
            ("window", tr("Window"), "Borderless, a rectangle of the monitor (two outputs side by side on one screen, a part of a LED processor's input)"),
        ];
        let current = match &config.window {
            OutputWindow::Off => "off",
            OutputWindow::Fullscreen { .. } => "fullscreen",
            OutputWindow::Window { .. } => "window",
        };
        let monitor = config.window.monitor().cloned().unwrap_or_default();
        let mut buttons = div().flex().flex_wrap().gap_1();
        for (id, text, tip) in placements {
            let (output_name, monitor) = (name.clone(), monitor.clone());
            buttons = buttons.child(
                ui::tool_button(SharedString::from(format!("output-place-{id}")), text, current == id, cx.listener(move |this, _, _, cx| {
                    let monitor = json!({ "index": monitor.index, "name": monitor.name });
                    let window = match id {
                        "off" => json!("off"),
                        "fullscreen" => json!({ "fullscreen": { "monitor": monitor } }),
                        _ => json!({ "window": { "monitor": monitor, "x": 64, "y": 64, "width": 960, "height": 540 } }),
                    };
                    this.set(&output_name, json!({ "window": window }), false, cx)
                }))
                .tooltip(ui::tooltip(tr(tip))),
            );
        }
        body = body.child(row(tr("Placement"), buttons));
        if current != "off" {
            let mut monitors = div().flex().flex_wrap().gap_1().py_1();
            let output_name = name.clone();
            monitors = monitors.child(
                ui::tool_button("output-monitor-primary", tr("Primary Monitor"), monitor.is_primary(), cx.listener(move |this, _, _, cx| {
                    this.set(&output_name, json!({ "window": { (current): { "monitor": { "index": null, "name": "" } } } }), false, cx)
                }))
                .tooltip(ui::tooltip(tr("Whichever monitor is the primary one on the computer the show runs on"))),
            );
            for row_monitor in &state.monitors {
                let chosen = !monitor.is_primary() && is_monitor(&monitor, row_monitor);
                let (output_name, value, variant) = (name.clone(), monitor_ref(row_monitor), current);
                monitors = monitors.child(ui::tool_button(SharedString::from(format!("output-monitor-{}", row_monitor.index)), monitor_text(row_monitor), chosen, cx.listener(move |this, _, _, cx| {
                    this.set(&output_name, json!({ "window": { (variant): { "monitor": value.clone() } } }), false, cx)
                })));
            }
            if !monitor.is_primary() && !state.monitors.iter().any(|m| is_monitor(&monitor, m)) {
                monitors = monitors.child(dim(tr("The chosen monitor is not connected: the output goes on the primary one")).text_color(rgb(ui::WARN)));
            }
            body = body.child(row(tr("Monitor"), monitors));
        }
        if let OutputWindow::Window { x, y, width, height, .. } = config.window {
            let values = [x as f64, y as f64, width as f64, height as f64];
            let names = ["x", "y", "width", "height"];
            let mut position = div().flex().gap_1().flex_1();
            for axis in 0..2 {
                let options = NumberOptions { integer: true, step: Some(1.), unit: Some("px"), ..Default::default() };
                position = position.child(self.axis_number(key(names[axis]), values[axis], axis, options, path(vec!["window", "window", names[axis]], true), window, cx));
            }
            body = body.child(row(tr("Position"), position));
            let mut size = div().flex().gap_1().flex_1();
            for axis in 2..4 {
                let options = NumberOptions { integer: true, step: Some(1.), min: Some(16.), max: Some(16384.), no_bar: true, unit: Some("px"), ..Default::default() };
                size = size.child(self.axis_number(key(names[axis]), values[axis], axis, options, path(vec!["window", "window", names[axis]], true), window, cx));
            }
            body = body.child(row(tr("Size"), size));
        }
        if output.open {
            let monitor = output.monitor.clone().unwrap_or_default();
            body = body.child(row(tr("Now"), dim(trf("{w}×{h} on {monitor}", &[("w", &output.size[0]), ("h", &output.size[1]), ("monitor", &monitor)]))));
        }

        // Picture.
        body = body.child(ui::section_title(tr("Picture")));
        let sources: [(&'static str, SharedString, &'static str); 4] = [
            ("main_camera", tr("Main Camera"), "The camera the level is seen through"),
            ("camera", tr("Camera"), "A camera of the level by name (the main camera when the open level has none)"),
            ("test_pattern", tr("Test Pattern"), "A test card with marked corners, to line up projectors"),
            ("spout", tr("Spout"), "A picture another program shares with Spout"),
        ];
        let source = match &config.source {
            OutputSource::MainCamera => "main_camera",
            OutputSource::Camera { .. } => "camera",
            OutputSource::TestPattern => "test_pattern",
            OutputSource::Spout { .. } => "spout",
        };
        let mut buttons = div().flex().flex_wrap().gap_1();
        for (id, text, tip) in sources {
            let output_name = name.clone();
            buttons = buttons.child(
                ui::tool_button(SharedString::from(format!("output-source-{id}")), text, source == id, cx.listener(move |this, _, _, cx| {
                    let value = match id {
                        "camera" => json!({ "camera": { "name": "" } }),
                        "spout" => json!({ "spout": { "sender": "" } }),
                        other => json!(other),
                    };
                    this.set(&output_name, json!({ "source": value }), false, cx)
                }))
                .tooltip(ui::tooltip(tr(tip))),
            );
        }
        body = body.child(row(tr("Source"), buttons));
        match &config.source {
            OutputSource::Camera { name: camera } => {
                let field = fields::text_field(self, &key("camera"), camera, &tr("Name of a camera of the level"), path(vec!["source", "camera", "name"], false), window, cx);
                body = body.child(row(tr("Camera"), field));
            }
            OutputSource::Spout { sender } => {
                let field = fields::text_field(self, &key("sender"), sender, &tr("Empty: the active sender"), path(vec!["source", "spout", "sender"], false), window, cx);
                body = body.child(row(tr("Sender"), field));
                let mut list = div().flex().flex_wrap().gap_1().py_1();
                let others: Vec<&SpoutSender> = self.senders.iter().filter(|s| !s.ours).collect();
                if others.is_empty() {
                    list = list.child(dim(tr("No other program is sending with Spout")));
                }
                for (index, found) in others.into_iter().enumerate() {
                    let (output_name, sender_name) = (name.clone(), found.name.clone());
                    let text = format!("{} {}×{}", found.name, found.width, found.height);
                    list = list.child(ui::tool_button(SharedString::from(format!("output-sender-{index}")), text, *sender == found.name, cx.listener(move |this, _, _, cx| {
                        this.set(&output_name, json!({ "source": { "spout": { "sender": sender_name.clone() } } }), false, cx)
                    })));
                }
                body = body.child(row(tr("Senders"), list));
            }
            _ => {}
        }
        if !output.showing.is_empty() {
            body = body.child(row(tr("Showing"), dim(format!("{} ({}×{})", output.showing, output.picture[0], output.picture[1]))));
        }
        let mut canvas = div().flex().gap_1().flex_1();
        for axis in 0..2 {
            let options = NumberOptions { integer: true, step: Some(2.), min: Some(16.), max: Some(16384.), no_bar: true, unit: Some("px"), ..Default::default() };
            canvas = canvas.child(self.axis_number(key(["canvas_w", "canvas_h"][axis]), config.canvas[axis] as f64, axis + 2, options, Target::Canvas { output: name.clone(), index: axis }, window, cx));
        }
        body = body.child(
            ui::property_row(
                label(tr("Canvas")).id("output-canvas-label").tooltip(ui::tooltip(tr("Size the camera renders at: outputs that share a camera and a canvas share one render and each shows its region"))),
                canvas,
            )
            .into_any_element(),
        );
        let mut region = div().flex().gap_1().flex_1();
        for axis in 0..4 {
            let options = NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.002), ..Default::default() };
            region = region.child(self.axis_number(key(["rx", "ry", "rw", "rh"][axis]), config.region[axis] as f64, axis, options, Target::Region { output: name.clone(), index: axis }, window, cx));
        }
        body = body.child(
            ui::property_row(label(tr("Region")).id("output-region-label").tooltip(ui::tooltip(tr("The part of the canvas this output shows (0..1): left half 0, 0, 0.5, 1"))), region).into_any_element(),
        );

        // Warp.
        body = body.child(ui::section_title(tr("Warp")));
        let calibrating = state.calibrating.as_deref() == Some(name.as_str());
        let mut tools = div().flex().flex_wrap().gap_1();
        let output_name = name.clone();
        tools = tools.child(
            ui::icon_button("output-calibrate", "warp", Some(if calibrating { tr("Done") } else { tr("Calibrate") }), calibrating, cx.listener(move |this, _, _, cx| {
                let output = if calibrating { Value::Null } else { json!(output_name) };
                this.send(methods::CALIBRATE, json!({ "output": output }), cx)
            }))
            .tooltip(ui::tooltip(tr(
                "Handles on the output window: drag them, arrows nudge (Shift ×10), Tab picks the next handle, Ctrl+Z undoes, Esc ends",
            ))),
        );
        for (reset, text) in [("corners", tr("Reset Corners")), ("grid", tr("Reset Grid"))] {
            let output_name = name.clone();
            tools = tools.child(ui::tool_button(SharedString::from(format!("output-reset-{reset}")), text, false, cx.listener(move |this, _, _, cx| {
                this.send(methods::WARP, json!({ "output": output_name, "reset": reset }), cx)
            })));
        }
        body = body.child(row(tr("Handles"), tools));
        let corner_names = [tr("Top Left"), tr("Top Right"), tr("Bottom Right"), tr("Bottom Left")];
        for (corner, corner_name) in corner_names.into_iter().enumerate() {
            let mut xy = div().flex().gap_1().flex_1();
            for axis in 0..2 {
                let options = NumberOptions { step: Some(0.001), ..Default::default() };
                let target = Target::Corner { output: name.clone(), corner, axis };
                xy = xy.child(self.axis_number(key(&format!("corner{corner}{axis}")), config.warp.corners[corner][axis] as f64, axis, options, target, window, cx));
            }
            body = body.child(row(corner_name, xy));
        }
        let mut grid = div().flex().gap_1().flex_1();
        for axis in 0..2 {
            let options = NumberOptions { integer: true, min: Some(2.), max: Some(33.), step: Some(0.1), no_bar: true, ..Default::default() };
            let letter = [tr("Columns"), tr("Rows")][axis].clone();
            let target = Target::Grid { output: name.clone(), axis };
            let field = fields::number_field(self, &key(&format!("grid{axis}")), config.warp.grid[axis] as f64, None, options, target, window, cx);
            grid = grid.child(div().flex().items_center().gap_1().flex_1().child(dim(letter)).child(field));
        }
        body = body.child(ui::property_row(label(tr("Grid")).id("output-grid-label").tooltip(ui::tooltip(tr("Control points for curved surfaces: 2 × 2 is no grid"))), grid).into_any_element());

        // Edge blend.
        body = body.child(ui::section_title(tr("Edge Blend")));
        let blend = config.blend.clone();
        for (field, text, value) in [("left", tr("Left"), blend.left), ("right", tr("Right"), blend.right), ("top", tr("Top"), blend.top), ("bottom", tr("Bottom"), blend.bottom)] {
            let number = self.number(key(field), value as f64, NumberOptions::range(0., 0.5), path(vec!["blend", field], false), window, cx);
            body = body.child(row(text, number));
        }
        let gamma = self.number(key("gamma"), blend.gamma as f64, NumberOptions::range(0.5, 4.), path(vec!["blend", "gamma"], false), window, cx);
        body = body.child(ui::property_row(label(tr("Gamma")).id("output-gamma-label").tooltip(ui::tooltip(tr("Gamma of the projector: the overlap adds up evenly on the wall (2.2 for most)"))), gamma).into_any_element());
        let curve = self.number(key("curve"), blend.curve as f64, NumberOptions::range(1., 4.), path(vec!["blend", "curve"], false), window, cx);
        body = body.child(ui::property_row(label(tr("Curve")).id("output-curve-label").tooltip(ui::tooltip(tr("Shape of the ramp: 1 straight, 2 a smooth S"))), curve).into_any_element());

        // Spout.
        body = body.child(ui::section_title(tr("Spout")));
        let spout = fields::text_field(self, &key("spout"), &config.spout, &tr("Empty: not shared"), path(vec!["spout"], false), window, cx);
        body = body.child(ui::property_row(label(tr("Send As")).id("output-spout-label").tooltip(ui::tooltip(tr("Share the picture (before warp and blend) with other programs under this name"))), spout).into_any_element());
        if !config.spout.is_empty() {
            let text = if output.spout_fps > 0.0 { trf("{fps} frames a second", &[("fps", &format!("{:.0}", output.spout_fps))]) } else { tr("Waiting for the picture").to_string() };
            body = body.child(row(tr("Sending"), dim(text)));
        }

        // Recording.
        body = body.child(ui::section_title(tr("Recording")));
        let recording = output.recording.is_some();
        let output_name = name.clone();
        let record = ui::icon_button("output-record", "record", Some(if recording { tr("Stop Recording") } else { tr("Record") }), recording, cx.listener(move |this, _, _, cx| {
            this.send(methods::RECORD, json!({ "output": output_name, "record": !recording }), cx)
        }))
        .when(recording, |this| this.border_color(rgb(ui::ERROR)))
        .tooltip(ui::tooltip(tr("Record the picture (before warp and blend) to an MP4 video in Saved/Recordings")));
        body = body.child(row(tr("Video"), record));
        if let Some(rec) = &output.recording {
            let text = trf("{seconds} s, {frames} frames, {dropped} dropped", &[("seconds", &format!("{:.1}", rec.seconds)), ("frames", &rec.frames), ("dropped", &rec.dropped)]);
            body = body.child(row(tr("Recording"), dim(text).text_color(rgb(if rec.dropped > 0 { ui::WARN } else { ui::TEXT_DIM }))));
        }
        if let Some(last) = &output.last_recording {
            body = body.child(row(tr("Last"), dim(last.clone()).truncate()));
        }
        body
    }
}
