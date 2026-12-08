//! Live: what the music and the controllers are doing now (`docs/live.md`).
//!
//! - Clock: tempo, bar and beat, phase, tap tempo, start/stop, follow the
//!   tempo found in the music.
//! - Audio: level and bands of every bus, a hit marker, the spectrum of the
//!   Music bus and the estimated tempo.
//! - Music: the track playing and the one waiting for its beat.
//! - Patches: every signal with its value and every bind with its
//!   destination; a patch can be switched off, and the open level chooses
//!   which level patches run in it (saved with the level, with undo).
//! - Controllers: MIDI ports, OSC port, the last messages, the named
//!   controls (renamed or removed here) and MIDI learn with a name typed
//!   before learning.
//!
//! Reads `oxide.live.state` about fifteen times a second, only while the
//! panel is visible. A game without the Live module still shows analysis,
//! clock and music.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Subscription, Window, div, prelude::*, px, relative, rgb};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::dock::BasePanel;
use oxide_protocol::live::{self as protocol, AnalysisState, ClockSource, ClockState, LiveState, MusicState};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(66);
/// How long a hit stays lit in the panel.
const FLASH: Duration = Duration::from_millis(150);

pub struct LivePanel {
    focus: FocusHandle,
    state: Option<LiveState>,
    /// The game has no Live module: only analysis, clock and music.
    without_live: bool,
    in_flight: bool,
    stale: bool,
    last: Option<Instant>,
    generation: Option<u64>,
    /// When each bus last had a hit.
    flashes: Vec<(String, Instant)>,
    learn_name: u32,
    /// The name the next MIDI learn gives (empty: "Control N").
    learn_input: Option<(Entity<InputState>, Subscription)>,
    /// A named control being renamed, and its new name.
    renaming: Option<(String, Entity<InputState>, Subscription)>,
    /// Why the last read failed, shown while there is nothing to show.
    error: Option<String>,
}

impl LivePanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            state: None,
            without_live: false,
            in_flight: false,
            stale: false,
            last: None,
            generation: None,
            flashes: Vec::new(),
            learn_name: 1,
            learn_input: None,
            renaming: None,
            error: None,
        }
    }

    /// Starts MIDI learn with the typed name (or "Control N").
    fn start_learn(&mut self, cx: &mut Context<Self>) {
        let typed = self.learn_input.as_ref().map(|(input, _)| input.read(cx).value().trim().to_string()).unwrap_or_default();
        let name = if typed.is_empty() {
            let name = format!("Control {}", self.learn_name);
            self.learn_name += 1;
            name
        } else {
            typed
        };
        self.send(protocol::methods::LEARN, json!({ "name": name }), cx);
    }

    fn ensure_learn_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.learn_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder(tr("Name of the control"), window, cx);
            state
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.start_learn(cx);
            }
        });
        self.learn_input = Some((input, subscription));
    }

    fn start_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(name.clone(), window, cx);
            state
        });
        let old = name.clone();
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let new = input.read(cx).value().trim().to_string();
                this.renaming = None;
                if !new.is_empty() && new != old {
                    this.send(protocol::methods::MAPPING, json!({ "name": old, "rename": new }), cx);
                }
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some((name, input, subscription));
        cx.notify();
    }

    /// Switches a level patch on or off in the open level.
    fn toggle_level_patch(&mut self, state: &LiveState, patch: &str, cx: &mut Context<Self>) {
        let level: Vec<String> = state.patches.iter().filter(|p| !p.persistent).map(|p| p.name.clone()).collect();
        let chosen = state.level_patches.as_ref().map(|l| l.patches.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| level.clone());
        let mut list: Vec<String> = if chosen.iter().any(|p| p == patch) {
            chosen.into_iter().filter(|p| p != patch).collect()
        } else {
            let mut list = chosen;
            list.push(patch.to_owned());
            list
        };
        list.sort();
        if list.is_empty() {
            Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Warn, tr("A level runs at least one level patch: use \"All\" to run them all.").to_string()));
            return;
        }
        Session::global(cx).update(cx, |session, cx| session.set_level_patches(list, cx));
        self.last = None;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = Session::global(cx).read(cx);
        let generation = session.generation();
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.state = None;
            self.without_live = false;
        }
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = session.client() else { return };
        let without_live = self.without_live;
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !without_live {
                        match client.call(protocol::methods::STATE, None) {
                            Ok(value) => return Ok((serde_json::from_value::<LiveState>(value)?, false)),
                            Err(err) if !format!("{err:#}").contains("not found") && !format!("{err:#}").contains("Method") => return Err(err),
                            Err(_) => {}
                        }
                    }
                    // Without the Live module: the parts that live in the audio.
                    let analysis: AnalysisState = serde_json::from_value(client.call(protocol::methods::ANALYSIS, None)?)?;
                    let clock: ClockState = serde_json::from_value(client.call(protocol::methods::CLOCK, None)?)?;
                    let music: MusicState = serde_json::from_value(client.call(protocol::methods::MUSIC, None)?)?;
                    Ok::<_, anyhow::Error>((LiveState { analysis, clock, music, ..Default::default() }, true))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((state, without_live)) => {
                        let now = Instant::now();
                        for bus in state.analysis.buses.iter().filter(|b| b.onset || b.onset_low) {
                            this.flashes.retain(|(name, _)| *name != bus.bus);
                            this.flashes.push((bus.bus.clone(), now));
                        }
                        this.state = Some(state);
                        this.without_live = without_live;
                        this.stale = false;
                        this.error = None;
                    }
                    Err(err) => {
                        this.stale = this.state.is_some();
                        this.error = Some(format!("{err:#}"));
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

    /// Sends a request to the game and reads the state again right after.
    fn send(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Warn, format!("{err:#}")));
                }
                this.last = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn flashing(&self, bus: &str) -> bool {
        self.flashes.iter().any(|(name, at)| name == bus && at.elapsed() < FLASH)
    }
}

panel_presentation!(LivePanel, PanelKind::Live);

impl BasePanel for LivePanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Live.name()
    }
}

fn section(title: SharedString) -> gpui::Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .border_b_1()
        .border_color(rgb(ui::BORDER))
        .child(title)
}

/// A horizontal meter, 0..1.
fn meter(value: f32, color: u32, width: f32) -> gpui::Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .h(px(8.))
        .bg(rgb(0x1b1b1b))
        .child(div().h_full().w(relative(value.clamp(0.0, 1.0))).bg(rgb(color)))
}

fn number(values: &[f32]) -> String {
    match values {
        [x] => format!("{x:.3}"),
        many => many.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(", "),
    }
}

/// A colour swatch for 3-4 component values, a bar for 0..1 numbers.
fn value_view(values: &[f32]) -> gpui::AnyElement {
    match values {
        [r, g, b, ..] => {
            let to = |v: f32| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u32;
            div().w(px(40.)).h(px(10.)).rounded(px(2.)).bg(rgb((to(*r) << 16) | (to(*g) << 8) | to(*b))).into_any_element()
        }
        [x] => meter(*x, 0x4fc3f7, 40.).into_any_element(),
        _ => div().into_any_element(),
    }
}

impl Render for LivePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        self.ensure_learn_input(window, cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let state = self.state.clone();

        let mut toolbar = div().flex().flex_wrap().items_center().gap_1().px_2().py_1();
        let clock = state.as_ref().map(|s| s.clock.clone()).unwrap_or_default();
        toolbar = toolbar
            .child(ui::tool_button("live-tap", tr("Tap"), false, cx.listener(|this, _, _, cx| this.send(protocol::methods::CLOCK_TAP, json!({}), cx))).tooltip(ui::tooltip(tr("Tap tempo: tap on the beat, the tempo follows"))))
            .child(ui::tool_button(
                "live-clock-play",
                if clock.playing { tr("Stop Clock") } else { tr("Start Clock") },
                clock.playing,
                cx.listener(move |this, _, _, cx| this.send(protocol::methods::CLOCK, json!({ "playing": !clock.playing }), cx)),
            ))
            .child(ui::tool_button(
                "live-follow",
                tr("Follow Music"),
                clock.follow_analysis,
                cx.listener(move |this, _, _, cx| this.send(protocol::methods::CLOCK, json!({ "follow_analysis": !clock.follow_analysis }), cx)),
            ).tooltip(ui::tooltip(tr("The tempo follows the one found in the music"))))
            .child(ui::tool_button("live-bpm-down", "−", false, cx.listener(move |this, _, _, cx| this.send(protocol::methods::CLOCK, json!({ "bpm": (clock.bpm - 1.0).round() }), cx))))
            .child(ui::tool_button("live-bpm-up", "+", false, cx.listener(move |this, _, _, cx| this.send(protocol::methods::CLOCK, json!({ "bpm": (clock.bpm + 1.0).round() }), cx))))
            .child(div().w(px(8.)))
            .child(ui::tool_button("live-music-stop", tr("Stop Music"), false, cx.listener(|this, _, _, cx| this.send(protocol::methods::MUSIC_STOP, json!({ "fade": 1.0 }), cx))));
        if !self.without_live {
            toolbar = toolbar.child(ui::tool_button(
                "live-midi-all",
                tr("Connect MIDI"),
                state.as_ref().is_some_and(|s| !s.controllers.midi_connected.is_empty()),
                cx.listener(|this, _, _, cx| this.send(protocol::methods::MIDI_CONNECT, json!({ "all": true }), cx)),
            ).tooltip(ui::tooltip(tr("Open every MIDI input of this computer"))));
        }

        let mut body = div().id("live-body").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().pb_3();
        match (&state, connected) {
            (_, false) => body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…"))),
            (None, true) => {
                let text = match &self.error {
                    Some(error) => trf("The game does not answer: {error}", &[("error", error)]),
                    None => tr("Listening…").to_string(),
                };
                body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text))
            }
            (Some(state), true) => body = self.render_state(body, state.clone(), cx),
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Live))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(toolbar))
            .child(body)
    }
}

impl LivePanel {
    fn render_state(&self, mut body: gpui::Stateful<gpui::Div>, state: LiveState, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        // Clock.
        let clock = &state.clock;
        let source = match clock.source {
            ClockSource::Internal => tr("internal"),
            ClockSource::Music => tr("from the music"),
            ClockSource::Analysis => tr("following the music"),
            ClockSource::MidiClock => tr("MIDI clock"),
        };
        let mut beats = div().flex().gap_1();
        for beat in 0..clock.beats_per_bar.clamp(1, 16) {
            let on = clock.playing && beat == clock.beat_in_bar;
            beats = beats.child(div().w(px(14.)).h(px(14.)).rounded(px(7.)).bg(rgb(if on { if beat == 0 { 0xff9f43 } else { 0x4fc3f7 } } else { 0x333333 })));
        }
        body = body.child(section(tr("Clock"))).child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .px_2()
                .pt_2()
                .child(div().text_xl().child(format!("{:.1} BPM", clock.bpm)))
                .child(div().text_sm().child(trf("Bar {bar} · Beat {beat}", &[("bar", &(clock.bar + 1)), ("beat", &(clock.beat_in_bar + 1))])))
                .child(beats)
                .child(meter(clock.phase as f32, 0x4fc3f7, 80.))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(source)),
        );

        // Audio analysis.
        let analysis = &state.analysis;
        body = body.child(section(tr("Audio")));
        let tempo = if analysis.bpm > 0.0 {
            trf("Tempo in the music: {bpm} BPM ({confidence}% sure)", &[("bpm", &format!("{:.1}", analysis.bpm)), ("confidence", &((analysis.bpm_confidence * 100.0).round()))])
        } else {
            tr("Tempo in the music: not found yet").to_string()
        };
        body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tempo));
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(18.))
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(div().w(px(70.)).child(tr("Bus")))
            .child(div().w(px(10.)))
            .child(div().w(px(70.)).child(tr("Level")))
            .child(div().w(px(50.)).child(tr("Low")))
            .child(div().w(px(50.)).child(tr("Mid")))
            .child(div().w(px(50.)).child(tr("High")));
        body = body.child(header);
        for bus in &analysis.buses {
            let hit = self.flashing(&bus.bus);
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(18.))
                    .text_xs()
                    .child(div().w(px(70.)).overflow_hidden().child(bus.bus.clone()))
                    .child(div().w(px(10.)).h(px(10.)).rounded(px(5.)).bg(rgb(if hit { 0xff9f43 } else { 0x333333 })))
                    .child(meter(bus.rms, ui::OK, 70.))
                    .child(meter(bus.low, 0xe05a4a, 50.))
                    .child(meter(bus.mid, 0xe0b84a, 50.))
                    .child(meter(bus.high, 0x4fc3f7, 50.)),
            );
        }
        let spectrum_bus = analysis.buses.iter().find(|b| b.bus == "Music").or_else(|| analysis.buses.iter().find(|b| b.bus == "Master"));
        if let Some(bus) = spectrum_bus {
            let mut bars = div().flex().items_end().gap(px(2.)).h(px(48.)).px_2().pt_2();
            for value in &bus.spectrum {
                bars = bars.child(div().w(px(10.)).h(px(2.0 + value.clamp(0.0, 1.0) * 38.0)).bg(rgb(0x4fc3f7)));
            }
            body = body.child(bars).child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("Spectrum of {bus}", &[("bus", &bus.bus)])));
        }

        // Music.
        body = body.child(section(tr("Music")));
        let music = &state.music;
        let track_row = |label: SharedString, track: &protocol::MusicTrackState| {
            let tempo = track.bpm.map(|bpm| format!(" · {bpm:.0} BPM")).unwrap_or_default();
            div()
                .flex()
                .gap_2()
                .px_2()
                .h(px(18.))
                .text_xs()
                .child(div().w(px(60.)).text_color(rgb(ui::TEXT_DIM)).child(label))
                .child(div().flex_1().overflow_hidden().child(format!("{}{tempo}", track.path)))
                .child(div().child(if track.pending { tr("waiting").to_string() } else { format!("{:.1} / {:.1} s", track.position, track.duration) }))
        };
        match &music.current {
            Some(track) => body = body.child(track_row(tr("Playing"), track)),
            None => body = body.child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No music"))),
        }
        if let Some(track) = &music.queued {
            body = body.child(track_row(tr("Next"), track));
        }
        if let Some(error) = &music.error {
            body = body.child(div().px_2().text_xs().text_color(rgb(ui::ERROR)).child(error.clone()));
        }
        if let Some(level) = &state.level.path {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("Level: {level}", &[("level", level)])));
        }

        if self.without_live {
            return body.child(div().p_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(
                "Patches and MIDI/OSC controllers need the Live module: enable the `live` feature of oxide_runtime in the game's Cargo.toml.",
            )));
        }

        // Patches.
        body = body.child(section(tr("Patches")));
        if state.patches.is_empty() {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No patches in the project: write a `patch` in a .ox file.")));
        }
        if !state.applying && !state.patches.is_empty() {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::WARN)).child(tr("Bindings move the scene during Play.")));
        }
        let level_count = state.patches.iter().filter(|p| !p.persistent).count();
        if level_count > 0 {
            let chosen = state.level_patches.as_ref().is_some_and(|l| !l.patches.is_empty());
            let text = if chosen { tr("This level runs only the level patches ticked on the right.") } else { tr("This level runs every level patch.") };
            let mut row = div().flex().items_center().gap_2().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(crate::icons::icon("level-patches", ui::TEXT_DIM, 12.)).child(text);
            if chosen {
                row = row.child(ui::tool_button("live-level-all", tr("All"), false, cx.listener(|this, _, _, cx| {
                    Session::global(cx).update(cx, |session, cx| session.set_level_patches(Vec::new(), cx));
                    this.last = None;
                })).tooltip(ui::tooltip(tr("Run every level patch in this level"))));
            }
            body = body.child(row);
        }
        for patch in &state.patches {
            let name = patch.name.clone();
            let enabled = patch.enabled;
            let mut title = div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .pt_2()
                .text_sm()
                .child(ui::checkbox(SharedString::from(format!("live-patch-{name}")), enabled).on_click(cx.listener(move |this, _, _, cx| {
                    this.send(protocol::methods::PATCH_SET, json!({ "patch": name, "enabled": !enabled }), cx)
                })))
                .child(crate::icons::icon("live", if enabled { 0x4fc3f7 } else { ui::TEXT_DIM }, 13.))
                .child(patch.name.clone());
            if patch.persistent {
                title = title.child(div().id(SharedString::from(format!("live-persistent-{}", patch.name))).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("persistent")).tooltip(ui::tooltip(tr("@persistent: keeps playing when the level changes"))));
            }
            title = title.child(div().flex_1()).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(patch.script.clone()));
            if !patch.persistent {
                let in_level = patch.in_level;
                let toggle_state = state.clone();
                let toggle_name = patch.name.clone();
                title = title.child(
                    ui::icon_button(SharedString::from(format!("live-level-{}", patch.name)), "level-patches", None, in_level, cx.listener(move |this, _, _, cx| {
                        this.toggle_level_patch(&toggle_state, &toggle_name, cx);
                    }))
                    .tooltip(ui::tooltip(if in_level { tr("Runs in this level: click to leave it out (saved with the level)") } else { tr("Not in this level: click to run it here (saved with the level)") })),
                );
            }
            let script = patch.script.clone();
            title = title.child(
                ui::icon_button(SharedString::from(format!("live-graph-{}", patch.name)), "patch-graph", None, false, cx.listener(move |_, _, _, cx| {
                    let script = script.clone();
                    if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
                        workspace.update(cx, |workspace, cx| {
                            workspace.open_asset_document(script, cx);
                        });
                    }
                }))
                .tooltip(ui::tooltip(tr("Open the graph of this patch"))),
            );
            body = body.child(title);
            for signal in &patch.signals {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(28.))
                        .pr_2()
                        .h(px(16.))
                        .text_xs()
                        .child(div().w(px(120.)).overflow_hidden().child(signal.name.clone()))
                        .child(value_view(&signal.value))
                        .child(div().text_color(rgb(ui::TEXT_DIM)).child(number(&signal.value))),
                );
            }
            for bind in &patch.binds {
                let color = if bind.active { ui::OK } else { ui::TEXT_DIM };
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(28.))
                    .pr_2()
                    .h(px(16.))
                    .text_xs()
                    .child(div().text_color(rgb(color)).child("←"))
                    .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_ellipsis().child(bind.target.clone()))
                    .child(value_view(&bind.value))
                    .child(div().w(px(160.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(rgb(ui::TEXT_DIM)).child(number(&bind.value)));
                if let Some(error) = &bind.error {
                    row = row.child(div().text_color(rgb(ui::WARN)).child(error.clone()));
                } else if bind.entities.is_empty() && !bind.target.starts_with("Cvar") && !bind.target.starts_with("Bus") {
                    row = row.child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("not in this level")));
                }
                body = body.child(row);
            }
        }

        // Controllers.
        let controllers = &state.controllers;
        body = body.child(section(tr("Controllers")));
        let midi = if controllers.midi_connected.is_empty() {
            if controllers.midi_ports.is_empty() { tr("MIDI: no inputs found").to_string() } else { trf("MIDI: {count} inputs, none open", &[("count", &controllers.midi_ports.len())]) }
        } else {
            trf("MIDI: {ports}", &[("ports", &controllers.midi_connected.join(", "))])
        };
        let osc = match controllers.osc_port {
            Some(port) => trf("OSC: port {port}", &[("port", &port)]),
            None => tr("OSC: off").to_string(),
        };
        body = body.child(div().flex().gap_4().px_2().pt_1().text_xs().child(midi).child(osc));
        if let Some(error) = &controllers.error {
            body = body.child(div().px_2().text_xs().text_color(rgb(ui::WARN)).child(error.clone()));
        }
        let learning = controllers.learning.clone();
        let mut learn_row = div().flex().items_center().gap_2().px_2().pt_1();
        if learning.is_none()
            && let Some((input, _)) = &self.learn_input
        {
            learn_row = learn_row.child(div().w(px(150.)).child(Input::new(input).xsmall()));
        }
        body = body.child(
            learn_row.child(ui::icon_button(
                "live-learn",
                "midi-learn",
                Some(match &learning {
                    Some(name) => SharedString::from(trf("Move a control for \"{name}\"… (click to cancel)", &[("name", name)])),
                    None => tr("MIDI Learn"),
                }),
                learning.is_some(),
                cx.listener(move |this, _, _, cx| {
                    if learning.is_some() {
                        this.send(protocol::methods::LEARN, json!({ "cancel": true }), cx);
                    } else {
                        this.start_learn(cx);
                    }
                }),
            ).tooltip(ui::tooltip(tr("Type a name, then move a knob, fader or pad: midi.control(\"name\") in a patch (Enter starts)")))),
        );
        for mapping in &controllers.mappings {
            let editing = self.renaming.as_ref().filter(|(name, _, _)| *name == mapping.name).map(|(_, input, _)| input.clone());
            let name_cell = match editing {
                Some(input) => div().w(px(130.)).child(Input::new(&input).xsmall()).into_any_element(),
                None => div().w(px(130.)).overflow_hidden().whitespace_nowrap().child(mapping.name.clone()).into_any_element(),
            };
            let (rename, remove) = (mapping.name.clone(), mapping.name.clone());
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .min_h(px(18.))
                    .text_xs()
                    .child(name_cell)
                    .child(div().w(px(90.)).text_color(rgb(ui::TEXT_DIM)).child(mapping.source.clone()))
                    .child(meter(mapping.value, 0x4fc3f7, 60.))
                    .child(div().flex_1())
                    .child(
                        ui::icon_button(SharedString::from(format!("live-rename-{}", mapping.name)), "rename", None, false, cx.listener(move |this, _, window, cx| {
                            this.start_rename(rename.clone(), window, cx);
                        }))
                        .tooltip(ui::tooltip(tr("Rename this control (patches read it by name)"))),
                    )
                    .child(
                        ui::tool_button(SharedString::from(format!("live-remove-{}", mapping.name)), "×", false, cx.listener(move |this, _, _, cx| {
                            this.send(protocol::methods::MAPPING, json!({ "name": remove, "remove": true }), cx);
                        }))
                        .tooltip(ui::tooltip(tr("Forget this control"))),
                    ),
            );
        }
        if !controllers.recent.is_empty() {
            body = body.child(div().px_2().pt_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Last messages")));
            for message in controllers.recent.iter().take(8) {
                body = body.child(
                    div()
                        .flex()
                        .gap_2()
                        .px_2()
                        .text_xs()
                        .child(div().w(px(36.)).text_color(rgb(ui::TEXT_DIM)).child(message.kind.to_uppercase()))
                        .child(div().w(px(120.)).child(message.source.clone()))
                        .child(div().child(format!("{:.3}", message.value))),
                );
            }
        }
        body
    }
}
