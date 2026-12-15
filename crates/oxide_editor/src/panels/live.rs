//! Live: what the music and the controllers are doing now (`docs/live.md`).
//!
//! - Clock: tempo, bar and beat, phase, tap tempo, start/stop, follow the
//!   tempo found in the music.
//! - Line In: the microphone or line input (on/off, device, gain, monitor,
//!   input peak, tempo from the line-in); its levels are the "Line In" row of
//!   the audio list. Settings are saved on this machine (`a.line_in.*`).
//! - Audio: level and bands of every bus, a hit marker, the spectrum of the
//!   Music bus and the estimated tempo.
//! - Music: the track playing and the one waiting for its beat.
//! - Patches: every signal with its value and every bind with its
//!   destination; a patch can be switched off, and the open level chooses
//!   which level patches run in it (saved with the level, with undo).
//! - Controllers: MIDI ports, OSC port, MIDI clock in and out, the last
//!   messages, the named controls (renamed or removed here) and MIDI learn
//!   with a name typed before learning.
//! - Stage: laser safety (arm, emergency stop), lasers with their warnings,
//!   fixtures, projectors and screens, the DMX ports and a DMX monitor.
//!
//! Reads `oxide.live.state` and `oxide.live.stage` (and `oxide.live.dmx`
//! while the monitor is open) about fifteen times a second, only while the
//! panel is visible. A game without the Live module still shows analysis,
//! clock and music.

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Subscription, Window, div, prelude::*, px, relative, rgb};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::dock::BasePanel;
use oxide_protocol::live::{self as protocol, AnalysisState, ClockSource, ClockState, LineInState, LineInStatus, LiveState, MusicState};
use oxide_protocol::stage::{self as stage, DmxMonitor, DmxOutput, StageState};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// After a failed reading, before the next one. While the game answers the
/// panel reads it back to back (`crate::live_motion`).
const RETRY: Duration = Duration::from_millis(500);
/// How long a hit stays lit in the panel.
const FLASH: Duration = Duration::from_millis(150);

pub struct LivePanel {
    focus: FocusHandle,
    state: Option<LiveState>,
    /// The game has no Live module: only analysis, clock and music.
    without_live: bool,
    in_flight: bool,
    stale: bool,
    /// When the last reading failed: the next waits [`RETRY`].
    failed: Option<Instant>,
    /// When `state` was read in the game, for the clock and music between
    /// readings.
    sampled: Option<Instant>,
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
    /// The stage, when the game has one.
    stage: Option<StageState>,
    /// The DMX monitor is open on this universe (and direction).
    monitor: Option<(u16, bool)>,
    dmx: Option<DmxMonitor>,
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
            failed: None,
            sampled: None,
            generation: None,
            flashes: Vec::new(),
            learn_name: 1,
            learn_input: None,
            renaming: None,
            error: None,
            stage: None,
            monitor: None,
            dmx: None,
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
        self.failed = None;
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = Session::global(cx).read(cx);
        let generation = session.generation();
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.state = None;
            self.stage = None;
            self.dmx = None;
            self.without_live = false;
        }
        // Back to back while the panel is drawn: each reading asks for the
        // next one when it arrives (`cx.notify` below, then `render`).
        if self.in_flight || self.failed.is_some_and(|t| t.elapsed() < RETRY) {
            return;
        }
        let Some(client) = session.client() else { return };
        let without_live = self.without_live;
        let monitor = self.monitor;
        self.in_flight = true;
        let asked = Instant::now();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    // The requests of one reading go together, so the game
                    // answers them in the same frame.
                    let call = |method: &'static str, params: Option<Value>| {
                        let client = client.clone();
                        std::thread::spawn(move || client.call(method, params))
                    };
                    let join = |handle: std::thread::JoinHandle<anyhow::Result<Value>>| handle.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the request panicked")));
                    if !without_live {
                        let state = call(protocol::methods::STATE, None);
                        // The stage is optional (a game built before it).
                        let stage = call(stage::methods::STATE, None);
                        let dmx = monitor.map(|(universe, _)| call(stage::methods::DMX, Some(json!({ "universe": universe }))));
                        let (state, stage, dmx) = (join(state), join(stage), dmx.map(join));
                        match state {
                            Ok(value) => {
                                let state = serde_json::from_value::<LiveState>(value)?;
                                let stage = stage.ok().and_then(|v| serde_json::from_value::<StageState>(v).ok());
                                let dmx = dmx.and_then(Result::ok).and_then(|v| serde_json::from_value::<DmxMonitor>(v).ok());
                                return Ok((state, false, stage, dmx));
                            }
                            Err(err) if !format!("{err:#}").contains("not found") && !format!("{err:#}").contains("Method") => return Err(err),
                            Err(_) => {}
                        }
                    }
                    // Without the Live module: the parts that live in the audio.
                    let (analysis, clock, music) = (call(protocol::methods::ANALYSIS, None), call(protocol::methods::CLOCK, None), call(protocol::methods::MUSIC, None));
                    let analysis: AnalysisState = serde_json::from_value(join(analysis)?)?;
                    let clock: ClockState = serde_json::from_value(join(clock)?)?;
                    let music: MusicState = serde_json::from_value(join(music)?)?;
                    Ok::<_, anyhow::Error>((LiveState { analysis, clock, music, ..Default::default() }, true, None, None))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((state, without_live, stage, dmx)) => {
                        // The game read its state about halfway through the
                        // round trip.
                        let now = Instant::now();
                        this.sampled = Some(now - (now - asked) / 2);
                        this.failed = None;
                        this.stage = stage;
                        this.dmx = dmx;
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
                        this.failed = Some(Instant::now());
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(RETRY).await;
                            this.update(cx, |_, cx| cx.notify()).ok();
                        })
                        .detach();
                    }
                }
                cx.notify();
            })
            .ok();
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
                this.failed = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Changes the line-in settings (saved on this machine) and reads the
    /// state again.
    fn set_line_in(&mut self, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let changes = match crate::control_live::line_in_changes(&params) {
            Ok(changes) => changes,
            Err(err) => {
                Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Warn, format!("{err:#}")));
                return;
            }
        };
        let remembered = changes.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::control_live::line_in_apply(&client, &changes, true) }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => crate::control_live::line_in_remember(&remembered, true, cx),
                    Err(err) => Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Warn, format!("{err:#}"))),
                }
                this.failed = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The MIDI output that receives the engine clock ("" = off), saved on
    /// this machine.
    fn set_clock_out(&mut self, port: String, cx: &mut Context<Self>) {
        crate::cvars::CvarState::set("live.midi_clock_out".into(), port, true, cx);
        self.failed = None;
        cx.notify();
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
        // Between two readings the clock and the music move on, drawn at the
        // rate of the screen.
        let ahead = crate::live_motion::ahead(self.sampled);
        let state = self.state.clone().map(|mut state| {
            state.clock = crate::live_motion::advance_clock(&state.clock, ahead);
            for track in state.music.current.iter_mut().chain(state.music.queued.iter_mut()) {
                track.position = crate::live_motion::advance_track(track, ahead);
            }
            state
        });
        // The readings redraw the panel at the game's rate; while something
        // moves with time, also at every frame of the screen.
        let moving = state.as_ref().is_some_and(|s| s.clock.playing || s.music.current.as_ref().is_some_and(|t| !t.pending));
        if connected && moving {
            window.request_animation_frame();
        }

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

        // Laser safety stays in the toolbar, in view whatever the panel shows,
        // whenever the level has lasers.
        if let Some(stage) = self.stage.as_ref().filter(|stage| !stage.lasers.is_empty()) {
            let safety = stage.safety.clone();
            let (badge, color) = match (safety.armed, safety.stopped) {
                (true, _) => (tr("ARMED"), ui::ERROR),
                (false, true) => (tr("STOPPED"), ui::WARN),
                (false, false) => (tr("Disarmed"), ui::TEXT_DIM),
            };
            let armed = safety.armed;
            let stop_tip = crate::actions::tip(&tr("Emergency stop: every laser blanks until armed again"), "live.laser_stop", cx);
            // Why they are off (stop key, hitch, Play) shows on hover.
            let status = div()
                .id("live-laser-status")
                .flex()
                .items_center()
                .gap_1()
                .child(crate::icons::icon("laser", color, 14.))
                .child(div().text_sm().text_color(rgb(color)).child(badge))
                .when_some(safety.reason.filter(|_| !armed), |this, reason| this.tooltip(ui::tooltip(SharedString::from(reason))));
            toolbar = toolbar
                .child(div().w(px(8.)))
                .child(status)
                .child(
                    ui::tool_button("live-laser-arm", if armed { tr("Disarm Lasers") } else { tr("Arm Lasers") }, armed, cx.listener(move |this, _, _, cx| {
                        this.send(stage::methods::LASER_ARM, json!({ "armed": !armed }), cx)
                    }))
                    .tooltip(ui::tooltip(tr("Lasers emit only when a person arms them; every game start, Play and Stop disarms them"))),
                )
                .child(
                    ui::icon_button("live-laser-stop", "laser-stop", Some(tr("Emergency Stop")), false, cx.listener(|this, _, _, cx| {
                        this.send(stage::methods::LASER_STOP, json!({}), cx)
                    }))
                    .bg(rgb(0x5a1d1d))
                    .border_color(rgb(ui::ERROR))
                    .tooltip(ui::tooltip(stop_tip)),
                );
        }

        let mut body = div().id("live-body").flex().flex_col().flex_1().min_h(px(0.)).pb_3();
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
            .child(body.overflow_y_scrollbar())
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

        // The stage comes before the long lists: who runs a show looks here.
        if let Some(stage) = self.stage.clone() {
            body = self.render_stage(body, stage);
        }

        if !self.without_live {
            body = self.render_line_in(body, &state.line_in, &state.analysis, cx);
        }

        // Audio analysis.
        let analysis = &state.analysis;
        body = body.child(section(tr("Audio")));
        let tempo = if analysis.bpm > 0.0 {
            trf(
                "Tempo in {bus}: {bpm} BPM ({confidence}% sure)",
                &[("bus", &analysis.bpm_bus), ("bpm", &format!("{:.1}", analysis.bpm)), ("confidence", &((analysis.bpm_confidence * 100.0).round()))],
            )
        } else {
            trf("Tempo in {bus}: not found yet", &[("bus", &analysis.bpm_bus)])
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
                    this.failed = None;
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
        // MIDI clock: what arrives, and where the engine clock goes.
        let clock_in = if controllers.clock_in_pulses > 0 {
            trf("MIDI clock in: {rate} BPM", &[("rate", &format!("{:.0}", f64::from(controllers.clock_in_pulses) * 60.0 / 24.0))])
        } else {
            tr("MIDI clock in: none").to_string()
        };
        let mut clock_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .pt_1()
            .text_xs()
            .child(crate::icons::icon("midi-clock", if controllers.clock_out.is_some() { ui::OK } else { ui::TEXT_DIM }, 14.))
            .child(div().id("live-clock-in").child(clock_in).tooltip(ui::tooltip(tr("Start on a MIDI input makes the clock follow it; Stop, Continue and Song Position move it"))))
            .child(div().w(px(8.)))
            .child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Clock out")));
        let sending = controllers.clock_out.clone();
        clock_row = clock_row.child(
            ui::tool_button("live-clock-out-off", tr("Off"), sending.is_none() && controllers.clock_out_error.is_none(), cx.listener(|this, _, _, cx| this.set_clock_out(String::new(), cx)))
                .tooltip(ui::tooltip(tr("Send no MIDI clock"))),
        );
        for (index, port) in controllers.midi_outputs.iter().enumerate() {
            let on = sending.as_deref() == Some(port.as_str());
            let chosen = port.clone();
            clock_row = clock_row.child(
                ui::tool_button(SharedString::from(format!("live-clock-out-{index}")), port.clone(), on, cx.listener(move |this, _, _, cx| this.set_clock_out(chosen.clone(), cx)))
                    .tooltip(ui::tooltip(tr("Send the engine clock to this MIDI output: other gear follows tempo, Start, Stop and position"))),
            );
        }
        body = body.child(clock_row);
        if let Some(error) = &controllers.clock_out_error {
            body = body.child(div().px_2().text_xs().text_color(rgb(ui::WARN)).child(error.clone()));
        }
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
        // DMX last: its monitor is the tallest part of the panel.
        if let Some(stage) = self.stage.clone() {
            body = self.render_dmx(body, &stage, cx);
        }
        body
    }
}

impl LivePanel {
    fn render_line_in(&self, mut body: gpui::Stateful<gpui::Div>, line_in: &LineInState, analysis: &AnalysisState, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        body = body.child(section(tr("Line In")));
        let enabled = line_in.enabled;
        let (status, color) = match line_in.status {
            LineInStatus::Off => (tr("Off: turn it on to make patches react to a microphone or a line input.").to_string(), ui::TEXT_DIM),
            LineInStatus::Opening => (tr("Opening the device…").to_string(), ui::TEXT_DIM),
            LineInStatus::Running => (
                trf(
                    "{device} · {rate} Hz · {channels} ch",
                    &[("device", &line_in.active_device.clone().unwrap_or_default()), ("rate", &line_in.sample_rate), ("channels", &line_in.channels)],
                ),
                ui::OK,
            ),
            LineInStatus::NoDevice | LineInStatus::Error => {
                (line_in.message.clone().unwrap_or_else(|| tr("The input device is not available.").to_string()), ui::WARN)
            }
        };
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .pt_1()
                .text_xs()
                .child(crate::icons::icon("line-in", if line_in.status == LineInStatus::Running { ui::OK } else { ui::TEXT_DIM }, 14.))
                .child(ui::checkbox("live-line-in-on", enabled).on_click(cx.listener(move |this, _, _, cx| this.set_line_in(json!({ "enabled": !enabled }), cx))))
                .child(div().id("live-line-in-label").child(tr("Input")).tooltip(ui::tooltip(tr("Analyse a microphone or line input like a bus: audio.bus(\"Line In\") in a patch"))))
                .child(div().text_color(rgb(color)).child(status)),
        );
        if !enabled {
            return body;
        }
        // Input peak before the gain, with the clip light.
        let peak = ((line_in.input_peak_db + 60.0) / 60.0).clamp(0.0, 1.0);
        let gain = line_in.gain_db;
        let monitor = line_in.monitor;
        let loopback = line_in.device.trim().to_lowercase().starts_with("loopback")
            || line_in.active_device.as_deref().is_some_and(|name| name.starts_with("Loopback: "));
        let tempo_here = analysis.tempo_bus.eq_ignore_ascii_case(protocol::LINE_IN_BUS);
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .pt_1()
                .text_xs()
                .child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Peak")))
                .child(meter(peak, if line_in.clipping { ui::ERROR } else { ui::OK }, 90.))
                .child(div().w(px(56.)).child(format!("{:.1} dB", line_in.input_peak_db)))
                .child(div().w(px(30.)).text_color(rgb(if line_in.clipping { ui::ERROR } else { 0x333333 })).child(tr("CLIP")))
                .child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Gain")))
                .child(ui::tool_button("live-line-in-gain-down", "−", false, cx.listener(move |this, _, _, cx| this.set_line_in(json!({ "gain_db": (gain - 3.0).max(-20.0) }), cx))).tooltip(ui::tooltip(tr("3 dB less"))))
                .child(div().w(px(48.)).text_center().child(format!("{gain:+.0} dB")))
                .child(ui::tool_button("live-line-in-gain-up", "+", false, cx.listener(move |this, _, _, cx| this.set_line_in(json!({ "gain_db": (gain + 3.0).min(40.0) }), cx))).tooltip(ui::tooltip(tr("3 dB more"))))
                .child(div().w(px(8.)))
                .child(ui::checkbox("live-line-in-monitor", monitor).on_click(cx.listener(move |this, _, _, cx| {
                    if !loopback {
                        this.set_line_in(json!({ "monitor": !monitor }), cx);
                    }
                })))
                .child(div().id("live-line-in-monitor-label").child(tr("Monitor")).tooltip(ui::tooltip(if loopback {
                    tr("A loopback input cannot be monitored: it would play the output into itself")
                } else {
                    tr("Hear the input through the speakers. With a microphone near the speakers it howls: use headphones")
                })))
                .child(div().w(px(8.)))
                .child(ui::checkbox("live-line-in-tempo", tempo_here).on_click(cx.listener(move |this, _, _, cx| {
                    let bus = if tempo_here { "" } else { protocol::LINE_IN_BUS };
                    this.send(protocol::methods::CLOCK, json!({ "tempo_bus": bus }), cx);
                })))
                .child(div().id("live-line-in-tempo-label").child(tr("Tempo from the line-in")).tooltip(ui::tooltip(tr("The estimated tempo listens to the line-in even while music plays (otherwise: the music first, then the line-in)")))),
        );
        // The devices: the system default, the inputs, then the outputs as loopback.
        let mut devices = div().flex().flex_wrap().items_center().gap_1().px_2().pt_1().child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Device")));
        let chosen = line_in.device.clone();
        let default_label = match &line_in.default_device {
            Some(name) => trf("Default ({name})", &[("name", name)]),
            None => tr("Default").to_string(),
        };
        devices = devices.child(
            ui::tool_button("live-line-in-default", default_label, chosen.is_empty(), cx.listener(|this, _, _, cx| this.set_line_in(json!({ "device": "" }), cx)))
                .tooltip(ui::tooltip(tr("The input chosen in the Windows sound settings"))),
        );
        for (index, name) in line_in.devices.iter().enumerate() {
            // A name typed in part (CLI, project) lights the device it picked.
            let on = !chosen.is_empty() && (chosen.eq_ignore_ascii_case(name) || line_in.active_device.as_deref() == Some(name.as_str()));
            let pick = name.clone();
            let tip = if name.starts_with("Loopback: ") { tr("Capture what this output plays (music from another program, for example)") } else { tr("Use this input") };
            devices = devices.child(
                ui::tool_button(SharedString::from(format!("live-line-in-device-{index}")), name.clone(), on, cx.listener(move |this, _, _, cx| {
                    this.set_line_in(json!({ "device": pick.clone() }), cx)
                }))
                .tooltip(ui::tooltip(tip)),
            );
        }
        body.child(devices)
    }
}

/// A small row of text for the stage lists.
fn stage_row() -> gpui::Div {
    div().flex().items_center().gap_2().px_2().h(px(18.)).text_xs()
}

fn swatch(color: [f32; 3], level: f32) -> gpui::Div {
    let to = |v: f32| ((v * level).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u32;
    div().w(px(14.)).h(px(10.)).rounded(px(2.)).border_1().border_color(rgb(0x444444)).bg(rgb((to(color[0]) << 16) | (to(color[1]) << 8) | to(color[2])))
}

impl LivePanel {
    fn render_stage(&self, mut body: gpui::Stateful<gpui::Div>, stage: StageState) -> gpui::Stateful<gpui::Div> {
        let empty = stage.fixtures.is_empty() && stage.projectors.is_empty() && stage.screens.is_empty() && stage.lasers.is_empty();
        body = body.child(section(tr("Stage")));
        if empty {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No stage devices in this level: Add > Fixture, Projector, Screen or Laser.")));
        }

        for laser in &stage.lasers {
            let color = if laser.emitting { 0x5fe08a } else { ui::TEXT_DIM };
            let state = if laser.emitting { tr("emitting") } else { tr("blanked") };
            body = body.child(
                stage_row()
                    .pt_1()
                    .child(crate::icons::icon("laser", color, 12.))
                    .child(div().w(px(100.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(laser.name.clone()))
                    .child(div().w(px(110.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(rgb(ui::TEXT_DIM)).child(laser.source.clone()))
                    .child(div().w(px(60.)).text_color(rgb(color)).child(state))
                    .child(div().w(px(130.)).text_color(rgb(ui::TEXT_DIM)).child(trf("{points} pts · {hz} Hz", &[("points", &laser.points), ("hz", &format!("{:.0}", laser.refresh_hz))])))
                    .child(meter(laser.power, 0x5fe08a, 50.)),
            );
            let mut notes: Vec<(String, u32)> = laser.warnings.iter().map(|w| (w.clone(), ui::WARN)).collect();
            if laser.cut_by_zones > 0 {
                notes.push((trf("{count} points cut by forbidden zones", &[("count", &laser.cut_by_zones)]), ui::TEXT_DIM));
            }
            if laser.limited_by_zones > 0 {
                notes.push((trf("{count} points dimmed by power limits", &[("count", &laser.limited_by_zones)]), ui::TEXT_DIM));
            }
            if let Some(error) = &laser.error {
                notes.push((error.clone(), ui::ERROR));
            }
            for (note, color) in notes {
                body = body.child(div().pl(px(28.)).pr_2().text_xs().text_color(rgb(color)).child(note));
            }
        }
        if !stage.zones.is_empty() {
            let forbidden = stage.zones.iter().filter(|z| z.kind == "forbidden").count();
            let limits = stage.zones.len() - forbidden;
            body = body.child(stage_row().child(crate::icons::icon("laser-zone", 0xe86a5f, 12.)).child(div().text_color(rgb(ui::TEXT_DIM)).child(trf(
                "Laser zones: {forbidden} forbidden, {limits} with a power limit",
                &[("forbidden", &forbidden), ("limits", &limits)],
            ))));
        }

        if !stage.fixtures.is_empty() {
            body = body.child(
                stage_row()
                    .pt_2()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(div().w(px(12.)))
                    .child(div().w(px(100.)).child(tr("Fixture")))
                    .child(div().w(px(56.)).child(tr("Address")))
                    .child(div().w(px(50.)).child(tr("From")))
                    .child(div().w(px(50.)).child(tr("Dimmer")))
                    .child(div().w(px(14.)))
                    .child(div().child(tr("Pan / Tilt"))),
            );
            for fixture in &stage.fixtures {
                let source = match fixture.source.as_str() {
                    "dmx" => tr("console"),
                    "patch" => tr("patch"),
                    _ => tr("settings"),
                };
                let mut row = stage_row()
                    .child(crate::icons::icon("fixture", 0xf0c95a, 12.))
                    .child(div().w(px(100.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(fixture.name.clone()))
                    .child(div().w(px(56.)).text_color(rgb(ui::TEXT_DIM)).child(format!("{}.{:03}", fixture.universe, fixture.address)))
                    .child(div().w(px(50.)).text_color(rgb(if fixture.source == "fixture" { ui::TEXT_DIM } else { 0x4fc3f7 })).child(source))
                    .child(meter(fixture.dimmer, 0xf0c95a, 50.))
                    .child(swatch(fixture.color, 1.0))
                    .child(div().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.0}° / {:.0}°", fixture.pan, fixture.tilt)));
                if let Some(error) = &fixture.error {
                    row = row.child(div().text_color(rgb(ui::WARN)).child(error.clone()));
                }
                body = body.child(row);
            }
        }
        for (icon, name, source, brightness, error) in stage
            .projectors
            .iter()
            .map(|p| ("projector", &p.name, &p.source, p.brightness, &p.error))
            .chain(stage.screens.iter().map(|s| ("screen", &s.name, &s.source, s.brightness, &s.error)))
        {
            let mut row = stage_row()
                .child(crate::icons::icon(icon, if icon == "projector" { 0xe8b96a } else { 0x6fc8e8 }, 12.))
                .child(div().w(px(100.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(name.clone()))
                .child(div().w(px(130.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(rgb(ui::TEXT_DIM)).child(source.clone()))
                .child(div().text_color(rgb(ui::TEXT_DIM)).child(format!("× {brightness:.2}")));
            if let Some(error) = error {
                row = row.child(div().text_color(rgb(ui::WARN)).child(error.clone()));
            }
            body = body.child(row);
        }

        body
    }

    fn render_dmx(&self, mut body: gpui::Stateful<gpui::Div>, stage: &StageState, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let ports = &stage.dmx;
        body = body.child(section(tr("DMX")));
        let input = |port: Option<u16>| port.map(|p| p.to_string()).unwrap_or_else(|| tr("off").to_string());
        let receiving = if ports.receiving.is_empty() {
            tr("nothing received").to_string()
        } else {
            trf("receiving universes {list}", &[("list", &ports.receiving.iter().map(u16::to_string).collect::<Vec<_>>().join(", "))])
        };
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .px_2()
                .pt_1()
                .text_xs()
                .child(crate::icons::icon("dmx", ui::TEXT_DIM, 12.))
                .child(trf("Art-Net in: {port}", &[("port", &input(ports.artnet_port))]))
                .child(trf("sACN in: {port}", &[("port", &input(ports.sacn_port))]))
                .child(div().text_color(rgb(if ports.receiving.is_empty() { ui::TEXT_DIM } else { ui::OK })).child(receiving)),
        );
        let output = ports.output;
        let lan = ports.lan;
        let mut controls = div().flex().flex_wrap().items_center().gap_1().px_2().pt_1().child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Output")));
        for (id, label, value, tip) in [
            ("live-dmx-off", tr("Off"), DmxOutput::Off, tr("The fixtures stay virtual")),
            ("live-dmx-artnet", tr("Art-Net"), DmxOutput::ArtNet, tr("Send the fixtures as Art-Net (to the output address)")),
            ("live-dmx-sacn", tr("sACN"), DmxOutput::Sacn, tr("Send the fixtures as sACN (E1.31)")),
        ] {
            let key = match value {
                DmxOutput::Off => "off",
                DmxOutput::ArtNet => "art_net",
                DmxOutput::Sacn => "sacn",
            };
            controls = controls.child(
                ui::tool_button(id, label, output == value, cx.listener(move |this, _, _, cx| this.send(stage::methods::DMX_CONFIG, json!({ "output": key }), cx))).tooltip(ui::tooltip(tip)),
            );
        }
        controls = controls
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(ports.output_address.clone()))
            .child(div().w(px(8.)))
            .child(ui::checkbox("live-dmx-lan", lan).on_click(cx.listener(move |this, _, _, cx| this.send(stage::methods::DMX_CONFIG, json!({ "lan": !lan }), cx))))
            .child(div().id("live-dmx-lan-label").text_xs().child(tr("Listen on the network")).tooltip(ui::tooltip(tr("Receive DMX from other computers, not only from this one"))));
        body = body.child(controls);
        if let Some(error) = &ports.error {
            body = body.child(div().px_2().text_xs().text_color(rgb(ui::WARN)).child(error.clone()));
        }
        body = body.child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf(
            "Packets: {input} in, {output} out",
            &[("input", &ports.packets_in), ("output", &ports.packets_out)],
        )));

        // The monitor: one button per universe and direction.
        let mut universes: Vec<(u16, bool)> = Vec::new();
        for fixture in &stage.fixtures {
            universes.push((fixture.universe, true));
        }
        for universe in &ports.receiving {
            universes.push((*universe, false));
        }
        universes.sort();
        universes.dedup();
        let mut pick = div().flex().flex_wrap().items_center().gap_1().px_2().pt_1().child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Monitor")));
        for (universe, out) in universes {
            let on = self.monitor == Some((universe, out));
            let label = if out { trf("U{n} out", &[("n", &universe)]) } else { trf("U{n} in", &[("n", &universe)]) };
            pick = pick.child(ui::tool_button(SharedString::from(format!("live-dmx-u{universe}-{out}")), label, on, cx.listener(move |this, _, _, cx| {
                this.monitor = if on { None } else { Some((universe, out)) };
                this.dmx = None;
                this.failed = None;
                cx.notify();
            })));
        }
        body = body.child(pick);
        let Some((universe, out)) = self.monitor else { return body };
        let direction = if out { "output" } else { "input" };
        let Some(values) = self.dmx.as_ref().and_then(|m| m.universes.iter().find(|u| u.universe == universe && u.direction == direction)) else {
            return body.child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No values for this universe yet")));
        };
        let patch: Vec<(u16, u16, String)> = self.dmx.as_ref().map(|m| m.patch.iter().filter(|p| p.0 == universe).map(|p| (p.1, p.2, p.3.clone())).collect()).unwrap_or_default();
        let mut grid = div().flex().flex_wrap().gap(px(1.)).px_2().pt_1();
        for (i, value) in values.channels.iter().enumerate() {
            let channel = i as u16 + 1;
            let owner = patch.iter().position(|(first, last, _)| channel >= *first && channel <= *last);
            let tint = match owner {
                Some(n) if n % 2 == 0 => 0x2a3540,
                Some(_) => 0x3a3326,
                None => 0x1b1b1b,
            };
            let level = f32::from(*value) / 255.0;
            let mut cell = div()
                .id(SharedString::from(format!("dmx-{channel}")))
                .w(px(24.))
                .h(px(22.))
                .flex()
                .flex_col()
                .bg(rgb(tint))
                .text_size(px(9.))
                .child(div().text_color(rgb(ui::TEXT_DIM)).child(channel.to_string()))
                .child(div().text_color(rgb(if *value > 0 { ui::TEXT } else { 0x555555 })).child(value.to_string()))
                .child(div().h(px(2.)).w(relative(level)).bg(rgb(0x4fc3f7)));
            if let Some(n) = owner {
                let (first, last, name) = &patch[n];
                cell = cell.tooltip(ui::tooltip(format!("{name}: {first}–{last}")));
            }
            grid = grid.child(cell);
        }
        body.child(grid).child(div().px_2().pt_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf(
            "Universe {n} {direction} · from {source}",
            &[("n", &universe), ("direction", &tr(if out { "out" } else { "in" })), ("source", &values.source)],
        )))
    }
}
