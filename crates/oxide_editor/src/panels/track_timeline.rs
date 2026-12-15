//! Track Timeline: a music track of the Content as the deck of a DJ program
//! shows it. The waveform (bass warm, highs cold), the beat and bar grid
//! from the offline analysis (`<track>.oxbeat`), the sections as coloured
//! bands with a marker at their first bar, and the playhead when the game
//! plays the track.
//!
//! A marker drags along the bars: when it is dropped, the new start goes
//! into the `manual` block of the analysis (it survives reimports) and the
//! track is reimported, so the running game gets it. Clicking a marker
//! selects it: its kind changes or it goes away from the bar above the
//! timeline; a double click on the timeline adds a section on that bar.

use gpui_component::scroll::ScrollableElement as _;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, PathBuilder, Pixels, Render, Rgba, SharedString,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use gpui_component::dock::BasePanel;
use oxide_protocol::live::{self as live_protocol, MusicState};
use oxide_protocol::track::{SectionKind, TrackAnalysis, TrackAnalysisView, TrackEdit};

use super::{PanelKind, Panels, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;

/// Columns of the waveform, whatever the zoom.
const WAVEFORM_COLUMNS: usize = 4096;
/// How often the music is read while none plays. While a track plays the
/// panel reads it back to back and moves the playhead at every frame of the
/// screen (`crate::live_motion`).
const MUSIC_REFRESH: Duration = Duration::from_millis(250);
const ZOOMS: [f32; 5] = [1., 2., 4., 8., 16.];
/// Height of the section lane above the waveform.
const LANE: f32 = 20.;
/// How close (pixels) a click must be to grab a marker.
const GRAB: f32 = 7.;

/// The colour of a kind of section.
pub fn section_color(kind: SectionKind) -> u32 {
    match kind {
        SectionKind::Intro => 0x5c7cfa,
        SectionKind::Build => 0xffa94d,
        SectionKind::Drop => 0xff5c5c,
        SectionKind::Break => 0x38d9a9,
        SectionKind::Outro => 0x9775fa,
    }
}

pub fn section_label(kind: SectionKind) -> SharedString {
    match kind {
        SectionKind::Intro => tr("Intro"),
        SectionKind::Build => tr("Build-up"),
        SectionKind::Drop => tr("Drop"),
        SectionKind::Break => tr("Break"),
        SectionKind::Outro => tr("Outro"),
    }
}

struct Loaded {
    path: String,
    view: TrackAnalysisView,
    has_manual: bool,
    /// Peak and low-band share per column.
    waveform: Vec<(f32, f32)>,
}

/// A marker being dragged: the section that started at `from` now at `to`.
#[derive(Clone, Copy)]
struct Drag {
    from: u32,
    to: u32,
    moved: bool,
}

pub struct TrackTimelinePanel {
    focus: FocusHandle,
    selected: Option<String>,
    loaded: Option<Loaded>,
    loading: Option<String>,
    error: Option<String>,
    music: Option<MusicState>,
    music_in_flight: bool,
    music_last: Option<Instant>,
    /// When `music` was read in the game.
    music_sampled: Option<Instant>,
    /// The last track the game started: the panel shows it once, then the
    /// user's choice stays until the music changes track.
    followed: Option<String>,
    zoom: usize,
    /// Where the timeline was painted (window coordinates, scroll included).
    timeline: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Width of the visible part, for the zoom.
    visible: Rc<Cell<f32>>,
    drag: Option<Drag>,
    /// The bar of the selected marker.
    marker: Option<u32>,
}

impl TrackTimelinePanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let project = ProjectState::global(cx);
        cx.observe(&project, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            selected: None,
            loaded: None,
            loading: None,
            error: None,
            music: None,
            music_in_flight: false,
            music_last: None,
            music_sampled: None,
            followed: None,
            zoom: 0,
            timeline: Rc::new(Cell::new(None)),
            visible: Rc::new(Cell::new(800.)),
            drag: None,
            marker: None,
        }
    }

    /// The audio tracks of the Content.
    fn tracks(cx: &Context<Self>) -> Vec<String> {
        let state = ProjectState::global(cx);
        let state = state.read(cx);
        let Some(open) = state.current.as_ref() else { return Vec::new() };
        let mut tracks: Vec<String> =
            open.assets("", true, "", Some(oxide_project::AssetKind::Audio)).into_iter().map(|record| record.path.clone()).collect();
        tracks.sort();
        tracks
    }

    fn file(path: &str, cx: &Context<Self>) -> Option<PathBuf> {
        ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(path))
    }

    /// Shows a track (control API: `track.analysis` does not move the panel).
    pub fn select(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(path) {
            self.selected = Some(path.to_owned());
            self.marker = None;
            self.drag = None;
            self.load(path.to_owned(), true, cx);
        }
    }

    /// Reads the analysis (and with `waveform` decodes the track) off the UI thread.
    fn load(&mut self, path: String, waveform: bool, cx: &mut Context<Self>) {
        let Some(file) = Self::file(&path, cx) else { return };
        self.loading = Some(path.clone());
        cx.spawn(async move |this, cx| {
            let work_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let analysis = oxide_beat::refresh(&file, false)?.analysis;
                    let wave = if waveform {
                        let audio = oxide_beat::decode(&std::fs::read(&file)?)?;
                        Some(oxide_beat::waveform(&audio, WAVEFORM_COLUMNS))
                    } else {
                        None
                    };
                    Ok::<(TrackAnalysis, Option<Vec<(f32, f32)>>), anyhow::Error>((analysis, wave))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.loading.as_deref() == Some(work_path.as_str()) {
                    this.loading = None;
                }
                if this.selected.as_deref() != Some(work_path.as_str()) {
                    return;
                }
                match result {
                    Ok((analysis, wave)) => {
                        let waveform = match (wave, this.loaded.take()) {
                            (Some(wave), _) => wave,
                            (None, Some(old)) if old.path == work_path => old.waveform,
                            (None, _) => Vec::new(),
                        };
                        this.loaded = Some(Loaded {
                            view: TrackAnalysisView::new(&work_path, &analysis),
                            has_manual: analysis.has_manual(),
                            path: work_path,
                            waveform,
                        });
                        this.error = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Applies a correction, saves it and reimports the track.
    fn edit(&mut self, edit: TrackEdit, cx: &mut Context<Self>) {
        let Some(file) = Self::file(&edit.path, cx) else { return };
        match oxide_beat::edit(&file, &edit) {
            Ok(analysis) => {
                if let Some(loaded) = self.loaded.as_mut().filter(|loaded| loaded.path == edit.path) {
                    loaded.view = TrackAnalysisView::new(&edit.path, &analysis);
                    loaded.has_manual = analysis.has_manual();
                }
                self.error = None;
                let path = edit.path.clone();
                cx.defer(move |cx| crate::control_track::reimport_track(path, cx));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        cx.notify();
    }

    fn reanalyze(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        let Some(file) = Self::file(&path, cx) else { return };
        self.loading = Some(path.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { oxide_beat::refresh(&file, true).map(|refresh| refresh.analysis) }).await;
            this.update(cx, |this, cx| {
                this.loading = None;
                match result {
                    Ok(analysis) => {
                        if let Some(loaded) = this.loaded.as_mut().filter(|loaded| loaded.path == path) {
                            loaded.view = TrackAnalysisView::new(&path, &analysis);
                            loaded.has_manual = analysis.has_manual();
                        }
                        let reimport = path.clone();
                        cx.defer(move |cx| crate::control_track::reimport_track(reimport, cx));
                    }
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The music of the game, for the playhead.
    fn refresh_music(&mut self, cx: &mut Context<Self>) {
        let playing = self.music.as_ref().is_some_and(|m| m.current.is_some());
        if self.music_in_flight || (!playing && self.music_last.is_some_and(|t| t.elapsed() < MUSIC_REFRESH)) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.music = None;
            return;
        };
        self.music_in_flight = true;
        let asked = Instant::now();
        self.music_last = Some(asked);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { serde_json::from_value::<MusicState>(client.call(live_protocol::methods::MUSIC, None)?).map_err(anyhow::Error::from) })
                .await;
            this.update(cx, |this, cx| {
                this.music_in_flight = false;
                if let Ok(music) = result {
                    let now = Instant::now();
                    this.music_sampled = Some(now - (now - asked) / 2);
                    let playing = music.current.as_ref().map(|track| track.path.clone());
                    if playing.is_some() && playing != this.followed && this.drag.is_none() {
                        this.followed.clone_from(&playing);
                        if let Some(path) = playing {
                            this.select(&path, cx);
                        }
                    }
                    this.music = Some(music);
                } else {
                    // Not playing any more as far as the panel knows: the
                    // next reading waits its turn.
                    this.music = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        // While a track plays, the reply redraws the panel, which asks again.
        if !playing {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(MUSIC_REFRESH).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

    /// Seconds at a window x, on the painted timeline.
    fn seconds_at(&self, x: Pixels) -> Option<f64> {
        let bounds = self.timeline.get()?;
        let loaded = self.loaded.as_ref()?;
        let t = f32::from(x - bounds.origin.x) / f32::from(bounds.size.width).max(1.);
        Some(f64::from(t.clamp(0., 1.)) * loaded.view.duration)
    }

    /// The bar nearest to a window x.
    fn bar_at(&self, x: Pixels) -> Option<u32> {
        let seconds = self.seconds_at(x)?;
        let grid = &self.loaded.as_ref()?.view.grid;
        let bar = ((seconds - grid.first_downbeat()) / grid.seconds_per_bar()).round();
        Some(bar.clamp(0., f64::from(self.loaded.as_ref()?.view.bars.saturating_sub(1))) as u32)
    }

    /// The marker under a window x.
    fn marker_at(&self, x: Pixels) -> Option<u32> {
        let bounds = self.timeline.get()?;
        let loaded = self.loaded.as_ref()?;
        let width = f32::from(bounds.size.width);
        loaded
            .view
            .sections
            .iter()
            .filter(|span| span.bar > 0)
            .map(|span| (span.bar, (f32::from(bounds.origin.x) + width * (span.start / loaded.view.duration) as f32 - f32::from(x)).abs()))
            .filter(|(_, distance)| *distance <= GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(bar, _)| bar)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        if event.click_count >= 2 {
            // A double click adds a section on that bar.
            if let Some(bar) = self.bar_at(event.position.x).filter(|bar| *bar > 0) {
                let exists = self.loaded.as_ref().is_some_and(|l| l.view.sections.iter().any(|s| s.bar == bar));
                if !exists {
                    self.edit(TrackEdit { path, bar: Some(bar), kind: Some(SectionKind::Break), ..Default::default() }, cx);
                }
                self.marker = Some(bar);
            }
            return;
        }
        match self.marker_at(event.position.x) {
            Some(bar) => {
                self.marker = Some(bar);
                self.drag = Some(Drag { from: bar, to: bar, moved: false });
            }
            None => self.marker = None,
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(mut drag) = self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            cx.notify();
            return;
        }
        let Some(bar) = self.bar_at(event.position.x) else { return };
        // Between the neighbours: a marker never jumps over another.
        let (low, high) = self.loaded.as_ref().map_or((1, u32::MAX), |loaded| {
            let bars: Vec<u32> = loaded.view.sections.iter().map(|s| s.bar).collect();
            let index = bars.iter().position(|b| *b == drag.from).unwrap_or(0);
            let low = if index > 0 { bars[index - 1] + 1 } else { 1 };
            let high = bars.get(index + 1).map_or(loaded.view.bars.saturating_sub(1), |next| next - 1);
            (low.max(1), high)
        });
        let bar = bar.clamp(low, high.max(low));
        if bar != drag.to {
            drag.to = bar;
            drag.moved = true;
            self.drag = Some(drag);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if drag.moved && drag.to != drag.from
            && let Some(path) = self.selected.clone()
        {
            self.marker = Some(drag.to);
            self.edit(TrackEdit { path, move_bar: Some(drag.from), to_bar: Some(drag.to), ..Default::default() }, cx);
        }
        cx.notify();
    }
}

/// The control API corrected the analysis of `path`: the panel reads it again.
pub fn analysis_changed(path: &str, cx: &mut gpui::App) {
    let Some(panel) = cx.try_global::<Panels>().map(|panels| panels.track_timeline.clone()) else { return };
    let path = path.to_owned();
    panel.update(cx, |panel, cx| {
        if panel.selected.as_deref() == Some(path.as_str()) {
            panel.load(path, false, cx);
        }
    });
}

panel_presentation!(TrackTimelinePanel, PanelKind::TrackTimeline);

impl BasePanel for TrackTimelinePanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::TrackTimeline.name()
    }
}

fn with_alpha(color: u32, alpha: f32) -> Rgba {
    let mut rgba = gpui::rgb(color);
    rgba.a = alpha;
    rgba
}

fn mix(a: u32, b: u32, t: f32) -> Rgba {
    let (a, b) = (gpui::rgb(a), gpui::rgb(b));
    let t = t.clamp(0., 1.);
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: 1. }
}

/// What the painter needs, copied out of the panel.
struct Picture {
    duration: f64,
    grid: oxide_protocol::track::BeatGrid,
    bars: u32,
    /// (bar, start, end, kind) with the dragged marker where it is now.
    sections: Vec<(u32, f64, f64, SectionKind)>,
    waveform: Vec<(f32, f32)>,
    playhead: Option<f64>,
    marker: Option<u32>,
}

fn paint(bounds: Bounds<Pixels>, picture: &Picture, window: &mut Window) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let x_of = |seconds: f64| bounds.origin.x + px(width * (seconds / picture.duration.max(1e-3)) as f32);
    window.paint_quad(fill(bounds, rgb(0x141518)));
    // Section bands: the lane on top, a tint under the waveform.
    for &(_, start, end, kind) in &picture.sections {
        let (left, right) = (x_of(start), x_of(end));
        let band = Bounds::new(point(left, bounds.origin.y), size(right - left, px(LANE)));
        window.paint_quad(fill(band, with_alpha(section_color(kind), 0.55)));
        let tint = Bounds::new(point(left, bounds.origin.y + px(LANE)), size(right - left, px(height - LANE)));
        window.paint_quad(fill(tint, with_alpha(section_color(kind), 0.07)));
    }
    // Grid: beats when there is room, every bar, brighter every 4 and 16.
    let wave_top = bounds.origin.y + px(LANE);
    let wave_height = height - LANE;
    let beat_px = width * (picture.grid.seconds_per_beat() / picture.duration.max(1e-3)) as f32;
    let beats_per_bar = picture.grid.beats_per_bar.max(1);
    for bar in 0..=picture.bars {
        let t = picture.grid.bar_time(f64::from(bar));
        if t > picture.duration {
            break;
        }
        let alpha = if bar % 16 == 0 { 0.5 } else if bar % 4 == 0 { 0.28 } else { 0.13 };
        window.paint_quad(fill(Bounds::new(point(x_of(t), wave_top), size(px(1.), px(wave_height))), with_alpha(0xffffff, alpha)));
        if beat_px >= 6. {
            for beat in 1..beats_per_bar {
                let t = t + f64::from(beat) * picture.grid.seconds_per_beat();
                window.paint_quad(fill(
                    Bounds::new(point(x_of(t), wave_top + px(wave_height * 0.8)), size(px(1.), px(wave_height * 0.2))),
                    with_alpha(0xffffff, 0.12),
                ));
            }
        }
    }
    // Waveform: one bar per pixel column, bass warm, highs cold.
    let columns = picture.waveform.len();
    if columns > 0 {
        let middle = wave_top + px(wave_height / 2.);
        let pixels = width.ceil().max(1.) as usize;
        for x in 0..pixels {
            let first = x * columns / pixels;
            let last = ((x + 1) * columns / pixels).max(first + 1).min(columns);
            let (mut peak, mut low) = (0f32, 0f32);
            for &(p, l) in &picture.waveform[first..last] {
                if p > peak {
                    peak = p;
                    low = l;
                }
            }
            let half = (peak.clamp(0., 1.) * wave_height * 0.46).max(0.5);
            let column = Bounds::new(point(bounds.origin.x + px(x as f32), middle - px(half)), size(px(1.), px(half * 2.)));
            window.paint_quad(fill(column, mix(0x4dabf7, 0xff8a3d, low)));
        }
    }
    // Markers: a line through the waveform with a flag in the lane.
    for &(bar, start, _, kind) in &picture.sections {
        if bar == 0 {
            continue;
        }
        let x = x_of(start);
        let selected = picture.marker == Some(bar);
        let color = if selected { 0xffffff } else { section_color(kind) };
        window.paint_quad(fill(Bounds::new(point(x - px(1.), bounds.origin.y), size(px(2.), px(height))), rgb(color)));
        let mut flag = PathBuilder::fill();
        flag.move_to(point(x, bounds.origin.y));
        flag.line_to(point(x + px(9.), bounds.origin.y));
        flag.line_to(point(x + px(9.), bounds.origin.y + px(LANE - 6.)));
        flag.line_to(point(x, bounds.origin.y + px(LANE)));
        flag.close();
        if let Ok(path) = flag.build() {
            window.paint_path(path, rgb(color));
        }
    }
    // Playhead.
    if let Some(position) = picture.playhead {
        let x = x_of(position);
        window.paint_quad(fill(Bounds::new(point(x - px(1.), bounds.origin.y), size(px(2.), px(height))), rgb(0xffffff)));
    }
}

fn clock(seconds: f64) -> String {
    format!("{}:{:05.2}", (seconds / 60.).floor(), seconds % 60.)
}

impl Render for TrackTimelinePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_music(cx);
        let tracks = Self::tracks(cx);
        // Without a choice: the track the game plays, else the first one.
        if self.selected.as_ref().is_none_or(|selected| !tracks.contains(selected)) {
            let playing = self.music.as_ref().and_then(|m| m.current.as_ref()).map(|c| c.path.clone()).filter(|p| tracks.contains(p));
            if let Some(path) = playing.or_else(|| tracks.first().cloned()) {
                self.select(&path, cx);
            } else {
                self.selected = None;
                self.loaded = None;
            }
        }
        let ahead = crate::live_motion::ahead(self.music_sampled);
        let playing = self
            .music
            .as_ref()
            .and_then(|m| m.current.as_ref())
            .filter(|c| Some(&c.path) == self.selected.as_ref())
            .map(|c| crate::live_motion::advance_track(c, ahead));
        if playing.is_some() {
            window.request_animation_frame();
        }

        // The toolbar: tracks, tempo, actions, zoom.
        let mut picker = div().flex().flex_wrap().gap_1();
        for track in &tracks {
            let name = track.rsplit('/').next().unwrap_or(track).to_owned();
            let path = track.clone();
            let active = self.selected.as_ref() == Some(track);
            picker = picker.child(ui::tool_button(SharedString::from(format!("track-{track}")), name, active, {
                let this = cx.entity().downgrade();
                move |_, _, cx| {
                    let path = path.clone();
                    this.update(cx, |this, cx| this.select(&path, cx)).ok();
                }
            }));
        }
        let info = self.loaded.as_ref().map(|loaded| {
            let view = &loaded.view;
            let mut text = trf(
                "{bpm} BPM · first downbeat {downbeat} s · {bars} bars",
                &[("bpm", &format!("{:.2}", view.grid.bpm)), ("downbeat", &format!("{:.3}", view.first_downbeat)), ("bars", &view.bars)],
            )
            .to_string();
            if loaded.has_manual {
                text.push_str(" · ");
                text.push_str(&tr("corrected by hand"));
            }
            text
        });
        let this = cx.entity().downgrade();
        let reanalyze = ui::icon_button("track-reanalyze", "restart", Some(tr("Analyse Again")), false, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |this, cx| this.reanalyze(cx)).ok();
            }
        });
        let reset = ui::tool_button("track-reset", tr("Reset Corrections"), false, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |this, cx| {
                    if let Some(path) = this.selected.clone() {
                        this.edit(TrackEdit { path, reset: true, ..Default::default() }, cx);
                    }
                })
                .ok();
            }
        });
        let zoom_out = ui::tool_button("track-zoom-out", "−", false, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.zoom = this.zoom.saturating_sub(1);
                    cx.notify();
                })
                .ok();
            }
        });
        let zoom_in = ui::tool_button("track-zoom-in", "+", false, {
            let this = this.clone();
            move |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.zoom = (this.zoom + 1).min(ZOOMS.len() - 1);
                    cx.notify();
                })
                .ok();
            }
        });
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(crate::icons::icon("track-timeline", 0xffa94d, 14.))
            .child(div().flex_1().min_w(px(0.)).child(picker))
            .when_some(info, |this, info| this.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(info)))
            .child(reanalyze)
            .child(reset)
            .child(zoom_out)
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{}×", ZOOMS[self.zoom])))
            .child(zoom_in);

        // The selected marker: its kind, or away.
        let marker_bar = self.marker.and_then(|bar| {
            let loaded = self.loaded.as_ref()?;
            let span = loaded.view.sections.iter().find(|s| s.bar == bar)?;
            Some((bar, span.kind, span.start))
        });
        let mut kinds = div().flex().items_center().gap_1().px_2().py_1().border_b_1().border_color(rgb(ui::BORDER));
        match marker_bar {
            Some((bar, kind, start)) => {
                kinds = kinds.child(
                    div().text_xs().text_color(rgb(ui::TEXT_DIM)).mr_2().child(trf("Bar {bar} · {time}", &[("bar", &(bar + 1)), ("time", &clock(start))])),
                );
                for option in SectionKind::ALL {
                    let this = this.clone();
                    kinds = kinds.child(ui::tool_button(SharedString::from(format!("track-kind-{}", option.key())), section_label(option), option == kind, move |_, _, cx| {
                        this.update(cx, |this, cx| {
                            if let Some(path) = this.selected.clone() {
                                this.edit(TrackEdit { path, bar: Some(bar), kind: Some(option), ..Default::default() }, cx);
                            }
                        })
                        .ok();
                    }));
                }
                let this = this.clone();
                kinds = kinds.child(div().w(px(8.))).child(ui::tool_button("track-remove-section", tr("Remove"), false, move |_, _, cx| {
                    this.update(cx, |this, cx| {
                        if let Some(path) = this.selected.clone() {
                            this.marker = None;
                            this.edit(TrackEdit { path, remove_bar: Some(bar), ..Default::default() }, cx);
                        }
                    })
                    .ok();
                }));
            }
            None => {
                kinds = kinds.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(
                    "Drag a marker to move a section along the bars; click it to change its kind; double-click the timeline to add one.",
                )));
            }
        }

        // The timeline.
        let body = match (&self.loaded, &self.error) {
            (Some(loaded), _) if Some(&loaded.path) == self.selected.as_ref() => {
                let mut sections: Vec<(u32, f64, f64, SectionKind)> = loaded.view.sections.iter().map(|s| (s.bar, s.start, s.end, s.kind)).collect();
                if let Some(drag) = self.drag.filter(|d| d.moved) {
                    // Show the dragged marker where it would land.
                    let at = loaded.view.grid.bar_time(f64::from(drag.to));
                    if let Some(index) = sections.iter().position(|s| s.0 == drag.from) {
                        sections[index].0 = drag.to;
                        sections[index].1 = at;
                        if index > 0 {
                            sections[index - 1].2 = at;
                        }
                    }
                }
                let picture = Rc::new(Picture {
                    duration: loaded.view.duration,
                    grid: loaded.view.grid,
                    bars: loaded.view.bars,
                    sections: sections.clone(),
                    waveform: loaded.waveform.clone(),
                    playhead: playing,
                    marker: self.drag.map(|d| d.to).or(self.marker),
                });
                let width = (self.visible.get() * ZOOMS[self.zoom]).max(200.);
                let timeline = self.timeline.clone();
                let mut labels = div().absolute().top_0().left_0().w(px(width)).h(px(LANE));
                for &(bar, start, end, kind) in &sections {
                    let left = width * (start / loaded.view.duration) as f32;
                    let span = width * ((end - start) / loaded.view.duration) as f32;
                    if span < 30. {
                        continue;
                    }
                    labels = labels.child(
                        div()
                            .absolute()
                            .left(px(left + if bar > 0 { 12. } else { 4. }))
                            .top(px(2.))
                            .w(px(span - 14.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(rgb(0xffffff))
                            .child(section_label(kind)),
                    );
                }
                let strip = div()
                    .relative()
                    .w(px(width))
                    .h_full()
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                timeline.set(Some(bounds));
                            },
                            move |bounds, _, window, _| paint(bounds, &picture, window),
                        )
                        .size_full(),
                    )
                    .child(labels);
                let visible = self.visible.clone();
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .relative()
                    .child(
                        canvas(move |bounds, _, _| visible.set(f32::from(bounds.size.width)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .child(
                        div()
                            .id("track-timeline-scroll")
                            .size_full()
                            .overflow_x_scrollbar()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.mouse_down(event, cx)))
                            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.mouse_move(event, cx)))
                            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.mouse_up(cx)))
                            .child(strip),
                    )
                    .into_any_element()
            }
            (_, Some(error)) => div().p_3().text_sm().text_color(rgb(ui::WARN)).child(error.clone()).into_any_element(),
            _ => div()
                .p_3()
                .text_sm()
                .text_color(rgb(ui::TEXT_DIM))
                .child(if tracks.is_empty() { tr("No music tracks in the Content.") } else { tr("Reading the track…") })
                .into_any_element(),
        };

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::TrackTimeline))
            .child(toolbar)
            .child(kinds)
            .child(body)
    }
}
