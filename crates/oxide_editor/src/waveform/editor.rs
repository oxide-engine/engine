//! The waveform editor: state, playback, mouse and keys. `panel.rs` draws it.
//!
//! Every edit goes in the sidecar of the clip (`docs/audio.md`, "Waveform
//! editor"); the file on disk stays as it is. What plays here is the edited
//! clip, the same the game gets.

use super::document::{Analysis, Clip, Document, analyse, unique};
use super::view::{self, Span, Units};
use crate::audio_preview;
use crate::i18n::{tr, trf};
use crate::material::fields::{FieldEdit, FieldHost, Fields};
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::toasts::Toast;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathPromptOptions, Pixels, Point, ScrollEvent, Window, WindowId, canvas, prelude::*, px,
};
use oxide_protocol::wave::WaveEdit;
use oxide_wave::wav::{self, Metadata, SampleFormat};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// How close (pixels) the mouse must be to grab a handle.
const GRAB: f32 = 6.;
/// Pixels of movement before a click becomes a selection.
const CLICK_SLOP: f32 = 3.;
/// The shortest part a handle can leave, in seconds.
const LEAST: f64 = 0.005;

/// A number or a name in the side panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    TrimStart,
    TrimEnd,
    FadeIn,
    FadeOut,
    Target,
    MaxGain,
    MarkerAt(usize),
    MarkerName(usize),
    LoopStart(usize),
    LoopEnd(usize),
    LoopName(usize),
}

/// What the mouse holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Handle {
    Trim { end: bool },
    Fade { out: bool },
    Marker(usize),
    LoopEdge { index: usize, end: bool },
    Loop(usize),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Drag {
    Handle { handle: Handle, start: Point<Pixels>, moved: bool, offset: f64 },
    Select { from: f64, start: Point<Pixels>, moved: bool },
    Pan { last: Point<Pixels> },
    Overview,
}

/// How a clip is exported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExportOptions {
    /// 1 or 2; `None` = as the clip.
    pub channels: Option<u16>,
    pub format: SampleFormat,
    /// Markers, loops and title in the file.
    pub metadata: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self { channels: None, format: SampleFormat::default(), metadata: true }
    }
}

pub struct WaveformEditor {
    pub(super) focus: FocusHandle,
    pub doc: Document,
    pub error: Option<String>,
    loading: bool,
    pub(super) analysis: Option<(WaveEdit, Analysis)>,
    measuring: bool,
    pub span: Option<Span>,
    pub selection: Option<(f64, f64)>,
    pub playhead: f64,
    pub looping: bool,
    /// The edits that are playing: when they change the sound is made again.
    playing: Option<WaveEdit>,
    pub marker: Option<usize>,
    pub region: Option<usize>,
    pub units: Units,
    pub snap: bool,
    pub export: ExportOptions,
    pub(super) hover: Option<f64>,
    pub(super) drag: Option<Drag>,
    pub(super) canvas: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) overview: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(super) fields: Fields<Field>,
    pub(super) window: Option<WindowId>,
    was_dirty: bool,
}

impl WaveformEditor {
    pub fn new(doc: Document, cx: &mut Context<Self>) -> Self {
        // After an import the clip or its sidecar may be another.
        cx.observe(&ProjectState::global(cx), |this, _, cx| {
            if this.doc.follow_file() {
                this.changed(cx);
            }
            this.load(cx);
        })
        .detach();
        let mut editor = Self {
            focus: cx.focus_handle(),
            doc,
            error: None,
            loading: false,
            analysis: None,
            measuring: false,
            span: None,
            selection: None,
            playhead: 0.0,
            looping: false,
            playing: None,
            marker: None,
            region: None,
            units: Units::default(),
            snap: true,
            export: ExportOptions::default(),
            hover: None,
            drag: None,
            canvas: Rc::default(),
            overview: Rc::default(),
            fields: Fields::default(),
            window: None,
            was_dirty: false,
        };
        editor.load(cx);
        editor
    }

    /// Decodes the clip off the UI thread, if the file is not the one in memory.
    fn load(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.loading, true) {
            return;
        }
        let (file, known) = (self.doc.file.clone(), self.doc.clip.as_ref().map(|clip| clip.hash));
        let work = cx.background_spawn(async move {
            if let Some(known) = known
                && std::fs::read(&file).is_ok_and(|bytes| blake3::hash(&bytes) == known)
            {
                return Ok(None);
            }
            Clip::read(&file).map(Some)
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                if this.doc.clip.as_ref().map(|clip| clip.hash) != known {
                    // Replaced while this was reading.
                    return;
                }
                match found {
                    Ok(None) => return,
                    Ok(Some(clip)) => this.set_clip(Arc::new(clip), cx),
                    Err(error) => this.error = Some(format!("{error:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The control API does not wait for the background read.
    pub fn load_now(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        if self.doc.clip.is_none() {
            let clip = Clip::read(&self.doc.file)?;
            self.set_clip(Arc::new(clip), cx);
        }
        Ok(())
    }

    pub fn set_clip(&mut self, clip: Arc<Clip>, cx: &mut Context<Self>) {
        self.error = None;
        self.doc.set_clip(clip);
        let duration = self.doc.duration();
        self.span = Some(self.span.unwrap_or(Span::whole(duration)).inside(duration, self.rate()));
        self.playhead = self.playhead.min(duration);
        self.selection = None;
        self.analysis = None;
        self.changed(cx);
    }

    pub(super) fn rate(&self) -> u32 {
        self.doc.clip.as_ref().map_or(48_000, |clip| clip.sound.sample_rate)
    }

    /// The measures follow the edits, one calculation at a time.
    fn measure(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = self.doc.clip.clone() else { return };
        if self.measuring || self.analysis().is_some() {
            return;
        }
        self.measuring = true;
        let edit = self.doc.edit().clone();
        let (work_clip, work_edit) = (clip.clone(), edit.clone());
        let work = cx.background_spawn(async move { analyse(&work_clip, &work_edit) });
        cx.spawn(async move |this, cx| {
            let analysis = work.await;
            this.update(cx, |this, cx| {
                this.measuring = false;
                // The clip may have been replaced in the meantime.
                if this.doc.clip.as_ref().is_some_and(|now| Arc::ptr_eq(now, &clip)) {
                    this.analysis = Some((edit, analysis));
                }
                this.measure(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The last measures, if they are of these edits.
    pub fn analysis(&self) -> Option<&Analysis> {
        self.analysis.as_ref().filter(|(of, _)| of.sounds_like(self.doc.edit())).map(|(_, analysis)| analysis)
    }

    /// Something changed: measures, tab and sound follow.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        let edit = self.doc.edit();
        self.marker = self.marker.filter(|index| *index < edit.markers.len());
        self.region = self.region.filter(|index| *index < edit.loops.len());
        let dirty = self.doc.is_dirty();
        super::set_dirty(&self.doc.path, dirty);
        if std::mem::replace(&mut self.was_dirty, dirty) != dirty {
            let workspace = Workspace::global(cx);
            cx.defer(move |cx| workspace.update(cx, |_, cx| cx.notify()));
        }
        self.measure(cx);
        // The sound that plays is the one in the picture, once the mouse lets go.
        let stale = self.playing.as_ref().is_some_and(|playing| playing != self.doc.edit());
        if stale && self.drag.is_none() && !self.fields.scrubbing() && self.is_playing() {
            let at = self.playhead_now();
            self.play(Some(at), cx);
        }
        cx.notify();
    }

    /// One change with its step of undo. `true` if something changed.
    pub fn change(&mut self, change: impl FnOnce(&mut WaveEdit), cx: &mut Context<Self>) -> bool {
        let done = self.doc.change(change);
        if done {
            self.changed(cx);
        }
        done
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        let done = self.doc.undo();
        self.changed(cx);
        done
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        let done = self.doc.redo();
        self.changed(cx);
        done
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.doc.revert();
        self.changed(cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let path = self.doc.path.clone();
        match self.doc.save() {
            Ok(()) => {
                self.changed(cx);
                Session::global(cx).update(cx, |session, cx| {
                    session.log.editor(crate::log::Level::Info, trf("Saved {path}", &[("path", &path)]));
                    cx.notify();
                });
                ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
                true
            }
            Err(error) => {
                Toast::error(trf("Cannot save {path}", &[("path", &path)])).text(format!("{error:#}")).show(cx);
                false
            }
        }
    }

    // ----- playback

    pub fn is_playing(&self) -> bool {
        audio_preview::now_playing().is_some_and(|now| now.path == self.doc.path)
    }

    /// Where the sound is, in seconds of the source.
    pub fn playhead_now(&self) -> f64 {
        let Some(playing) = self.playing.as_ref().filter(|_| self.is_playing()) else { return self.playhead };
        let (start, end) = playing.range(self.doc.duration());
        audio_preview::position().map_or(self.playhead, |position| (start + position).min(end))
    }

    /// The part that repeats, in seconds of the source.
    fn repeated(&self, start: f64, end: f64) -> (f64, f64) {
        let edit = self.doc.edit();
        let chosen = self.region.or_else(|| edit.loops.iter().position(|region| edit.play_loop.as_ref() == Some(&region.name)));
        let region = chosen.and_then(|index| edit.loops.get(index)).map(|region| (region.start, region.end));
        self.selection
            .or(region)
            .map(|(from, to)| (from.max(start), to.min(end)))
            .filter(|(from, to)| to - from > LEAST)
            .unwrap_or((start, end))
    }

    /// Plays the edited clip from `from` (seconds of the source).
    pub fn play(&mut self, from: Option<f64>, cx: &mut Context<Self>) {
        let Some(clip) = self.doc.clip.clone() else { return };
        let edit = self.doc.edit().clone();
        let (start, end) = edit.range(clip.sound.duration());
        let mut at = from.unwrap_or(self.playhead);
        if at < start || at >= end - LEAST {
            at = start;
        }
        let region = self.looping.then(|| self.repeated(start, end));
        if let Some((from, to)) = region
            && at >= to
        {
            at = from;
        }
        let sound = oxide_wave::render(&clip.sound, &edit);
        self.playhead = at;
        self.playing = Some(edit);
        audio_preview::play_samples(&self.doc.path, sound, at - start, region.map(|(from, to)| (from - start, to - start)));
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.playhead = self.playhead_now();
            audio_preview::stop();
        }
        cx.notify();
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.stop(cx);
        } else {
            self.play(None, cx);
        }
    }

    pub fn set_looping(&mut self, looping: bool, cx: &mut Context<Self>) {
        self.looping = looping;
        if self.is_playing() {
            let at = self.playhead_now();
            self.play(Some(at), cx);
        }
        cx.notify();
    }

    pub fn seek(&mut self, seconds: f64, cx: &mut Context<Self>) {
        self.playhead = seconds.clamp(0.0, self.doc.duration());
        if self.is_playing() {
            self.play(Some(self.playhead), cx);
        }
        cx.notify();
    }

    // ----- edits with a button or a key

    /// A marker at the cursor, on a zero crossing unless the sound is playing.
    pub(super) fn marker_here(&mut self, cx: &mut Context<Self>) {
        let here = self.playhead_now();
        let at = if self.is_playing() { here } else { self.snapped(here) };
        self.add_marker(at, None, cx);
    }

    pub fn add_marker(&mut self, at: f64, name: Option<&str>, cx: &mut Context<Self>) -> String {
        let name = self.doc.add_marker(at, name);
        self.marker = self.doc.edit().markers.iter().position(|marker| marker.name == name);
        self.region = None;
        self.changed(cx);
        name
    }

    /// A loop over `range`, else over the selection, else over all that plays.
    pub fn add_loop(&mut self, range: Option<(f64, f64)>, name: Option<&str>, cx: &mut Context<Self>) -> Option<String> {
        let (start, end) = range.or(self.selection).unwrap_or_else(|| self.doc.edit().range(self.doc.duration()));
        let name = self.doc.add_loop(start, end, name)?;
        self.region = self.doc.edit().loops.iter().position(|region| region.name == name);
        self.marker = None;
        self.changed(cx);
        Some(name)
    }

    pub fn trim_to_selection(&mut self, cx: &mut Context<Self>) {
        let Some((start, end)) = self.selection.take() else { return };
        self.change(|edit| (edit.trim_start, edit.trim_end) = (start, Some(end)), cx);
        cx.notify();
    }

    pub(super) fn remove_chosen(&mut self, cx: &mut Context<Self>) -> bool {
        match (self.marker.take(), self.region.take()) {
            (Some(index), _) => self.change(|edit| drop(edit.markers.remove(index)), cx),
            (None, Some(index)) => self.change(|edit| drop(edit.loops.remove(index)), cx),
            (None, None) => false,
        }
    }

    fn rename(edit: &mut WaveEdit, field: Field, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        match field {
            Field::MarkerName(index) => {
                let others = edit.markers.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, marker)| marker.name.as_str());
                let name = unique(Some(name), "Marker", others);
                if let Some(marker) = edit.markers.get_mut(index) {
                    marker.name = name;
                }
            }
            Field::LoopName(index) => {
                let others = edit.loops.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, region)| region.name.as_str());
                let name = unique(Some(name), "Loop", others);
                if let Some(region) = edit.loops.get_mut(index) {
                    if edit.play_loop.as_ref() == Some(&region.name) {
                        edit.play_loop = Some(name.clone());
                    }
                    region.name = name;
                }
            }
            _ => {}
        }
    }

    // ----- view

    pub fn set_span(&mut self, span: Span, cx: &mut Context<Self>) {
        self.span = Some(span.inside(self.doc.duration(), self.rate()));
        cx.notify();
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = Some(self.doc.edit().range(self.doc.duration()));
        cx.notify();
    }

    pub(super) fn select_none(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        cx.notify();
    }

    pub(super) fn zoom(&mut self, factor: f64, share: f64, cx: &mut Context<Self>) {
        if let Some(span) = self.span {
            self.set_span(span.zoomed(factor, share), cx);
        }
    }

    /// The selection, and the second time the whole clip.
    pub(super) fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection.map(|(start, end)| Span { start, end }.inside(self.doc.duration(), self.rate()));
        let span = selection.filter(|span| self.span != Some(*span)).unwrap_or(Span::whole(self.doc.duration()));
        self.set_span(span, cx);
    }

    // ----- mouse

    fn time_at(&self, x: Pixels) -> Option<f64> {
        let (bounds, span) = (self.canvas.get()?, self.span?);
        let share = f64::from((x - bounds.origin.x) / bounds.size.width.max(px(1.)));
        Some(span.at(share).clamp(0.0, self.doc.duration()))
    }

    /// The nearest zero crossing when snapping is on (never far in pixels),
    /// else the nearest frame.
    pub(super) fn snapped(&self, seconds: f64) -> f64 {
        let Some(clip) = &self.doc.clip else { return seconds };
        let frame = clip.sound.seconds_of(clip.sound.frame_at(seconds));
        let (Some(span), Some(bounds), true) = (self.span, self.canvas.get(), self.snap) else { return frame };
        let reach = 8.0 * span.length() / f64::from(f32::from(bounds.size.width).max(1.));
        clip.sound.nearest_zero(seconds, reach.min(0.01)).unwrap_or(frame)
    }

    pub(super) fn handle_at(&self, at: Point<Pixels>) -> Option<Handle> {
        let (bounds, span) = (self.canvas.get()?, self.span?);
        if !bounds.contains(&at) {
            return None;
        }
        let edit = self.doc.edit();
        let (start, end) = edit.range(self.doc.duration());
        let width = f64::from(f32::from(bounds.size.width));
        let x_of = |seconds: f64| (span.share(seconds) * width) as f32;
        let (x, y) = (f32::from(at.x - bounds.origin.x), f32::from(at.y - bounds.origin.y));
        let near = |seconds: f64| (x_of(seconds) - x).abs() <= GRAB;
        if y < view::RULER {
            // The flag is on the right of its time.
            return edit.markers.iter().rposition(|marker| (-GRAB..=GRAB + 6.).contains(&(x - x_of(marker.at)))).map(Handle::Marker);
        }
        if y < view::TOP {
            let edge = edit.loops.iter().enumerate().find_map(|(index, region)| {
                let end = near(region.end);
                (end || near(region.start)).then_some(Handle::LoopEdge { index, end })
            });
            let inside = || edit.loops.iter().rposition(|region| (x_of(region.start)..=x_of(region.end)).contains(&x)).map(Handle::Loop);
            return edge.or_else(inside);
        }
        // The fade handles are at the top of the waveform, the trim below.
        if y < view::TOP + 14. {
            for (seconds, out) in [(start + edit.fade_in.seconds, false), (end - edit.fade_out.seconds, true)] {
                if near(seconds) {
                    return Some(Handle::Fade { out });
                }
            }
        }
        if near(start) {
            return Some(Handle::Trim { end: false });
        }
        near(end).then_some(Handle::Trim { end: true })
    }

    pub(super) fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(time) = self.time_at(event.position.x) else { return };
        if event.button != MouseButton::Left {
            self.drag = Some(Drag::Pan { last: event.position });
            return;
        }
        if let Some(handle) = self.handle_at(event.position) {
            (self.marker, self.region) = match handle {
                Handle::Marker(index) => (Some(index), None),
                Handle::Loop(index) | Handle::LoopEdge { index, .. } => (None, Some(index)),
                Handle::Trim { .. } | Handle::Fade { .. } => (None, None),
            };
            let offset = if let Handle::Loop(index) = handle { time - self.doc.edit().loops[index].start } else { 0.0 };
            self.drag = Some(Drag::Handle { handle, start: event.position, moved: false, offset });
        } else if event.click_count >= 2 {
            self.drag = None;
            let on_ruler = self.canvas.get().is_some_and(|bounds| event.position.y < bounds.origin.y + px(view::RULER));
            if on_ruler {
                let at = self.snapped(time);
                self.add_marker(at, None, cx);
            } else {
                self.select_all(cx);
            }
        } else {
            (self.marker, self.region) = (None, None);
            self.drag = Some(Drag::Select { from: time, start: event.position, moved: false });
        }
        cx.notify();
    }

    pub(super) fn overview_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.drag = Some(Drag::Overview);
        self.overview_to(event.position.x, cx);
    }

    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else {
            let inside = self.canvas.get().is_some_and(|bounds| bounds.contains(&at));
            let hover = if inside { self.time_at(at.x) } else { None };
            if hover != self.hover {
                self.hover = hover;
                cx.notify();
            }
            return;
        };
        let still = |start: Point<Pixels>| f32::from(at.x - start.x).abs() < CLICK_SLOP;
        match drag {
            Drag::Pan { last } => {
                self.drag = Some(Drag::Pan { last: at });
                if let (Some(bounds), Some(span)) = (self.canvas.get(), self.span) {
                    let moved = f64::from((last.x - at.x) / bounds.size.width.max(px(1.)));
                    self.set_span(span.moved(moved * span.length()), cx);
                }
            }
            Drag::Overview => self.overview_to(at.x, cx),
            Drag::Select { from, start, moved } => {
                let Some(to) = self.time_at(at.x).filter(|_| moved || !still(start)) else { return };
                self.drag = Some(Drag::Select { from, start, moved: true });
                let (a, b) = (self.snapped(from), self.snapped(to));
                self.selection = Some((a.min(b), a.max(b))).filter(|(a, b)| b > a);
                cx.notify();
            }
            Drag::Handle { handle, start, moved, offset } => {
                let Some(time) = self.time_at(at.x).filter(|_| moved || !still(start)) else { return };
                if !moved {
                    self.doc.checkpoint();
                    self.drag = Some(Drag::Handle { handle, start, moved: true, offset });
                }
                self.move_handle(handle, self.snapped(time - offset));
                self.changed(cx);
            }
        }
    }

    fn move_handle(&mut self, handle: Handle, time: f64) {
        let duration = self.doc.duration();
        let (start, end) = self.doc.edit().range(duration);
        let length = end - start;
        let moved = match handle {
            Handle::Trim { end: false } => {
                self.doc.change_live(|edit| edit.trim_start = time.clamp(0.0, (end - LEAST).max(0.0)));
                handle
            }
            Handle::Trim { end: true } => {
                self.doc.change_live(|edit| edit.trim_end = Some(time.max(start + LEAST).min(duration)));
                handle
            }
            Handle::Fade { out: false } => {
                self.doc.change_live(|edit| edit.fade_in.seconds = (time - start).clamp(0.0, (length - edit.fade_out.seconds).max(0.0)));
                handle
            }
            Handle::Fade { out: true } => {
                self.doc.change_live(|edit| edit.fade_out.seconds = (end - time).clamp(0.0, (length - edit.fade_in.seconds).max(0.0)));
                handle
            }
            // Markers and loops stay in order of time: the index follows the one that moves.
            Handle::Marker(index) => {
                let Some(name) = self.doc.edit().markers.get(index).map(|marker| marker.name.clone()) else { return };
                self.doc.change_live(|edit| edit.markers[index].at = time);
                self.marker = self.doc.edit().markers.iter().position(|marker| marker.name == name);
                Handle::Marker(self.marker.unwrap_or(index))
            }
            Handle::Loop(index) | Handle::LoopEdge { index, .. } => {
                let Some(region) = self.doc.edit().loops.get(index).cloned() else { return };
                let (from, to) = match handle {
                    Handle::LoopEdge { end: false, .. } => (time.min(region.end - LEAST), region.end),
                    Handle::LoopEdge { .. } => (region.start, time.max(region.start + LEAST)),
                    _ => {
                        let length = region.end - region.start;
                        let from = time.clamp(0.0, (duration - length).max(0.0));
                        (from, from + length)
                    }
                };
                self.doc.change_live(|edit| (edit.loops[index].start, edit.loops[index].end) = (from, to));
                self.region = self.doc.edit().loops.iter().position(|other| other.name == region.name);
                let index = self.region.unwrap_or(index);
                if let Handle::LoopEdge { end, .. } = handle { Handle::LoopEdge { index, end } } else { Handle::Loop(index) }
            }
        };
        if let Some(Drag::Handle { handle, .. }) = &mut self.drag {
            *handle = moved;
        }
    }

    fn drag_end(&mut self, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(Drag::Handle { moved: true, .. }) => {
                self.doc.settle();
                self.changed(cx);
            }
            // A click puts the cursor.
            Some(Drag::Select { from, moved: false, .. }) => {
                self.selection = None;
                self.seek(from, cx);
            }
            Some(_) => cx.notify(),
            None => {}
        }
    }

    fn overview_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(bounds), Some(span)) = (self.overview.get(), self.span) else { return };
        let centre = f64::from((x - bounds.origin.x) / bounds.size.width.max(px(1.))) * self.doc.duration();
        self.set_span(span.moved(centre - (span.start + span.end) * 0.5), cx);
    }

    pub(super) fn wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(bounds), Some(span)) = (self.canvas.get(), self.span) else { return };
        let delta = event.delta.pixel_delta(window.line_height());
        let (sideways, lines) = (f64::from(f32::from(delta.x)) / 60.0, f64::from(f32::from(delta.y)) / 60.0);
        if event.modifiers.shift || sideways != 0.0 {
            let steps = if sideways != 0.0 { sideways } else { lines };
            self.set_span(span.moved(-steps * span.length() * 0.15), cx);
        } else {
            let share = f64::from((event.position.x - bounds.origin.x) / bounds.size.width.max(px(1.)));
            self.zoom(0.8f64.powf(lines), share.clamp(0.0, 1.0), cx);
        }
        cx.stop_propagation();
    }

    /// The mouse is followed in the whole window during a drag.
    pub(super) fn mouse_listeners(cx: &mut Context<Self>) -> AnyElement {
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
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.drag_end(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    pub(super) fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        // Not while a name or a number is being typed.
        if !self.focus.is_focused(window) || modifiers.control || modifiers.alt {
            return;
        }
        let (start, end) = self.doc.edit().range(self.doc.duration());
        let here = self.playhead_now();
        match event.keystroke.key.as_str() {
            "space" => self.toggle_play(cx),
            "m" => self.marker_here(cx),
            "l" => drop(self.add_loop(None, None, cx)),
            "t" => self.trim_to_selection(cx),
            "[" if here < end => drop(self.change(|edit| edit.trim_start = here, cx)),
            "]" if here > start => drop(self.change(|edit| edit.trim_end = Some(here), cx)),
            "home" => self.seek(start, cx),
            "end" => self.seek(end, cx),
            "escape" if self.selection.is_some() => self.select_none(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ----- export and reimport

    /// The edited clip as a WAV file.
    pub fn export_bytes(&self, options: ExportOptions) -> anyhow::Result<Vec<u8>> {
        let clip = self.doc.clip.as_ref().ok_or_else(|| anyhow::anyhow!("the clip is not loaded"))?;
        let sound = oxide_wave::render(&clip.sound, self.doc.edit());
        let metadata = if options.metadata {
            let cues = self.doc.cues();
            let name = project::file_name(&self.doc.path);
            let title = name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_owned();
            Metadata { title, markers: cues.markers, loops: cues.loops, play_loop: cues.play_loop }
        } else {
            Metadata::default()
        };
        let channels = options.channels.unwrap_or(if sound.mono { 1 } else { 2 });
        wav::write(&sound, channels, options.format, &metadata)
    }

    pub fn export_to(&self, file: &Path, options: ExportOptions, cx: &mut App) -> anyhow::Result<()> {
        let full = |file: &Path| std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        anyhow::ensure!(full(file) != full(&self.doc.file), "{}", tr("Choose another name: the original file stays as it is"));
        let bytes = self.export_bytes(options)?;
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(file, bytes)?;
        // Inside the Content it is a new asset.
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        ProjectState::global(cx).update(cx, |state, cx| {
            if state.current.as_ref().is_some_and(|open| file.starts_with(open.content_dir())) {
                state.import_all(trf("New {path}", &[("path", &name)]), cx);
            }
        });
        Ok(())
    }

    /// A free name next to the clip.
    pub fn export_name(&self) -> String {
        let folder = self.doc.file.parent().unwrap_or(Path::new("."));
        let stem = self.doc.file.file_stem().unwrap_or_default().to_string_lossy();
        crate::material::unique_name(folder, &format!("{stem}_edited"), "wav")
    }

    pub(super) fn ask_export(&mut self, cx: &mut Context<Self>) {
        let folder = self.doc.file.parent().unwrap_or(Path::new(".")).to_path_buf();
        let receiver = cx.prompt_for_new_path(&folder, Some(&self.export_name()));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(file))) = receiver.await else { return };
            let file = if file.extension().is_some() { file } else { file.with_extension("wav") };
            let _ = this.update(cx, |this, cx| match this.export_to(&file, this.export, cx) {
                Ok(()) => {
                    Toast::success(tr("Sound exported")).text(file.display().to_string()).show(cx);
                }
                Err(error) => {
                    Toast::error(tr("Cannot export the sound")).text(format!("{error:#}")).show(cx);
                }
            });
        })
        .detach();
    }

    /// Reads the file again; the edits stay.
    pub fn reimport(&mut self, cx: &mut Context<Self>) {
        let path = self.doc.path.clone();
        ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
        self.load(cx);
    }

    /// The same, with the new sound in place when it returns.
    pub fn reimport_now(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        self.set_clip(Arc::new(Clip::read(&self.doc.file)?), cx);
        self.reimport(cx);
        Ok(())
    }

    /// Another file takes the place of the clip; the edits stay.
    pub fn replace_source(&mut self, from: &Path, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let extension = |path: &Path| path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let (new, old) = (extension(from), extension(&self.doc.file));
        anyhow::ensure!(new == old, "{}", trf("Choose a .{extension} file, like the sound it replaces", &[("extension", &old)]));
        // A file that does not decode must not replace a good one.
        let clip = Clip::read(from)?;
        std::fs::copy(from, &self.doc.file)?;
        self.set_clip(Arc::new(clip), cx);
        self.reimport(cx);
        Ok(())
    }

    pub(super) fn ask_replace(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Reimport")) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(files))) = receiver.await else { return };
            let Some(file): Option<PathBuf> = files.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| match this.replace_source(&file, cx) {
                Ok(()) => {
                    Toast::success(tr("Sound replaced")).text(tr("The edits are still there")).show(cx);
                }
                Err(error) => {
                    Toast::error(tr("Cannot reimport the sound")).text(format!("{error:#}")).show(cx);
                }
            });
        })
        .detach();
    }
}

impl FieldHost for WaveformEditor {
    type Target = Field;

    fn fields(&mut self) -> &mut Fields<Field> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn begin_scrub(&mut self, _: &Field, _: &mut Context<Self>) {
        self.doc.checkpoint();
    }

    fn apply_field(&mut self, target: &Field, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let field = *target;
        let number = match edit {
            FieldEdit::Text(text) => {
                self.change(|edit| Self::rename(edit, field, &text), cx);
                return;
            }
            FieldEdit::Number(number) => number,
        };
        let seconds = if self.units == Units::Frames { number / f64::from(self.rate()) } else { number };
        let (start, end) = self.doc.edit().range(self.doc.duration());
        let set = move |edit: &mut WaveEdit| match field {
            Field::TrimStart if seconds < end => edit.trim_start = seconds,
            Field::TrimEnd if seconds > start => edit.trim_end = Some(seconds),
            Field::FadeIn => edit.fade_in.seconds = seconds.min((end - start - edit.fade_out.seconds).max(0.0)),
            Field::FadeOut => edit.fade_out.seconds = seconds.min((end - start - edit.fade_in.seconds).max(0.0)),
            Field::Target => edit.normalize.iter_mut().for_each(|normalize| normalize.target = number as f32),
            Field::MaxGain => edit.normalize.iter_mut().for_each(|normalize| normalize.max_gain = number as f32),
            Field::MarkerAt(index) => edit.markers.get_mut(index).into_iter().for_each(|marker| marker.at = seconds),
            Field::LoopStart(index) => edit.loops.get_mut(index).into_iter().filter(|region| seconds < region.end).for_each(|region| region.start = seconds),
            Field::LoopEnd(index) => edit.loops.get_mut(index).into_iter().filter(|region| seconds > region.start).for_each(|region| region.end = seconds),
            _ => {}
        };
        if live {
            self.doc.change_live(set);
        } else {
            // After a drag the value is already there: `change` adds no step,
            // and a drag back to where it started leaves none.
            self.doc.change(set);
            self.doc.settle();
        }
        self.changed(cx);
    }
}

impl Focusable for WaveformEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
