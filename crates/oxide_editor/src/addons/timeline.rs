//! The timeline of a panel of an add-on: segments in time, with a ruler and a playhead.
//!
//! A drag is the editor's from beginning to end: the segment follows the mouse at once, the
//! add-on hears of it as it goes and at the end, and *Escape* puts it back. The playhead is
//! a [`Clock`], shared with the preview of the same window.

use super::panel::{menu_item, menu_key};
use super::Spot;
use crate::context_menu::ContextMenu;
use crate::i18n::tr;
use crate::ui;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Global, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Render, ScrollEvent, SharedString, Subscription, Window, canvas, div, prelude::*, px, rgb,
};
use oxide_protocol::addon::view::{Segment, SegmentState, TimeUnit, Timeline};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const TRACK: f32 = 44.;
const RULER: f32 = 22.;
/// The part of a segment, on its right, that changes its length.
const EDGE: f32 = 7.;
/// Room after the last segment, where the button to add one is.
const TAIL: f32 = 48.;
const NAMES: f32 = 90.;
const HOLD: Duration = Duration::from_millis(1500);
/// Pixels before a press becomes a drag.
const THRESHOLD: f32 = 3.;

// ---- The clock -----------------------------------------------------------------

/// The time shown by the timelines and the previews of a window with the same `clock`.
pub struct Clock {
    time: f64,
    pub playing: bool,
    pub looping: bool,
    pub length: f64,
    since: Instant,
    /// Grows when a hand moves it: the preview goes there.
    pub moved: u64,
    /// A preview plays the clip, and says where it is.
    pub driven: bool,
}

#[derive(Default)]
struct Clocks(HashMap<(String, String, String), Entity<Clock>>);

impl Global for Clocks {}

impl Clock {
    /// The one with this name in the window of `spot`; `own` for an element without one.
    pub fn get(spot: &Spot, name: &str, own: &str, cx: &mut App) -> Entity<Self> {
        let window = spot.document.clone().unwrap_or_else(|| spot.panel.clone());
        let name = if name.is_empty() { format!("#{own}") } else { name.to_owned() };
        let key = (spot.addon.clone(), window, name);
        if let Some(clock) = cx.default_global::<Clocks>().0.get(&key) {
            return clock.clone();
        }
        let clock = cx.new(|_| Clock { time: 0., playing: false, looping: true, length: 0., since: Instant::now(), moved: 0, driven: false });
        cx.default_global::<Clocks>().0.insert(key, clock.clone());
        clock
    }

    pub fn now(&self) -> f64 {
        let time = self.time + if self.playing { self.since.elapsed().as_secs_f64() } else { 0. };
        place(time, self.length, self.looping)
    }

    /// From the preview: where the clip is.
    pub fn follow(&mut self, time: f64) {
        self.time = time;
        self.since = Instant::now();
    }

    pub fn seek(&mut self, time: f64) {
        self.time = time.clamp(0., self.length.max(0.));
        self.since = Instant::now();
        self.moved += 1;
    }

    pub fn play(&mut self, playing: bool) {
        // From the start, if it had arrived at the end.
        let now = self.now();
        self.time = if playing && !self.looping && now >= self.length { 0. } else { now };
        self.since = Instant::now();
        self.playing = playing;
        self.moved += 1;
    }

    /// Stops at the end when it does not loop. `true`: it is still going.
    fn go_on(&mut self) -> bool {
        if self.playing && !self.driven && !self.looping && self.time + self.since.elapsed().as_secs_f64() >= self.length {
            self.time = self.length;
            self.playing = false;
        }
        self.playing
    }
}

fn place(time: f64, length: f64, looping: bool) -> f64 {
    if length <= 0. {
        return 0.;
    }
    if looping { time.rem_euclid(length) } else { time.clamp(0., length) }
}

// ---- The view ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum What {
    Move,
    Resize,
    Marker,
    Playhead,
    /// The middle button moves the view.
    Pan,
}

struct Drag {
    what: What,
    id: String,
    from: Pixels,
    /// The start and the length before it.
    start: f64,
    length: f64,
    /// Now.
    at: f64,
    long: f64,
    index: Option<usize>,
    moved: bool,
}

pub struct TimelineView {
    spot: Spot,
    id: String,
    model: Timeline,
    /// The last one that came: during a drag the model stays the one of its beginning.
    latest: Timeline,
    clock: Entity<Clock>,
    focus: FocusHandle,
    /// Pixels per second; `None`: all of it is in view.
    zoom: Option<f32>,
    /// The second at the left edge.
    offset: f64,
    area: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    /// The end of the last drag, until the view of the add-on has it.
    held: Option<(Timeline, Instant)>,
    menu: Option<ContextMenu>,
    selected: Vec<String>,
    _clock: Subscription,
}

impl TimelineView {
    pub fn new(spot: Spot, id: String, cx: &mut Context<Self>) -> Self {
        let clock = Clock::get(&spot, "", &id, cx);
        let observe = cx.observe(&clock, |_, _, cx| cx.notify());
        Self {
            spot,
            id,
            model: Timeline::default(),
            latest: Timeline::default(),
            clock,
            focus: cx.focus_handle(),
            zoom: None,
            offset: 0.,
            area: Rc::default(),
            drag: None,
            held: None,
            menu: None,
            selected: Vec::new(),
            _clock: observe,
        }
    }

    /// The view has this timeline now.
    pub fn show(&mut self, timeline: &Timeline, cx: &mut Context<Self>) {
        let new = self.latest != *timeline;
        if new {
            self.latest = timeline.clone();
        }
        let dragging = self.drag.as_ref().is_some_and(|drag| drag.moved && !matches!(drag.what, What::Playhead | What::Pan));
        let held = !new && self.held.as_ref().is_some_and(|(_, since)| since.elapsed() < HOLD);
        if dragging || held || self.model == *timeline {
            return;
        }
        if self.model.clock != timeline.clock {
            self.clock = Clock::get(&self.spot, &timeline.clock, &self.id, cx);
            self._clock = cx.observe(&self.clock, |_, _, cx| cx.notify());
        }
        if self.model.selected != timeline.selected {
            self.selected.clone_from(&timeline.selected);
        }
        self.model = timeline.clone();
        // What was dragged is in it, or was refused: either way this is how it is.
        self.held = None;
        let length = timeline.end();
        self.clock.update(cx, |clock, _| clock.length = length);
        cx.notify();
    }

    fn tell(&self, event: &'static str, value: Value, done: bool, cx: &mut Context<Self>) {
        let (spot, id) = (self.spot.clone(), self.id.clone());
        cx.defer(move |cx| super::event(&spot, &id, event, value, done, cx));
    }

    /// What is drawn: the model, with the drag that is going on.
    fn shown(&self) -> Timeline {
        let mut timeline = match &self.held {
            Some((held, since)) if since.elapsed() < HOLD => held.clone(),
            _ => self.model.clone(),
        };
        if let Some(drag) = self.drag.as_ref().filter(|drag| drag.moved) {
            apply(&mut timeline, drag);
        }
        timeline
    }

    fn names(&self) -> f32 {
        if self.model.tracks.iter().any(|track| !track.label.is_empty()) { NAMES } else { 0. }
    }

    fn scale(&self) -> f32 {
        let width = f32::from(self.area.get().size.width);
        let whole = ((width - TAIL) / (self.model.end().max(1.) as f32)).clamp(4., 400.);
        self.zoom.unwrap_or(whole)
    }

    fn time_at(&self, x: Pixels) -> f64 {
        self.offset + f64::from(f32::from(x - self.area.get().left()) / self.scale())
    }

    fn press(&mut self, what: What, id: &str, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.stop_propagation();
        let (start, length) = match what {
            What::Move | What::Resize => self.model.segment(id).map_or((0., 0.), |segment| (segment.start, segment.length)),
            What::Marker => (self.model.markers.iter().find(|marker| marker.id == id).map_or(0., |marker| marker.at), 0.),
            What::Playhead => (0., 0.),
            What::Pan => (self.offset, 0.),
        };
        let playhead = what == What::Playhead;
        self.drag = Some(Drag { what, id: id.to_owned(), from: event.position.x, start, length, at: start, long: length, index: None, moved: playhead });
        if playhead {
            self.seek(event.position.x, false, cx);
        }
        cx.notify();
    }

    fn select(&mut self, id: &str, add: bool, cx: &mut Context<Self>) {
        let chosen = match (add, self.selected.iter().position(|other| other == id)) {
            (true, Some(index)) => {
                let mut chosen = self.selected.clone();
                chosen.remove(index);
                chosen
            }
            (true, None) => self.selected.iter().cloned().chain([id.to_owned()]).collect(),
            (false, _) => vec![id.to_owned()],
        };
        if chosen != self.selected {
            self.selected.clone_from(&chosen);
            self.tell("select", json!(chosen), true, cx);
        }
    }

    fn seek(&mut self, x: Pixels, done: bool, cx: &mut Context<Self>) {
        let time = self.time_at(x).clamp(0., self.model.end());
        self.clock.update(cx, |clock, cx| {
            clock.seek(time);
            cx.notify();
        });
        if self.model.clock.is_empty() {
            self.tell("seek", json!(time), done, cx);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let scale = f64::from(self.scale());
        let time = self.time_at(event.position.x);
        let Some(drag) = &mut self.drag else { return };
        let dx = f32::from(event.position.x - drag.from);
        if !drag.moved && dx.abs() < THRESHOLD {
            return;
        }
        drag.moved = true;
        let by = f64::from(dx) / scale;
        match drag.what {
            What::Playhead => return self.seek(event.position.x, false, cx),
            What::Pan => {
                self.offset = (drag.start - by).max(0.);
                self.zoom = Some(scale as f32);
                return cx.notify();
            }
            What::Marker => drag.at = (drag.start + by).max(0.),
            What::Resize => {
                if let Some(segment) = self.model.segment(&drag.id) {
                    drag.long = fit(drag.length + by, segment);
                }
            }
            What::Move => {
                if self.model.sequence {
                    let order: Vec<(f64, f64)> = sequence(&self.model).iter().map(|segment| (segment.start, segment.length)).collect();
                    drag.index = Some(insert_at(&order, time));
                    drag.at = (drag.start + by).max(0.);
                } else {
                    let snap = self.model.segment(&drag.id).and_then(|segment| segment.snap);
                    drag.at = snapped((drag.start + by).max(0.), snap);
                }
            }
        }
        self.tell_drag(false, cx);
        cx.notify();
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        if drag.moved && !matches!(drag.what, What::Playhead | What::Pan) {
            self.tell_drag(true, cx);
            self.held = Some((self.shown(), Instant::now()));
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOLD).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        self.drag = None;
        cx.notify();
    }

    fn tell_drag(&mut self, done: bool, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let (event, value) = match drag.what {
            What::Resize => ("resize", json!({ "segment": drag.id, "start": drag.at, "length": drag.long })),
            What::Move => {
                let track = self.model.tracks.iter().find(|track| track.segments.iter().any(|segment| segment.id == drag.id)).map(|track| track.id.clone());
                let mut value = json!({ "segment": drag.id, "start": drag.at, "track": track });
                if self.model.sequence {
                    let from = sequence(&self.model).iter().position(|segment| segment.id == drag.id).unwrap_or(0);
                    let index = place_of(from, drag.index.unwrap_or(from));
                    if done && index == from {
                        return;
                    }
                    value["index"] = json!(index);
                }
                ("move", value)
            }
            What::Marker => ("marker", json!({ "marker": drag.id, "at": drag.at })),
            What::Playhead | What::Pan => return,
        };
        self.tell(event, value, done, cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        cx.stop_propagation();
        if event.modifiers.shift || dx.abs() > dy.abs() {
            let by = if dx.abs() > dy.abs() { dx } else { dy };
            self.offset = (self.offset - f64::from(by / self.scale())).max(0.);
            self.zoom = Some(self.scale());
        } else {
            // The second under the mouse stays there.
            let under = self.time_at(event.position.x);
            let zoom = (self.scale() * (1. + dy * 0.0025)).clamp(4., 800.);
            self.zoom = Some(zoom);
            self.offset = (under - f64::from(f32::from(event.position.x - self.area.get().left()) / zoom)).max(0.);
        }
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if self.drag.as_ref().is_some_and(|drag| drag.moved) => {
                // Back as it was, also for who was told of it on the way.
                if let Some(drag) = &mut self.drag {
                    (drag.at, drag.long, drag.index) = (drag.start, drag.length, None);
                }
                self.tell_drag(true, cx);
                self.drag = None;
                cx.notify();
            }
            "space" => self.toggle_play(cx),
            "home" => self.clock.update(cx, |clock, cx| {
                clock.seek(0.);
                cx.notify();
            }),
            _ => {
                let Some(item) = menu_key(&self.model.menu, event).filter(|_| !self.selected.is_empty()) else { return };
                self.tell("menu", json!({ "segments": self.selected, "item": item }), true, cx);
            }
        }
        cx.stop_propagation();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.clock.update(cx, |clock, cx| {
            let playing = clock.playing;
            clock.play(!playing);
            cx.notify();
        });
    }

    fn open_menu(&mut self, id: &str, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.focus.focus(window, cx);
        if !self.selected.iter().any(|other| other == id) {
            self.select(id, false, cx);
        }
        if self.model.menu.is_empty() {
            return;
        }
        let (host, menu, addon) = (cx.entity(), self.model.menu.clone(), self.spot.addon.clone());
        self.menu = Some(ContextMenu::open(event.position, |this: &mut Self| &mut this.menu, window, cx, move |mut popup, _, _| {
            for item in &menu {
                let (host, picked) = (host.clone(), item.id.clone());
                popup = popup.item(menu_item(&addon, item).on_click(move |_, _, cx| {
                    host.update(cx, |this, cx| this.tell("menu", json!({ "segments": this.selected, "item": picked }), true, cx));
                }));
            }
            popup
        }));
        cx.notify();
    }

    // ---- Drawing -------------------------------------------------------------------

    fn bar(&self, time: f64, cx: &mut Context<Self>) -> AnyElement {
        let clock = self.clock.read(cx);
        let (playing, looping, length) = (clock.playing, clock.looping, clock.length);
        let label = match self.model.unit {
            TimeUnit::Seconds => format!("{time:.2} / {length:.2} s"),
            TimeUnit::Frames => format!("{:.0} / {:.0}", time * self.model.fps, length * self.model.fps),
        };
        let zoomed = self.zoom.is_some();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(28.))
            .bg(rgb(ui::HEADER_BG))
            .child(ui::icon_button("timeline-play", if playing { "pause" } else { "play" }, None, playing, cx.listener(|this, _, _, cx| this.toggle_play(cx))).tooltip(ui::tooltip(tr("Play or pause (Space)"))))
            .child(ui::tool_button("timeline-loop", tr("Loop"), looping, cx.listener(|this, _, _, cx| {
                this.clock.update(cx, |clock, cx| {
                    let (now, looping) = (clock.now(), clock.looping);
                    clock.looping = !looping;
                    clock.follow(now);
                    clock.moved += 1;
                    cx.notify();
                });
            })))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(label))
            .child(div().flex_1())
            .when(zoomed, |this| {
                this.child(ui::tool_button("timeline-fit", tr("Fit"), false, cx.listener(|this, _, _, cx| {
                    this.zoom = None;
                    this.offset = 0.;
                    cx.notify();
                })).tooltip(ui::tooltip(tr("Shows the whole timeline"))))
            })
            .into_any_element()
    }

    fn segment(&self, segment: &Segment, cx: &mut Context<Self>) -> AnyElement {
        let scale = f64::from(self.scale());
        let x = |time: f64| px(((time - self.offset) * scale) as f32);
        let color = oxide_protocol::addon::color(&segment.color).unwrap_or(0x4a78b8);
        let on = self.selected.contains(&segment.id);
        let width = ((segment.length * scale) as f32 - 1.).max(3.);
        let (move_id, select_id, menu_id, open_id, resize_id) = (segment.id.clone(), segment.id.clone(), segment.id.clone(), segment.id.clone(), segment.id.clone());
        let fixed = segment.fixed;
        let resizable = segment.min.is_some() || segment.max.is_some();
        let ground = match segment.state {
            SegmentState::Normal | SegmentState::Stale => ui::with_alpha(color, if on { 0.85 } else { 0.6 }),
            SegmentState::Empty => ui::with_alpha(color, 0.12),
            SegmentState::Busy => ui::with_alpha(color, 0.35),
        };
        let edge = match segment.state {
            _ if on => 0xffffff,
            SegmentState::Stale => 0xf0cf8a,
            SegmentState::Empty => 0x8a8d95,
            _ => color,
        };
        let overlap = (segment.overlap > 0.).then(|| {
            // Where it is made together with the one before.
            div().absolute().left_0().top_0().bottom_0().w(px((segment.overlap * scale) as f32)).bg(ui::with_alpha(0xffffff, 0.16)).border_r_1().border_color(ui::with_alpha(0xffffff, 0.3))
        });
        let handle = resizable.then(|| {
            div()
                .id(SharedString::from(format!("edge-{}", segment.id)))
                .absolute()
                .right_0()
                .top_0()
                .bottom_0()
                .w(px(EDGE.min(width / 2.)))
                .cursor(CursorStyle::ResizeLeftRight)
                .hover(|this| this.bg(ui::with_alpha(0xffffff, 0.3)))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event, window, cx| this.press(What::Resize, &resize_id, event, window, cx)))
        });
        let body = div()
            .id(SharedString::from(format!("segment-{}", segment.id)))
            .absolute()
            .left(x(segment.start))
            .top(px(3.))
            .h(px(TRACK - 6.))
            .w(px(width))
            .rounded(px(4.))
            .overflow_hidden()
            .bg(ground)
            .border_1()
            .when(on || segment.state == SegmentState::Stale, |this| this.border_2())
            .when(segment.state == SegmentState::Empty, |this| this.border_dashed())
            .border_color(rgb(edge))
            .children(overlap)
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(px(6.))
                    .text_xs()
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(SharedString::from(segment.label.clone())))
                    .when(segment.state == SegmentState::Busy, |this| this.child("…"))
                    .when(!segment.badge.is_empty(), |this| {
                        this.child(div().flex_none().px_1().rounded(px(6.)).bg(ui::with_alpha(0x000000, 0.35)).child(SharedString::from(segment.badge.clone())))
                    }),
            )
            .children(handle)
            .cursor(if fixed { CursorStyle::PointingHand } else { CursorStyle::OpenHand })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.select(&select_id, event.modifiers.control, cx);
                    if fixed {
                        this.focus.focus(window, cx);
                        cx.stop_propagation();
                    } else {
                        this.press(What::Move, &move_id, event, window, cx);
                    }
                }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event, window, cx| this.open_menu(&menu_id, event, window, cx)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.tell("open", json!(open_id), true, cx);
                }
            }));
        if segment.tooltip.is_empty() { body.into_any_element() } else { body.tooltip(ui::tooltip(segment.tooltip.clone())).into_any_element() }
    }

    fn ruler(&self, cx: &mut Context<Self>) -> AnyElement {
        let scale = f64::from(self.scale());
        let width = f64::from(f32::from(self.area.get().size.width));
        let unit = match self.model.unit {
            TimeUnit::Seconds => 1.,
            TimeUnit::Frames => 1. / self.model.fps,
        };
        let step = ruler_step(scale * unit) * unit;
        let first = (self.offset / step).floor() as i64;
        let last = ((self.offset + width / scale) / step).ceil() as i64;
        let marks = (first..=last.min(first + 400)).map(|mark| {
            let time = mark as f64 * step;
            let label = match self.model.unit {
                TimeUnit::Seconds if step < 1. => format!("{time:.*}", if step < 0.1 { 2 } else { 1 }),
                TimeUnit::Seconds => format!("{time:.0}"),
                TimeUnit::Frames => format!("{:.0}", time / unit),
            };
            div()
                .absolute()
                .left(px(((time - self.offset) * scale) as f32))
                .top_0()
                .h_full()
                .pl(px(3.))
                .border_l_1()
                .border_color(rgb(0x4a4d55))
                .text_size(px(10.))
                .text_color(rgb(ui::TEXT_DIM))
                .child(label)
        });
        let marks: Vec<_> = marks.collect();
        let shown = self.shown();
        let markers = shown.markers.iter().map(|marker| {
            let id = marker.id.clone();
            let color = oxide_protocol::addon::color(&marker.color).unwrap_or(0xe0b040);
            let made = div()
                .id(SharedString::from(format!("marker-{}", marker.id)))
                .absolute()
                .left(px(((marker.at - self.offset) * scale) as f32 - 4.))
                .bottom_0()
                .w(px(8.))
                .h(px(10.))
                .rounded_t(px(4.))
                .bg(rgb(color))
                .tooltip(ui::tooltip(marker.label.clone()));
            if marker.fixed {
                made.into_any_element()
            } else {
                made.cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, event, window, cx| this.press(What::Marker, &id, event, window, cx)))
                    .into_any_element()
            }
        });
        let markers: Vec<_> = markers.collect();
        div()
            .id("timeline-ruler")
            .relative()
            .h(px(RULER))
            .w_full()
            .overflow_hidden()
            .bg(rgb(0x202226))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .children(marks)
            .children(markers)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event, window, cx| this.press(What::Playhead, "", event, window, cx)))
            .into_any_element()
    }
}

/// The segments of a sequence in their order.
fn sequence(timeline: &Timeline) -> Vec<&Segment> {
    let mut all: Vec<&Segment> = timeline.tracks.iter().flat_map(|track| &track.segments).collect();
    all.sort_by(|a, b| a.start.total_cmp(&b.start));
    all
}

fn snapped(time: f64, snap: Option<f64>) -> f64 {
    snap.filter(|snap| *snap > 0.).map_or(time, |snap| (time / snap).round() * snap)
}

/// A length that the segment can take.
fn fit(length: f64, segment: &Segment) -> f64 {
    let length = snapped(length, segment.snap);
    let length = segment.min.map_or(length, |min| length.max(min));
    let length = segment.max.map_or(length, |max| length.min(max)).max(0.01);
    // No trailing digits in the documents.
    (length * 1e4).round() / 1e4
}

/// Between which segments of a sequence `time` falls: 0 before the first.
fn insert_at(order: &[(f64, f64)], time: f64) -> usize {
    order.iter().filter(|(start, length)| time > start + length / 2.).count()
}

/// The place in the order that a segment takes, from the gap it is dropped in.
fn place_of(from: usize, gap: usize) -> usize {
    if gap > from { gap - 1 } else { gap }
}

/// Every how many units there is a number on the ruler, if one takes `pixels`.
fn ruler_step(pixels: f64) -> f64 {
    const ROOM: f64 = 46.;
    let mut step = 0.01;
    loop {
        for times in [1., 2., 5.] {
            if step * times * pixels >= ROOM {
                return step * times;
            }
        }
        step *= 10.;
        if step > 1e7 {
            return step;
        }
    }
}

/// The timeline with the drag applied: in a sequence those after it follow.
fn apply(timeline: &mut Timeline, drag: &Drag) {
    let by = drag.long - drag.length;
    let sequence = timeline.sequence;
    for segment in timeline.tracks.iter_mut().flat_map(|track| &mut track.segments) {
        if segment.id == drag.id {
            match drag.what {
                What::Move => segment.start = drag.at,
                What::Resize => segment.length = drag.long,
                _ => {}
            }
        } else if sequence && drag.what == What::Resize && segment.start > drag.start {
            segment.start += by;
        }
    }
    if drag.what == What::Marker {
        for marker in timeline.markers.iter_mut().filter(|marker| marker.id == drag.id) {
            marker.at = drag.at;
        }
    }
}

impl Render for TimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let going = self.clock.update(cx, |clock, _| clock.go_on());
        let time = self.clock.read(cx).now();
        if going {
            window.request_animation_frame();
        }
        let shown = self.shown();
        let scale = f64::from(self.scale());
        let x = |time: f64| px(((time - self.offset) * scale) as f32);
        let names = self.names();
        // The place where a segment of a sequence would go.
        let gap = self.drag.as_ref().filter(|drag| drag.moved && drag.what == What::Move).and_then(|drag| drag.index).map(|index| {
            let order = sequence(&self.model);
            let at = order.get(index).map_or(self.model.end(), |segment| segment.start);
            div().absolute().left(x(at) - px(2.)).top_0().h_full().w(px(3.)).bg(rgb(ui::ACCENT))
        });
        let dragged = self.drag.as_ref().filter(|drag| drag.moved && drag.what == What::Move).map(|drag| drag.id.clone());
        let mut tracks = div().flex().flex_col().w_full();
        for track in &shown.tracks {
            // The one that moves is above the others.
            let (over, under): (Vec<_>, Vec<_>) = track.segments.iter().partition(|segment| Some(&segment.id) == dragged.as_ref());
            let segments: Vec<_> = under.into_iter().chain(over).map(|segment| self.segment(segment, cx)).collect();
            tracks = tracks.child(div().relative().h(px(TRACK)).w_full().border_b_1().border_color(rgb(0x2a2c30)).children(segments));
        }
        let add = self.model.add.then(|| {
            let last = sequence(&self.model).last().map(|segment| segment.id.clone());
            div()
                .absolute()
                .left(x(shown.end()) + px(8.))
                .top(px(RULER + 9.))
                .child(ui::tool_button("timeline-add", "+", false, cx.listener(move |this, _, _, cx| this.tell("add", json!({ "after": last }), true, cx))).px(px(9.)).py(px(4.)).tooltip(ui::tooltip(tr("Adds a segment at the end"))))
        });
        let playhead = (time >= self.offset).then(|| {
            div()
                .absolute()
                .left(x(time) - px(1.))
                .top_0()
                .h_full()
                .w(px(2.))
                .bg(rgb(0xffffff))
                .child(div().absolute().top_0().left(px(-4.)).w(px(10.)).h(px(9.)).rounded_b(px(5.)).bg(rgb(0xffffff)))
        });
        let area = self.area.clone();
        let host = cx.entity().downgrade();
        let watch = canvas(
            move |bounds, window, _| {
                if area.get() != bounds {
                    area.set(bounds);
                    window.refresh();
                }
            },
            move |_, _, window, _| {
                // The drag goes on also outside of the timeline.
                let moved = host.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| if this.drag.is_some() { this.mouse_move(event, cx) });
                    }
                });
                let released = host.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.mouse_up(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();
        let body = div()
            .id("timeline-body")
            .relative()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .child(watch)
            .child(self.ruler(cx))
            .child(tracks)
            .children(gap)
            .children(add)
            .children(playhead)
            .on_scroll(cx.listener(Self::scroll))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, event, window, cx| this.press(What::Pan, "", event, window, cx)));
        let labels = (names > 0.).then(|| {
            div()
                .w(px(names))
                .flex_none()
                .border_r_1()
                .border_color(rgb(ui::BORDER))
                .child(div().h(px(RULER)).bg(rgb(0x202226)))
                .children(self.model.tracks.iter().map(|track| div().h(px(TRACK)).flex().items_center().px_2().text_xs().child(SharedString::from(track.label.clone()))))
        });
        div()
            .track_focus(&self.focus)
            .key_context("AddonTimeline")
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .w_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1a1c1f))
            .child(self.bar(time, cx))
            .child(div().flex().w_full().children(labels).child(body))
            .children(self.menu.as_ref().map(ContextMenu::render))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline() -> Timeline {
        let segment = |id: &str, start: f64, length: f64| json!({ "id": id, "start": start, "length": length, "min": 1, "max": 10, "snap": 0.1 });
        serde_json::from_value(json!({ "id": "t", "sequence": true, "tracks": [{ "id": "main", "segments": [segment("a", 0., 5.), segment("b", 5., 3.), segment("c", 8., 2.)] }] })).unwrap()
    }

    fn drag(what: What, id: &str, start: f64, length: f64) -> Drag {
        Drag { what, id: id.into(), from: px(0.), start, length, at: start, long: length, index: None, moved: true }
    }

    #[test]
    fn a_longer_segment_pushes_those_after_it() {
        let mut shown = timeline();
        apply(&mut shown, &Drag { long: 4., ..drag(What::Resize, "b", 5., 3.) });
        let starts: Vec<f64> = shown.tracks[0].segments.iter().map(|segment| segment.start).collect();
        assert_eq!(starts, [0., 5., 9.]);
        assert_eq!(shown.end(), 11.);
    }

    #[test]
    fn a_length_stays_in_its_limits() {
        let timeline = timeline();
        let segment = timeline.segment("a").unwrap();
        assert_eq!([fit(4.23, segment), fit(0.2, segment), fit(30., segment)], [4.2, 1., 10.]);
    }

    #[test]
    fn a_segment_goes_where_it_is_dropped() {
        let order = [(0., 5.), (5., 3.), (8., 2.)];
        assert_eq!([insert_at(&order, 1.), insert_at(&order, 3.), insert_at(&order, 9.5)], [0, 1, 3]);
        // From the first place: before itself, after itself, at the end.
        assert_eq!([place_of(0, 0), place_of(0, 1), place_of(0, 3)], [0, 0, 2]);
        assert_eq!([place_of(2, 0), place_of(2, 2), place_of(2, 3)], [0, 2, 2]);
    }

    #[test]
    fn the_ruler_has_room_for_its_numbers() {
        assert_eq!([ruler_step(100.), ruler_step(30.), ruler_step(4.), ruler_step(800.)], [0.5, 2., 20., 0.1]);
    }

    #[test]
    fn the_clock_loops_or_stops() {
        assert!((place(12.5, 10., true) - 2.5).abs() < 1e-9);
        assert_eq!([place(12.5, 10., false), place(3., 0., true)], [10., 0.]);
        let mut clock = Clock { time: 10., playing: false, looping: false, length: 10., since: Instant::now(), moved: 0, driven: false };
        clock.play(true);
        assert!(clock.now() < 1., "at the end, Play starts again");
    }
}
