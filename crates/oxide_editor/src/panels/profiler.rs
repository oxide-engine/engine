//! Profiler: FPS and frame time with a graph of the last seconds, CPU times
//! per schedule (game) and per phase (render), GPU times per pass,
//! memory and counts; pause, capture of N frames with CSV export and
//! a statistics overlay in the viewport (like `stat unit` / `stat gpu`).
//!
//! Reads the game with `oxide.profiler.*` four times a second, only
//! while the panel is visible.

use gpui_component::scroll::ScrollableElement as _;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, tr_dyn, trf};
use crate::session::Session;
use crate::ui;
use gpui::{Bounds, Context, FocusHandle, Hsla, Pixels, Render, SharedString, Window, canvas, div, fill, point, prelude::*, px, relative, rgb, size};
use gpui_component::dock::BasePanel;
use oxide_protocol::profiler::{self as profiler_protocol, CaptureState, FrameHistory, FrameSample, OverlayMode, ProfilerSnapshot, Timing};
use serde_json::json;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(250);
/// Frames kept for the graph.
const GRAPH_FRAMES: usize = 600;
const CAPTURE_CHOICES: [u32; 3] = [120, 300, 1000];

enum Capture {
    Idle,
    Running(u32),
    Done { state: CaptureState, saved: Option<PathBuf> },
    Failed(String),
}

pub struct ProfilerPanel {
    focus: FocusHandle,
    snapshot: Option<ProfilerSnapshot>,
    history: VecDeque<FrameSample>,
    in_flight: bool,
    stale: bool,
    /// The game has no profiler (compiled earlier) or never answers.
    error: Option<String>,
    last: Option<Instant>,
    /// The game process the history refers to: if it changes, start over.
    generation: Option<u64>,
    paused: bool,
    capture_frames: u32,
    capture: Capture,
}

impl ProfilerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            snapshot: None,
            history: VecDeque::new(),
            in_flight: false,
            stale: false,
            error: None,
            last: None,
            generation: None,
            paused: false,
            capture_frames: 300,
            capture: Capture::Idle,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = Session::global(cx).read(cx);
        let generation = session.generation();
        if self.generation != Some(generation) {
            // A new game: the old one's history and state no longer apply.
            self.generation = Some(generation);
            self.snapshot = None;
            self.history.clear();
            self.error = None;
            self.stale = false;
        }
        if self.paused || self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = session.client() else { return };
        let since = self.history.back().map_or(0, |sample| sample.frame);
        self.in_flight = true;
        self.last = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let snapshot: ProfilerSnapshot = serde_json::from_value(client.call(profiler_protocol::methods::SNAPSHOT, None)?)?;
                    let history: FrameHistory =
                        serde_json::from_value(client.call(profiler_protocol::methods::HISTORY, Some(json!({ "since": since })))?)?;
                    Ok::<_, anyhow::Error>((snapshot, history))
                })
                .await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                match result {
                    Ok((snapshot, history)) => {
                        // The game restarts from 0 after a hot restart.
                        if snapshot.frame < this.history.back().map_or(0, |s| s.frame) {
                            this.history.clear();
                        }
                        this.history.extend(history.frames);
                        while this.history.len() > GRAPH_FRAMES {
                            this.history.pop_front();
                        }
                        this.snapshot = Some(snapshot);
                        this.stale = false;
                        this.error = None;
                    }
                    Err(err) => {
                        let message = format!("{err:#}");
                        if this.snapshot.is_some() {
                            this.stale = true;
                        } else if message.contains("not found") || message.contains("Method") {
                            this.error = Some(tr("The project was compiled without the profiler: press Compile to use it").to_string());
                        } else if message.contains("profiler is off") {
                            this.error = Some(tr("The profiler is off in this project").to_string());
                        } else {
                            this.error = Some(tr("Loading…").to_string());
                        }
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

    fn start_capture(&mut self, cx: &mut Context<Self>) {
        if matches!(self.capture, Capture::Running(_)) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        let frames = self.capture_frames;
        self.capture = Capture::Running(frames);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::control_profiler::capture(&client, frames) }).await;
            this.update(cx, |this, cx| {
                this.capture = match result {
                    Ok(state) => Capture::Done { state, saved: None },
                    Err(err) => Capture::Failed(format!("{err:#}")),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn export_csv(&mut self, cx: &mut Context<Self>) {
        let Capture::Done { state, saved } = &mut self.capture else { return };
        let path = match crate::control_profiler::default_capture_path(cx) {
            Ok(path) => path,
            Err(err) => {
                Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Error, format!("{err:#}")));
                return;
            }
        };
        match crate::control_profiler::write_csv(state, &path) {
            Ok(()) => {
                let message = trf("Profiler capture saved to {path}", &[("path", &path.display())]);
                *saved = Some(path);
                Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Info, message));
            }
            Err(err) => Session::global(cx).update(cx, |session, _| session.log_editor(crate::log::Level::Error, format!("{err:#}"))),
        }
        cx.notify();
    }

    fn set_overlay(&mut self, mode: OverlayMode, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.overlay = mode;
        }
        Session::global(cx).update(cx, |session, cx| session.set_stats_overlay(mode, cx));
        cx.notify();
    }
}

panel_presentation!(ProfilerPanel, PanelKind::Profiler);

impl BasePanel for ProfilerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Profiler.name()
    }
}

fn ms(value: f64) -> String {
    format!("{value:.2} ms")
}

fn bytes(value: u64) -> String {
    let v = value as f64;
    if v >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB", v / (1024.0 * 1024.0 * 1024.0))
    } else if v >= 1024.0 * 1024.0 {
        format!("{:.1} MB", v / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", v / 1024.0)
    }
}

/// Colour of a time relative to 60 and 30 FPS.
fn budget_color(ms: f32) -> u32 {
    if ms <= 16.7 {
        ui::OK
    } else if ms <= 33.4 {
        ui::WARN
    } else {
        ui::ERROR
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

/// A row with a name, values and a bar proportional to `fraction`.
fn bar_row(id: SharedString, name: String, values: Vec<String>, fraction: f32, color: u32, tip: Option<String>) -> gpui::Stateful<gpui::Div> {
    let mut row = div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .h(px(20.))
        .text_xs()
        .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
        .child(div().w(px(190.)).flex_shrink_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(name));
    for value in values {
        row = row.child(div().w(px(70.)).flex_shrink_0().text_right().child(value));
    }
    row = row.child(
        div()
            .flex_1()
            .min_w(px(40.))
            .h(px(8.))
            .bg(rgb(0x1b1b1b))
            .child(div().h_full().w(relative(fraction.clamp(0.0, 1.0))).bg(rgb(color))),
    );
    if let Some(tip) = tip {
        row = row.tooltip(ui::tooltip(tip));
    }
    row
}

fn timing_rows(prefix: &str, timings: &[Timing], scale: f64, color: u32) -> Vec<gpui::Stateful<gpui::Div>> {
    timings
        .iter()
        .map(|t| {
            bar_row(
                SharedString::from(format!("{prefix}-{}", t.name)),
                t.name.clone(),
                vec![ms(t.ms), ms(t.max_ms)],
                (t.ms / scale) as f32,
                color,
                None,
            )
        })
        .collect()
}

/// The frame graph: one bar per frame (coloured by budget) and the marks
/// for game CPU (light blue) and GPU (orange); lines at 16.7 and 33.3 ms.
fn frame_graph(history: Vec<FrameSample>) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            window.paint_quad(fill(bounds, rgb(0x161616)));
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            // Scale: at least 33 ms, otherwise the worst visible frame.
            let bar_w = 3.0f32;
            let visible = ((width / bar_w) as usize).min(history.len());
            let shown = &history[history.len() - visible..];
            let top = shown.iter().map(|s| s.frame_ms.max(s.gpu_ms)).fold(33.4f32, f32::max) * 1.1;
            let y_of = |ms: f32| height - (ms / top).min(1.0) * height;
            for (i, sample) in shown.iter().enumerate() {
                let x = width - (visible - i) as f32 * bar_w;
                let y = y_of(sample.frame_ms);
                let color: Hsla = rgb(budget_color(sample.frame_ms)).into();
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x + px(x), bounds.origin.y + px(y)), size(px(bar_w - 1.0), px(height - y))),
                    color.opacity(0.55),
                ));
                for (value, mark) in [(sample.game_ms, 0x4fc3f7), (sample.gpu_ms, 0xff9f43)] {
                    if value > 0.0 {
                        let y = y_of(value);
                        window.paint_quad(fill(
                            Bounds::new(point(bounds.origin.x + px(x), bounds.origin.y + px(y - 1.0)), size(px(bar_w - 1.0), px(2.0))),
                            rgb(mark),
                        ));
                    }
                }
            }
            for budget in [16.7f32, 33.3] {
                let y = y_of(budget);
                let line: Hsla = rgb(0xffffff).into();
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x, bounds.origin.y + px(y)), size(bounds.size.width, px(1.0))),
                    line.opacity(0.15),
                ));
            }
        },
    )
    .w_full()
    .h(px(110.))
}

impl Render for ProfilerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let connected = Session::global(cx).read(cx).client().is_some();
        let snapshot = self.snapshot.clone();

        // Command bar.
        let mut toolbar = div().flex().flex_wrap().items_center().gap_1().px_2().py_1();
        toolbar = toolbar.child(ui::tool_button(
            "profiler-pause",
            if self.paused { tr("Resume") } else { tr("Pause") },
            self.paused,
            cx.listener(|this, _, _, cx| {
                this.paused = !this.paused;
                this.last = None;
                cx.notify();
            }),
        ));
        toolbar = toolbar.child(div().w(px(8.)));
        let running = matches!(self.capture, Capture::Running(_));
        toolbar = toolbar.child(ui::tool_button(
            "profiler-capture",
            match self.capture {
                Capture::Running(n) => trf("Capturing {n} frames…", &[("n", &n)]).into(),
                _ => SharedString::from(trf("Capture {n} frames", &[("n", &self.capture_frames)])),
            },
            running,
            cx.listener(|this, _, _, cx| this.start_capture(cx)),
        ));
        for frames in CAPTURE_CHOICES {
            toolbar = toolbar.child(ui::tool_button(
                SharedString::from(format!("profiler-frames-{frames}")),
                SharedString::from(frames.to_string()),
                self.capture_frames == frames,
                cx.listener(move |this, _, _, cx| {
                    this.capture_frames = frames;
                    cx.notify();
                }),
            ));
        }
        if matches!(self.capture, Capture::Done { .. }) {
            toolbar = toolbar.child(ui::tool_button(
                "profiler-export",
                tr("Export CSV"),
                false,
                cx.listener(|this, _, _, cx| this.export_csv(cx)),
            ));
        }
        toolbar = toolbar.child(div().w(px(8.))).child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Viewport stats")));
        let overlay = snapshot.as_ref().map(|s| s.overlay).unwrap_or_default();
        for (mode, label) in [(OverlayMode::Off, tr("Off")), (OverlayMode::Unit, tr("Unit")), (OverlayMode::UnitGraph, tr("Unit Graph")), (OverlayMode::Gpu, tr("GPU"))] {
            toolbar = toolbar.child(ui::tool_button(
                SharedString::from(format!("profiler-overlay-{}", mode.key())),
                label,
                overlay == mode,
                cx.listener(move |this, _, _, cx| this.set_overlay(mode, cx)),
            ));
        }

        let mut body = div().id("profiler-body").flex().flex_col().flex_1().min_h(px(0.)).pb_3();
        if !connected {
            body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")));
        } else if let Some(error) = self.error.clone().filter(|_| snapshot.is_none()) {
            body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(error));
        } else if let Some(s) = snapshot {
            body = self.render_snapshot(body, s);
        } else {
            body = body.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Reading the profiler…")));
        }

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Profiler))
            .when(self.stale, |this| this.child(super::stale_badge()))
            .child(div().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER)).child(toolbar))
            .child(body.overflow_y_scrollbar())
    }
}

impl ProfilerPanel {
    fn render_snapshot(&self, mut body: gpui::Stateful<gpui::Div>, s: ProfilerSnapshot) -> gpui::Stateful<gpui::Div> {
        let frame_ms = s.frame_ms.unwrap_or(0.0);
        // Summary at the top, like `stat unit`.
        let game: f64 = s.cpu_main.iter().map(|t| t.ms).sum();
        let render: f64 = s.cpu_render.iter().map(|t| t.ms).sum();
        let mut summary = div().flex().flex_wrap().items_baseline().gap_4().px_2().pt_2();
        summary = summary
            .child(
                div()
                    .text_xl()
                    .text_color(rgb(budget_color(frame_ms as f32)))
                    .child(format!("{:.0} FPS", s.fps.unwrap_or(0.0))),
            )
            .child(div().text_sm().child(trf("Frame {ms}", &[("ms", &ms(frame_ms))])))
            .child(div().text_sm().text_color(rgb(0x4fc3f7)).child(trf("Game {ms}", &[("ms", &ms(game))])))
            .child(div().text_sm().child(trf("Render {ms}", &[("ms", &ms(render))])))
            .child(div().text_sm().text_color(rgb(0xff9f43)).child(match s.gpu_frame_ms.or(s.gpu_total_ms) {
                Some(gpu) => trf("GPU {ms}", &[("ms", &ms(gpu))]),
                None => tr("GPU n/a").to_string(),
            }));
        if s.tracy {
            summary = summary.child(div().text_xs().text_color(rgb(ui::OK)).child(tr("Tracy on")));
        }
        body = body.child(summary).child(div().px_2().pt_1().child(frame_graph(self.history.iter().copied().collect())));
        body = body.child(
            div()
                .px_2()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("Bars: frame time (green ≤ 16.7 ms, yellow ≤ 33.3 ms) · blue: game CPU · orange: GPU")),
        );
        match &self.capture {
            Capture::Done { state, saved } => {
                let n = state.frames.len().max(1) as f64;
                let mean = state.frames.iter().map(|f| f64::from(f.sample.frame_ms)).sum::<f64>() / n;
                let worst = state.frames.iter().map(|f| f64::from(f.sample.frame_ms)).fold(0.0, f64::max);
                let mut line = trf(
                    "Captured {n} frames: average {avg}, worst {worst}",
                    &[("n", &state.frames.len()), ("avg", &ms(mean)), ("worst", &ms(worst))],
                );
                if let Some(path) = saved {
                    line = format!("{line} · {}", path.display());
                }
                body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::OK)).child(line));
            }
            Capture::Failed(err) => body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::ERROR)).child(err.clone())),
            _ => {}
        }

        // Common scale of the time bars: the frame (at least 16.7 ms).
        let scale = frame_ms.max(16.7);
        let header = |a: SharedString, b: SharedString| {
            div()
                .flex()
                .gap_2()
                .px_2()
                .h(px(18.))
                .items_center()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(div().w(px(190.)).flex_shrink_0())
                .child(div().w(px(70.)).flex_shrink_0().text_right().child(a))
                .child(div().w(px(70.)).flex_shrink_0().text_right().child(b))
        };
        body = body
            .child(section(tr("CPU · game thread (schedules)")))
            .child(header(tr("avg"), tr("max")))
            .children(timing_rows("cpu-main", &s.cpu_main, scale, 0x4fc3f7));
        if !s.cpu_render.is_empty() {
            body = body
                .child(section(tr("CPU · render world (phases)")))
                .child(header(tr("avg"), tr("max")))
                .children(timing_rows("cpu-render", &s.cpu_render, scale, 0xb39ddb));
        }

        if !s.cpu_ai.is_empty() {
            body = body
                .child(section(tr("CPU · AI (part of the game thread)")))
                .child(header(tr("avg"), tr("max")))
                .children(timing_rows("cpu-ai", &s.cpu_ai, scale, oxide_protocol::icon_colors::AI));
        }

        body = body.child(section(tr("GPU · passes"))).child(header(tr("GPU"), tr("CPU")));
        if !s.gpu_timestamps {
            body = body.child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(rgb(ui::WARN))
                    .child(tr("This GPU has no timestamp queries: only the CPU time to record each pass is shown")),
            );
        }
        if s.gpu.is_empty() {
            body = body.child(div().px_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No GPU passes measured yet")));
        }
        for pass in &s.gpu {
            let depth = pass.name.matches('/').count();
            let name = format!("{}{}", "  ".repeat(depth), pass.name.rsplit('/').next().unwrap_or(&pass.name));
            let value = pass.gpu_ms.or(pass.cpu_ms).unwrap_or(0.0);
            body = body.child(bar_row(
                SharedString::from(format!("gpu-{}", pass.name)),
                name,
                vec![pass.gpu_ms.map_or("—".to_owned(), ms), pass.cpu_ms.map_or("—".to_owned(), ms)],
                (value / scale) as f32,
                0xff9f43,
                Some(pass.name.clone()),
            ));
        }

        // Memory.
        let m = &s.memory;
        body = body.child(section(tr("Memory")));
        let mut kv = Vec::new();
        if let Some(ws) = m.process_bytes {
            kv.push((tr("Process RAM (working set)"), bytes(ws)));
        }
        if let Some(private) = m.process_private_bytes {
            kv.push((tr("Process RAM (private)"), bytes(private)));
        }
        match (m.vram_allocated, m.vram_reserved) {
            (Some(allocated), Some(reserved)) => {
                kv.push((tr("VRAM allocated"), bytes(allocated)));
                kv.push((tr("VRAM reserved"), bytes(reserved)));
            }
            _ => kv.push((tr("VRAM"), tr("not reported by this GPU backend").to_string())),
        }
        kv.push((tr("Textures (estimate)"), format!("{} · {}", m.textures, bytes(m.texture_bytes))));
        body = body.children(kv.into_iter().enumerate().map(|(i, (k, v))| key_value(i, k, v)));
        if let Some(allocated) = m.vram_allocated.filter(|a| *a > 0) {
            for group in &m.vram_groups {
                body = body.child(bar_row(
                    SharedString::from(format!("vram-{}", group.name)),
                    format!("  {}", group.name),
                    vec![bytes(group.bytes), format!("{}", group.allocations)],
                    group.bytes as f32 / allocated as f32,
                    0x81c784,
                    Some(trf("{n} allocations", &[("n", &group.allocations)]).to_string()),
                ));
            }
        }

        // Virtual textures: how full each atlas is.
        if !s.virtual_textures.is_empty() {
            body = body.child(section(tr("Virtual Textures")));
        }
        for atlas in &s.virtual_textures {
            let blurred = atlas.bias > 0.0;
            let tip = if blurred {
                trf("What is seen does not fit: everything gives up {levels} levels. Give it more memory", &[("levels", &format!("{:.1}", atlas.bias))])
            } else {
                trf(
                    "{wanted} pages seen, {missing} not there yet, {updated} brought in by the last frame, {outdated} to draw again",
                    &[("wanted", &atlas.wanted), ("missing", &atlas.missing), ("updated", &atlas.updated), ("outdated", &atlas.outdated)],
                )
            };
            body = body.child(bar_row(
                SharedString::from(format!("virtual-texture-{}", atlas.name)),
                format!("  {}", tr_dyn(&atlas.name)),
                vec![bytes(atlas.bytes), format!("{} / {}", atlas.resident, atlas.pages)],
                atlas.resident as f32 / atlas.pages.max(1) as f32,
                if blurred { 0xe57373 } else { 0x4db6ac },
                Some(tip.to_string()),
            ));
        }

        // Counts.
        let c = &s.counts;
        body = body.child(section(tr("Counts")));
        let mut kv = vec![
            (tr("Entities (including the engine's own)"), c.entities.to_string()),
            (tr("Meshes"), c.meshes.to_string()),
            (tr("Facet meshes"), c.facet_meshes.to_string()),
            (tr("Facet clusters drawn"), c.facet_clusters.map_or("—".to_owned(), |n| n.to_string())),
            (tr("Lights"), trf("{n} ({shadows} with shadows)", &[("n", &c.lights), ("shadows", &c.shadow_casting_lights)])),
            (tr("Lamp shadow maps redrawn"), trf("{n} of {all}", &[("n", &c.light_shadow_maps_drawn), ("all", &c.light_shadow_maps)])),
            (tr("Particle effects"), c.particle_effects.to_string()),
        ];
        kv.push((tr("Game cameras"), c.cameras.to_string()));
        kv.push((tr("Views drawn"), c.views.to_string()));
        kv.push((tr("Command buffers"), c.command_buffers.to_string()));
        // The Facet rows carry its mark, ice blue when Facet draws something.
        let facet = [tr("Facet meshes"), tr("Facet clusters drawn")];
        let facet_color = if c.facet_meshes > 0 { ui::FACET_ICE } else { 0x8c8c8c };
        body.children(kv.into_iter().enumerate().map(|(i, (k, v))| {
            let icon = facet.contains(&k).then_some(("facet", facet_color));
            key_value_with(i + 100, k, v, icon)
        }))
    }
}

fn key_value(i: usize, key: SharedString, value: String) -> impl IntoElement {
    key_value_with(i, key, value, None)
}

/// A row of the profiler, with an icon before the name when given.
fn key_value_with(i: usize, key: SharedString, value: String, icon: Option<(&'static str, u32)>) -> impl IntoElement {
    div()
        .id(("profiler-kv", i))
        .flex()
        .gap_2()
        .px_2()
        .h(px(20.))
        .items_center()
        .text_xs()
        .child(
            div()
                .w(px(190.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .text_color(rgb(ui::TEXT_DIM))
                .children(icon.map(|(name, color)| crate::icons::icon(name, color, 11.)))
                .child(key),
        )
        .child(div().child(value))
}
