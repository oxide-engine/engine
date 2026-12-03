//! Audio Mixer: i bus del gioco come canali di un mixer (fader, VU, mute,
//! solo), gli effetti del bus scelto e gli emitter della scena.
//!
//! Lo stato arriva da `oxide.audio.state` circa dieci volte al secondo (i VU
//! si muovono); le modifiche passano dai metodi `oxide.audio.*` e valgono
//! subito nel gioco. "Save Mixer" le scrive nel file `.oxmixer` del Content,
//! che l'editor reimporta come ogni altro asset.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{Context, Entity, FocusHandle, Render, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::audio::{self as audio_protocol, AudioState, BusEffect, BusState, methods};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Ogni quanto si rilegge lo stato (VU compresi).
const STATE_REFRESH: Duration = Duration::from_millis(100);
/// Fra due invii durante un trascinamento.
const SEND_INTERVAL: Duration = Duration::from_millis(40);
const STRIP_WIDTH: f32 = 112.;
/// Altezza dei fader e dei meter: si adatta al pannello, fra questi limiti,
/// così i canali stanno interi anche in un gruppo basso del dock.
const METER_HEIGHT: f32 = 84.;
const MIN_METER_HEIGHT: f32 = 40.;
const MAX_METER_HEIGHT: f32 = 220.;
/// Quanto occupano, oltre al fader, la barra in alto e il resto del canale.
const STRIP_OVERHEAD: f32 = 150.;

struct Fader {
    state: Entity<SliderState>,
    _subscription: Subscription,
    dragging: bool,
    last_sent: Option<Instant>,
}

pub struct AudioMixerPanel {
    focus: FocusHandle,
    state: Option<AudioState>,
    error: Option<String>,
    in_flight: bool,
    /// L'ultima lettura non è arrivata: si mostra l'ultimo stato valido.
    stale: bool,
    last: Option<Instant>,
    selected_bus: String,
    faders: HashMap<String, Fader>,
    meter_height: f32,
}

impl AudioMixerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            state: None,
            error: None,
            in_flight: false,
            last: None,
            selected_bus: "Master".to_owned(),
            faders: HashMap::new(),
            stale: false,
            meter_height: METER_HEIGHT,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < STATE_REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.state = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(methods::STATE, None)?;
                    Ok::<AudioState, anyhow::Error>(serde_json::from_value(value)?)
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok(state) => {
                        this.state = Some(state);
                        this.stale = false;
                        this.error = None;
                    }
                    // Gioco lento: si tiene l'ultimo stato e si riprova; l'errore
                    // diventa contenuto solo se non si è mai letto niente.
                    Err(err) => {
                        if this.state.is_some() {
                            this.stale = true;
                        } else {
                            this.error = Some(format!("{err:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STATE_REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Manda un metodo al gioco; a risposta arrivata rilegge lo stato.
    fn send(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}"));
                }
                this.last = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn bus(&self, name: &str) -> Option<&BusState> {
        self.state.as_ref()?.buses.iter().find(|bus| bus.config.name == name)
    }

    /// Un fader (slider) per una chiave; nasce alla prima richiesta.
    fn fader(&mut self, key: &str, min: f32, max: f32, step: f32, value: f32, window: &mut Window, cx: &mut Context<Self>) -> Entity<SliderState> {
        if !self.faders.contains_key(key) {
            let state = cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(value));
            let owned = key.to_owned();
            let subscription = cx.subscribe(&state, move |this, _, event: &SliderEvent, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                this.fader_moved(&owned, value, released, cx);
            });
            self.faders.insert(key.to_owned(), Fader { state, _subscription: subscription, dragging: false, last_sent: None });
        }
        let fader = self.faders.get(key).expect("creato sopra");
        // Il valore del gioco vince, tranne mentre lo si trascina.
        if !fader.dragging {
            let state = fader.state.clone();
            if (state.read(cx).value().start() - value).abs() > step * 0.5 {
                state.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        fader.state.clone()
    }

    fn fader_moved(&mut self, key: &str, value: f32, released: bool, cx: &mut Context<Self>) {
        let Some(fader) = self.faders.get_mut(key) else { return };
        fader.dragging = !released;
        if !released && fader.last_sent.is_some_and(|t| t.elapsed() < SEND_INTERVAL) {
            return;
        }
        fader.last_sent = Some(Instant::now());
        let mut parts = key.splitn(4, ':');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some("vol"), Some(bus), None, None) => {
                if let Some(state) = &mut self.state
                    && let Some(row) = state.buses.iter_mut().find(|b| b.config.name == bus)
                {
                    row.config.volume_db = value;
                }
                self.send(methods::SET_BUS, json!({ "bus": bus, "volume_db": value }), cx);
            }
            (Some("fx"), Some(bus), Some(index), Some(param)) => {
                let Ok(index) = index.parse::<usize>() else { return };
                let Some(mut effects) = self.bus(bus).map(|b| b.config.effects.clone()) else { return };
                let Some(effect) = effects.get_mut(index) else { return };
                set_param(effect, param, value);
                if let Some(state) = &mut self.state
                    && let Some(row) = state.buses.iter_mut().find(|b| b.config.name == bus)
                {
                    row.config.effects = effects.clone();
                }
                self.send(methods::SET_EFFECTS, json!({ "bus": bus, "effects": effects }), cx);
            }
            _ => {}
        }
    }

    fn strip(&mut self, bus: &BusState, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = bus.config.name.clone();
        let selected = self.selected_bus == name;
        let fader = self.fader(&format!("vol:{name}"), -60.0, 12.0, 0.5, bus.config.volume_db, window, cx);
        let builtin = audio_protocol::BUILTIN_BUSES.contains(&name.as_str());
        let id = |what: &str| SharedString::from(format!("audio-{what}-{name}"));
        let toggle = |what: &'static str, label: &'static str, tip: &'static str, active: bool, color: u32, field: &'static str, name: String, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("audio-{what}-{name}")))
                .w(px(24.))
                .h(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_xs()
                .cursor_pointer()
                .bg(rgb(if active { color } else { 0x2c2c2c }))
                .text_color(rgb(if active { 0x101010 } else { ui::TEXT }))
                .border_1()
                .border_color(rgb(0x3c3c3c))
                .map(|this| match label {
                    "pause" => this.child(crate::icons::icon("pause", if active { 0x101010 } else { ui::TEXT }, 11.)),
                    _ => this.child(label),
                })
                .tooltip(ui::tooltip(tr(tip)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(methods::SET_BUS, json!({ "bus": name, field: !active }), cx);
                }))
        };
        let meters = div()
            .flex()
            .gap(px(3.))
            .h(px(self.meter_height))
            .child(meter_bar(bus.rms_db[0], bus.peak_db[0], bus.silenced, self.meter_height))
            .child(meter_bar(bus.rms_db[1], bus.peak_db[1], bus.silenced, self.meter_height));
        let select_name = name.clone();
        div()
            .id(id("strip"))
            .w(px(STRIP_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(if selected { ui::ACCENT } else { 0x333333 }))
            .bg(rgb(if selected { 0x1f2a36 } else { 0x2a2a2a }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_bus = select_name.clone();
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_sm()
                            .text_color(rgb(if bus.silenced { ui::TEXT_DIM } else { ui::TEXT }))
                            .child(name.clone()),
                    )
                    .when(!builtin, |row| {
                        let name = name.clone();
                        row.child(
                            div()
                                .id(id("remove"))
                                .px_1()
                                .text_xs()
                                .text_color(rgb(ui::TEXT_DIM))
                                .cursor_pointer()
                                .hover(|s| s.text_color(rgb(ui::ERROR)))
                                .child("✕")
                                .tooltip(ui::tooltip(tr("Remove Bus")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send(methods::REMOVE_BUS, json!({ "bus": name }), cx);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(bus.config.parent.clone().map_or_else(|| tr("output").to_string(), |p| format!("→ {p}"))),
            )
            // Volume, voci ed effetti sotto il nome: restano visibili anche
            // quando il pannello è basso e il fader viene accorciato.
            .child(div().text_xs().whitespace_nowrap().child(format!(
                "{:+.1} dB · {}",
                bus.config.volume_db,
                match bus.config.effects.len() {
                    0 => trf("{voices} v", &[("voices", &bus.voices)]).to_string(),
                    fx => trf("{voices} v · {fx} FX", &[("voices", &bus.voices), ("fx", &fx)]).to_string(),
                }
            )))
            // I pulsanti stanno sopra il fader: si vedono e si premono anche
            // quando il pannello è così basso da tagliare il resto.
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(toggle("mute", "M", "Mute", bus.config.muted, ui::ERROR, "muted", name.clone(), cx))
                    .child(toggle("solo", "S", "Solo: hear only this bus", bus.config.solo, ui::WARN, "solo", name.clone(), cx))
                    .child(toggle("pause", "pause", "Pause with the game", bus.config.pause_with_game, ui::ACCENT, "pause_with_game", name.clone(), cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .items_end()
                    .child(meters)
                    .child(div().h(px(self.meter_height)).overflow_hidden().child(Slider::new(&fader).vertical().h(px(self.meter_height)))),
            )
    }

    fn effects_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let bus_name = self.selected_bus.clone();
        let effects = self.bus(&bus_name).map(|b| b.config.effects.clone()).unwrap_or_default();
        let mut body = div().flex().flex_col().gap_1().px_2().py_1();
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().text_sm().child(trf("Effects on {bus}", &[("bus", &bus_name)])))
            .child(div().flex_1());
        for (kind, label) in [("low_pass", tr("+ Low-pass")), ("high_pass", tr("+ High-pass")), ("reverb", tr("+ Reverb"))] {
            let bus = bus_name.clone();
            let effects = effects.clone();
            header = header.child(ui::tool_button(SharedString::from(format!("audio-add-{kind}")), label, false, cx.listener(move |this, _, _, cx| {
                let mut effects = effects.clone();
                if let Some(effect) = BusEffect::default_of(kind) {
                    effects.push(effect);
                }
                this.send(methods::SET_EFFECTS, json!({ "bus": bus, "effects": effects }), cx);
            })));
        }
        body = body.child(header);
        if effects.is_empty() {
            body = body.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No effects on this bus.")));
        }
        for (index, effect) in effects.iter().enumerate() {
            let title = match effect {
                BusEffect::LowPass { .. } => tr("Low-pass filter"),
                BusEffect::HighPass { .. } => tr("High-pass filter"),
                BusEffect::Reverb { .. } => tr("Reverb"),
            };
            let remove = {
                let bus = bus_name.clone();
                let effects = effects.clone();
                ui::tool_button(SharedString::from(format!("audio-fx-remove-{index}")), "✕", false, cx.listener(move |this, _, _, cx| {
                    let mut effects = effects.clone();
                    effects.remove(index);
                    this.send(methods::SET_EFFECTS, json!({ "bus": bus, "effects": effects }), cx);
                }))
                .tooltip(ui::tooltip(tr("Remove Effect")))
            };
            let mut card = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_1()
                .rounded(px(3.))
                .bg(rgb(0x2a2a2a))
                .child(div().flex().items_center().child(div().flex_1().text_xs().child(title)).child(remove));
            for (param, label, min, max, step, value) in params(effect) {
                let fader = self.fader(&format!("fx:{bus_name}:{index}:{param}"), min, max, step, value, window, cx);
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().w(px(80.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(label)))
                        .child(div().flex_1().child(Slider::new(&fader)))
                        .child(div().w(px(64.)).text_xs().child(format_param(param, value))),
                );
            }
            body = body.child(card);
        }
        body
    }

    fn emitters(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = self.state.as_ref().map(|s| s.emitters.clone()).unwrap_or_default();
        let mut list = div().flex().flex_col().px_2().py_1().gap(px(2.));
        list = list.child(div().text_sm().child(trf("Emitters ({count})", &[("count", &rows.len())])));
        if rows.is_empty() {
            list = list.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No Audio Emitter in the scene: Add › Audio Emitter.")));
        }
        for row in rows {
            let entity = row.entity;
            let playing = row.playing;
            list = list.child(
                div()
                    .id(SharedString::from(format!("audio-emitter-{entity}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(22.))
                    .px_1()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(ui::ROW_HOVER)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        Session::global(cx).update(cx, |session, cx| session.select(Some(entity), cx));
                    }))
                    .child(ui::icon_button(
                        SharedString::from(format!("audio-emitter-play-{entity}")),
                        if playing { "stop" } else { "play" },
                        None,
                        playing,
                        cx.listener(move |this, _, _, cx| {
                            let action = if playing { "stop" } else { "play" };
                            this.send(methods::EMITTER, json!({ "entity": entity, "action": action }), cx);
                        }),
                    ))
                    .child(div().w(px(130.)).overflow_hidden().whitespace_nowrap().text_xs().child(row.name.clone()))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(row.clip.clone()))
                    .child(div().w(px(60.)).text_xs().child(row.bus.clone()))
                    .child(
                        div()
                            .w(px(90.))
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(match (row.spatial, row.distance) {
                                (false, _) => tr("2D").to_string(),
                                (true, Some(d)) if (row.doppler - 1.0).abs() > 0.005 => format!("{d:.1} m · ×{:.2}", row.doppler),
                                (true, Some(d)) => format!("{d:.1} m"),
                                (true, None) => tr("3D").to_string(),
                            }),
                    )
                    .when_some(row.error.clone(), |this, error| this.child(div().text_xs().text_color(rgb(ui::ERROR)).child(error))),
            );
        }
        list
    }
}

/// I parametri modificabili di un effetto: (chiave, etichetta, min, max, passo, valore).
fn params(effect: &BusEffect) -> Vec<(&'static str, &'static str, f32, f32, f32, f32)> {
    match *effect {
        BusEffect::LowPass { cutoff_hz, resonance, mix } | BusEffect::HighPass { cutoff_hz, resonance, mix } => vec![
            ("cutoff_hz", "Cutoff", 20.0, 20_000.0, 10.0, cutoff_hz),
            ("resonance", "Resonance", 0.0, 1.0, 0.01, resonance),
            ("mix", "Mix", 0.0, 1.0, 0.01, mix),
        ],
        BusEffect::Reverb { feedback, damping, stereo_width, mix } => vec![
            ("feedback", "Feedback", 0.0, 0.99, 0.01, feedback),
            ("damping", "Damping", 0.0, 1.0, 0.01, damping),
            ("stereo_width", "Width", 0.0, 1.0, 0.01, stereo_width),
            ("mix", "Mix", 0.0, 1.0, 0.01, mix),
        ],
    }
}

fn set_param(effect: &mut BusEffect, param: &str, value: f32) {
    match effect {
        BusEffect::LowPass { cutoff_hz, resonance, mix } | BusEffect::HighPass { cutoff_hz, resonance, mix } => match param {
            "cutoff_hz" => *cutoff_hz = value,
            "resonance" => *resonance = value,
            "mix" => *mix = value,
            _ => {}
        },
        BusEffect::Reverb { feedback, damping, stereo_width, mix } => match param {
            "feedback" => *feedback = value,
            "damping" => *damping = value,
            "stereo_width" => *stereo_width = value,
            "mix" => *mix = value,
            _ => {}
        },
    }
}

fn format_param(param: &str, value: f32) -> String {
    match param {
        "cutoff_hz" if value >= 1000.0 => format!("{:.1} kHz", value / 1000.0),
        "cutoff_hz" => format!("{value:.0} Hz"),
        _ => format!("{:.0}%", value * 100.0),
    }
}

/// Una barra del VU: riempita fino al valore efficace, con una tacca sul picco.
fn meter_bar(rms_db: f32, peak_db: f32, silenced: bool, height: f32) -> impl IntoElement {
    let fraction = |db: f32| ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let color = if silenced {
        0x555555
    } else if peak_db > -3.0 {
        ui::ERROR
    } else if peak_db > -12.0 {
        ui::WARN
    } else {
        ui::OK
    };
    let fill = fraction(rms_db) * height;
    let peak = fraction(peak_db) * height;
    div()
        .relative()
        .w(px(7.))
        .h(px(height))
        .bg(rgb(0x141414))
        .rounded(px(1.))
        .child(div().absolute().bottom_0().left_0().w_full().h(px(fill)).bg(rgb(color)))
        .when(peak > 1.0, |bar| {
            bar.child(div().absolute().bottom(px(peak - 1.0)).left_0().w_full().h(px(2.)).bg(rgb(color)))
        })
}

panel_presentation!(AudioMixerPanel, PanelKind::AudioMixer);

impl BasePanel for AudioMixerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::AudioMixer.name()
    }
}

impl Render for AudioMixerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let state = self.state.clone();
        if let Some(state) = &state
            && !state.buses.iter().any(|b| b.config.name == self.selected_bus)
        {
            self.selected_bus = "Master".to_owned();
        }
        // I fader dei bus spariti se ne vanno con loro.
        if let Some(state) = &state {
            self.faders.retain(|key, _| {
                let bus = key.split(':').nth(1).unwrap_or_default();
                state.buses.iter().any(|b| b.config.name == bus)
            });
        }

        let mut toolbar = div().flex().flex_wrap().items_center().gap_1().px_2().py_1();
        {
            let parent = self.selected_bus.clone();
            let existing: Vec<String> = state.as_ref().map(|s| s.buses.iter().map(|b| b.config.name.clone()).collect()).unwrap_or_default();
            toolbar = toolbar.child(ui::tool_button("audio-add-bus", tr("+ Bus"), false, cx.listener(move |this, _, _, cx| {
                let name = (1..).map(|n| format!("Bus {n}")).find(|n| !existing.contains(n)).expect("nome libero");
                this.selected_bus = name.clone();
                this.send(methods::ADD_BUS, json!({ "name": name, "parent": parent }), cx);
            })));
        }
        let dirty = state.as_ref().is_some_and(|s| s.mixer_dirty);
        toolbar = toolbar
            .child(ui::tool_button("audio-save", if dirty { tr("Save Mixer ●") } else { tr("Save Mixer") }, dirty, cx.listener(|this, _, _, cx| {
                this.send(methods::SAVE_MIXER, Value::Null, cx);
            })))
            .child(ui::icon_button("audio-stop-previews", "stop", Some(tr("Stop Previews")), false, cx.listener(|this, _, _, cx| {
                crate::audio_preview::stop();
                this.send(methods::STOP_PREVIEWS, Value::Null, cx);
            })))
            .child(div().flex_1());
        if let Some(state) = &state {
            let paused = if state.game_paused { tr(" · paused").to_string() } else { String::new() };
            toolbar = toolbar.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!(
                "{} · {} Hz · {} · {}{}{}",
                if state.backend == "device" { tr("Output device") } else { tr("Silent (no device)") },
                state.sample_rate,
                trf("{voices} voices", &[("voices", &state.voices)]),
                state.mixer_path,
                if state.mixer_dirty { " *" } else { "" },
                paused,
            )));
        }

        // Un contenitore che scorre ha altezza minima zero: senza flex_shrink_0
        // la colonna lo schiaccerebbe e le etichette sotto i fader sparirebbero
        // invece di far scorrere il pannello.
        // Fader alti quanto lascia il pannello (misurato al disegno precedente).
        if let Some((_, bounds)) = super::PanelBounds::of(cx, PanelKind::AudioMixer) {
            // Lo spazio attorno al fader è testo: cresce con la dimensione del font
            // (16 px di rem con il font predefinito).
            let overhead = STRIP_OVERHEAD * f32::from(window.rem_size()) / 16.;
            let wanted = (f32::from(bounds.size.height) - overhead).clamp(MIN_METER_HEIGHT, MAX_METER_HEIGHT).round();
            if (wanted - self.meter_height).abs() >= 1. {
                self.meter_height = wanted;
            }
        }
        let mut strips = div().id("audio-strips").flex().flex_shrink_0().gap_1().p_2().overflow_x_scroll();
        if let Some(state) = &state {
            for bus in &state.buses {
                strips = strips.child(self.strip(bus, window, cx));
            }
        }
        let effects = if state.is_some() { Some(self.effects_editor(window, cx)) } else { None };
        let emitters = self.emitters(cx);

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::AudioMixer))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(toolbar))
            .when(!connected, |this| {
                this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")))
            })
            .when(connected && state.is_none(), |this| {
                this.child(
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(rgb(ui::TEXT_DIM))
                        .child(tr("Loading…")),
                )
            })
            .when(state.is_some(), |this| {
                this.child(
                    div()
                        .id("audio-body")
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .child(strips)
                        .children(effects.map(|e| div().border_t_1().border_color(rgb(ui::BORDER)).child(e)))
                        .child(div().border_t_1().border_color(rgb(ui::BORDER)).child(emitters))
                        .when_some(self.error.clone(), |this, error| {
                            this.child(div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(error))
                        }),
                )
            })
    }
}
