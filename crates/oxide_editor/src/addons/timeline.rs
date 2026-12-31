//! The timeline of a panel of an add-on: segments in time, with a ruler and a playhead.
//!
//! A drag is the editor's from beginning to end: the segment follows the mouse at once, the
//! add-on hears of it as it goes and at the end, and *Escape* puts it back. The playhead is
//! a [`Clock`], shared with the preview of the same window.

use super::panel::{menu_item, menu_key, on_edit_keys};
use super::Spot;
use crate::context_menu::ContextMenu;
use crate::i18n::tr;
use crate::ui;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, Global, KeyDownEvent, Keystroke, MouseButton,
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
    /// The timeline that was drawn when it began: it goes on from there, whatever comes in the
    /// meantime.
    base: Timeline,
}

impl Drag {
    /// It changes the timeline, not only how it is seen.
    fn changes(&self) -> bool {
        self.moved && !matches!(self.what, What::Playhead | What::Pan)
    }

    /// For a segment that moves in a sequence: its place in the order, and the one where it goes.
    fn places(&self) -> Option<(usize, usize)> {
        if self.what != What::Move || !self.base.sequence {
            return None;
        }
        let from = sequence(&self.base).iter().position(|segment| segment.id == self.id)?;
        Some((from, self.index.map_or(from, |gap| place_of(from, gap))))
    }
}

/// What the add-on is told: the event and its value.
type News = Option<(&'static str, Value)>;

/// The timeline of the add-on with what the hand does to it.
#[derive(Default)]
struct Sheet {
    model: Timeline,
    /// The last one that came: during a drag the model stays the one of its beginning.
    latest: Timeline,
    drag: Option<Drag>,
    /// The end of the last drag, until the view of the add-on has it.
    held: Option<(Timeline, Instant)>,
}

impl Sheet {
    /// The view has this timeline now. If it takes the place of the one that was drawn, that
    /// one is given back.
    fn follow(&mut self, timeline: &Timeline) -> Option<Timeline> {
        let new = self.latest != *timeline;
        if new {
            self.latest = timeline.clone();
        }
        if self.drag.as_ref().is_some_and(Drag::changes) {
            return None;
        }
        if new {
            // The add-on has the last word, also when it is how it was before the drag: an Undo.
            self.held = None;
        }
        if self.held().is_some() || self.model == *timeline {
            return None;
        }
        Some(std::mem::replace(&mut self.model, timeline.clone()))
    }

    fn held(&self) -> Option<&Timeline> {
        self.held.as_ref().filter(|(_, since)| since.elapsed() < HOLD).map(|(held, _)| held)
    }

    /// With nothing in the hand.
    fn rest(&self) -> &Timeline {
        self.held().unwrap_or(&self.model)
    }

    /// What is drawn: with the drag that is going on.
    fn shown(&self) -> Timeline {
        match self.drag.as_ref().filter(|drag| drag.changes()) {
            Some(drag) => {
                let mut timeline = drag.base.clone();
                apply(&mut timeline, drag);
                timeline
            }
            None => self.rest().clone(),
        }
    }

    /// `at` is where a playhead or the view is: the others know their place.
    fn press(&mut self, what: What, id: &str, from: Pixels, at: f64) {
        let base = self.rest().clone();
        let (start, length) = match what {
            What::Move | What::Resize => base.segment(id).map_or((0., 0.), |segment| (segment.start, segment.length)),
            What::Marker => (base.markers.iter().find(|marker| marker.id == id).map_or(0., |marker| marker.at), 0.),
            What::Playhead | What::Pan => (at, 0.),
        };
        let moved = what == What::Playhead;
        self.drag = Some(Drag { what, id: id.to_owned(), from, start, length, at: start, long: length, index: None, moved, base });
    }

    /// The hand is `by` seconds from where it pressed, over `time`.
    fn drag_to(&mut self, by: f64, time: f64) {
        let Some(drag) = &mut self.drag else { return };
        drag.moved = true;
        match drag.what {
            What::Pan => {}
            What::Playhead => drag.at = time,
            What::Marker => drag.at = (drag.start + by).max(0.),
            What::Resize => {
                if let Some(segment) = drag.base.segment(&drag.id) {
                    drag.long = fit(drag.length + by, segment);
                }
            }
            What::Move if drag.base.sequence => {
                let order: Vec<(f64, f64)> = sequence(&drag.base).iter().map(|segment| (segment.start, segment.length)).collect();
                drag.index = Some(insert_at(&order, time));
                drag.at = (drag.start + by).max(0.);
            }
            What::Move => {
                let snap = drag.base.segment(&drag.id).and_then(|segment| segment.snap);
                drag.at = snapped((drag.start + by).max(0.), snap);
            }
        }
    }

    /// The end of the drag; with `back`, as it was before. The add-on is told of it also when
    /// nothing changed in the end: it may have followed what it was told on the way.
    fn release(&mut self, back: bool) -> News {
        let drag = self.drag.as_mut()?;
        if back {
            (drag.at, drag.long, drag.index) = (drag.start, drag.length, None);
        }
        let news = self.news();
        if let Some(drag) = self.drag.as_ref().filter(|drag| drag.changes()) {
            let end = match drag.places() {
                Some((from, to)) => {
                    let mut timeline = drag.base.clone();
                    reorder(&mut timeline, from, to);
                    timeline
                }
                None => self.shown(),
            };
            self.held = Some((end, Instant::now()));
        }
        self.drag = None;
        news
    }

    /// Where the drag is.
    fn news(&self) -> News {
        let drag = self.drag.as_ref().filter(|drag| drag.moved)?;
        Some(match drag.what {
            What::Resize => ("resize", json!({ "segment": drag.id, "start": drag.at, "length": drag.long })),
            What::Move => {
                let track = drag.base.tracks.iter().find(|track| track.segments.iter().any(|segment| segment.id == drag.id)).map(|track| track.id.clone());
                let mut value = json!({ "segment": drag.id, "start": drag.at, "track": track });
                if let Some((_, to)) = drag.places() {
                    value["index"] = json!(to);
                }
                ("move", value)
            }
            What::Marker => ("marker", json!({ "marker": drag.id, "at": drag.at })),
            // With a clock the editor plays by itself.
            What::Playhead if drag.base.clock.is_empty() => ("seek", json!(drag.at)),
            What::Playhead | What::Pan => return None,
        })
    }
}

pub struct TimelineView {
    spot: Spot,
    id: String,
    sheet: Sheet,
    clock: Entity<Clock>,
    focus: FocusHandle,
    /// Pixels per second; `None`: all of it is in view.
    zoom: Option<f32>,
    /// The second at the left edge.
    offset: f64,
    area: Rc<Cell<Bounds<Pixels>>>,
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
            sheet: Sheet::default(),
            clock,
            focus: cx.focus_handle(),
            zoom: None,
            offset: 0.,
            area: Rc::default(),
            menu: None,
            selected: Vec::new(),
            _clock: observe,
        }
    }

    /// The view has this timeline now.
    pub fn show(&mut self, timeline: &Timeline, cx: &mut Context<Self>) {
        let Some(before) = self.sheet.follow(timeline) else { return };
        if before.clock != timeline.clock {
            self.clock = Clock::get(&self.spot, &timeline.clock, &self.id, cx);
            self._clock = cx.observe(&self.clock, |_, _, cx| cx.notify());
        }
        if before.selected != timeline.selected {
            self.selected.clone_from(&timeline.selected);
        }
        let length = timeline.end();
        self.clock.update(cx, |clock, _| clock.length = length);
        cx.notify();
    }

    fn tell(&self, event: &'static str, value: Value, done: bool, cx: &mut Context<Self>) {
        let (spot, id) = (self.spot.clone(), self.id.clone());
        cx.defer(move |cx| super::event(&spot, &id, event, value, done, cx));
    }

    fn names(&self) -> f32 {
        if self.sheet.model.tracks.iter().any(|track| !track.label.is_empty()) { NAMES } else { 0. }
    }

    fn scale(&self) -> f32 {
        let width = f32::from(self.area.get().size.width);
        let whole = ((width - TAIL) / (self.sheet.model.end().max(1.) as f32)).clamp(4., 400.);
        self.zoom.unwrap_or(whole)
    }

    fn time_at(&self, x: Pixels) -> f64 {
        self.offset + f64::from(f32::from(x - self.area.get().left()) / self.scale())
    }

    fn press(&mut self, what: What, id: &str, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.stop_propagation();
        let playhead = what == What::Playhead;
        let at = if playhead { self.clock.read(cx).now() } else { self.offset };
        self.sheet.press(what, id, event.position.x, at);
        if playhead {
            self.seek(event.position.x, cx);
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

    /// The playhead follows the hand.
    fn seek(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let time = self.time_at(x).clamp(0., self.sheet.model.end());
        self.sheet.drag_to(0., time);
        self.move_clock(time, cx);
        self.tell_news(self.sheet.news(), false, cx);
    }

    fn move_clock(&mut self, time: f64, cx: &mut Context<Self>) {
        self.clock.update(cx, |clock, cx| {
            clock.seek(time);
            cx.notify();
        });
    }

    fn tell_news(&self, news: News, done: bool, cx: &mut Context<Self>) {
        if let Some((event, value)) = news {
            self.tell(event, value, done, cx);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let scale = f64::from(self.scale());
        let time = self.time_at(event.position.x);
        let Some(drag) = &self.sheet.drag else { return };
        let dx = f32::from(event.position.x - drag.from);
        if !drag.moved && dx.abs() < THRESHOLD {
            return;
        }
        let by = f64::from(dx) / scale;
        match drag.what {
            What::Playhead => return self.seek(event.position.x, cx),
            What::Pan => {
                self.offset = (drag.start - by).max(0.);
                self.zoom = Some(scale as f32);
            }
            _ => {}
        }
        self.sheet.drag_to(by, time);
        self.tell_news(self.sheet.news(), false, cx);
        cx.notify();
    }

    /// The hand leaves what it holds; with `back`, *Escape* puts it back.
    fn release(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(drag) = &self.sheet.drag else { return };
        if back && drag.what == What::Playhead {
            let start = drag.start;
            self.move_clock(start, cx);
        }
        let news = self.sheet.release(back);
        self.tell_news(news, true, cx);
        if self.sheet.held().is_some() {
            // It goes away by itself, if no view comes.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOLD).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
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
            "escape" if self.sheet.drag.as_ref().is_some_and(|drag| drag.moved) => self.release(true, cx),
            "space" => self.toggle_play(cx),
            "home" => self.clock.update(cx, |clock, cx| {
                clock.seek(0.);
                cx.notify();
            }),
            _ => {
                if !self.menu_key(&event.keystroke, cx) {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }

    /// The entry of the menu with this key, for the segments chosen.
    fn menu_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(item) = menu_key(&self.sheet.model.menu, key).filter(|_| !self.selected.is_empty()) else { return false };
        self.tell("menu", json!({ "segments": self.selected, "item": item }), true, cx);
        true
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
        if self.sheet.model.menu.is_empty() {
            return;
        }
        let (host, menu, addon) = (cx.entity(), self.sheet.model.menu.clone(), self.spot.addon.clone());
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
        let label = match self.sheet.model.unit {
            TimeUnit::Seconds => format!("{time:.2} / {length:.2} s"),
            TimeUnit::Frames => format!("{:.0} / {:.0}", time * self.sheet.model.fps, length * self.sheet.model.fps),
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
        let unit = match self.sheet.model.unit {
            TimeUnit::Seconds => 1.,
            TimeUnit::Frames => 1. / self.sheet.model.fps,
        };
        let step = ruler_step(scale * unit) * unit;
        let first = (self.offset / step).floor() as i64;
        let last = ((self.offset + width / scale) / step).ceil() as i64;
        let marks = (first..=last.min(first + 400)).map(|mark| {
            let time = mark as f64 * step;
            let label = match self.sheet.model.unit {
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
        let shown = self.sheet.shown();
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

/// Puts a segment of a sequence in another place of the order. All lie one after the other
/// again: where the hand left it says nothing any more, and would count in the next drag.
fn reorder(timeline: &mut Timeline, from: usize, to: usize) {
    if from == to {
        return;
    }
    let order = sequence(timeline);
    let mut at = order.first().map_or(0., |segment| segment.start);
    let mut order: Vec<String> = order.into_iter().map(|segment| segment.id.clone()).collect();
    let moved = order.remove(from);
    order.insert(to, moved);
    for id in order {
        if let Some(segment) = timeline.tracks.iter_mut().flat_map(|track| &mut track.segments).find(|segment| segment.id == id) {
            segment.start = at;
            at += segment.length;
        }
    }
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
        let shown = self.sheet.shown();
        let scale = f64::from(self.scale());
        let x = |time: f64| px(((time - self.offset) * scale) as f32);
        let names = self.names();
        // The place where a segment of a sequence would go.
        let gap = self.sheet.drag.as_ref().filter(|drag| drag.moved && drag.what == What::Move).and_then(|drag| Some((&drag.base, drag.index?))).map(|(base, index)| {
            let at = sequence(base).get(index).map_or(base.end(), |segment| segment.start);
            div().absolute().left(x(at) - px(2.)).top_0().h_full().w(px(3.)).bg(rgb(ui::ACCENT))
        });
        let dragged = self.sheet.drag.as_ref().filter(|drag| drag.moved && drag.what == What::Move).map(|drag| drag.id.clone());
        let mut tracks = div().flex().flex_col().w_full();
        for track in &shown.tracks {
            // The one that moves is above the others.
            let (over, under): (Vec<_>, Vec<_>) = track.segments.iter().partition(|segment| Some(&segment.id) == dragged.as_ref());
            let segments: Vec<_> = under.into_iter().chain(over).map(|segment| self.segment(segment, cx)).collect();
            tracks = tracks.child(div().relative().h(px(TRACK)).w_full().border_b_1().border_color(rgb(0x2a2c30)).children(segments));
        }
        let add = self.sheet.model.add.then(|| {
            let last = sequence(&self.sheet.model).last().map(|segment| segment.id.clone());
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
                    // Not now: a window that is being drawn does not take note of it.
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            move |_, _, window, _| {
                // The drag goes on also outside of the timeline.
                let moved = host.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| if this.sheet.drag.is_some() { this.mouse_move(event, cx) });
                    }
                });
                let released = host.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = released.update(cx, |this, cx| this.release(false, cx));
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
                .children(self.sheet.model.tracks.iter().map(|track| div().h(px(TRACK)).flex().items_center().px_2().text_xs().child(SharedString::from(track.label.clone()))))
        });
        let own = on_edit_keys(div(), cx, |this: &mut Self, key, cx| {
            this.menu_key(key, cx);
        });
        own.track_focus(&self.focus)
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
        Drag { what, id: id.into(), from: px(0.), start, length, at: start, long: length, index: None, moved: true, base: timeline() }
    }

    fn sheet() -> Sheet {
        Sheet { model: timeline(), latest: timeline(), ..Sheet::default() }
    }

    fn length(timeline: &Timeline, id: &str) -> f64 {
        timeline.segment(id).unwrap().length
    }

    #[test]
    fn a_second_drag_starts_from_the_end_of_the_first() {
        let mut sheet = sheet();
        sheet.press(What::Resize, "a", px(0.), 0.);
        sheet.drag_to(-2., 0.);
        // The add-on follows, and its view has the last length before the release.
        let shorter = sheet.shown();
        assert!(sheet.follow(&shorter).is_none());
        sheet.release(false);
        sheet.follow(&shorter);
        sheet.press(What::Resize, "a", px(0.), 0.);
        sheet.drag_to(0.2, 0.);
        assert_eq!(sheet.news().unwrap().1["length"], 3.2);
        assert_eq!(sheet.shown().segment("b").unwrap().start, 3.2);
    }

    #[test]
    fn an_undo_just_after_a_drag_is_seen_at_once() {
        let mut sheet = sheet();
        sheet.press(What::Resize, "a", px(0.), 0.);
        sheet.drag_to(-2., 0.);
        let shorter = sheet.shown();
        sheet.follow(&shorter);
        sheet.release(false);
        assert_eq!(length(&sheet.shown(), "a"), 3.);
        sheet.follow(&timeline());
        assert_eq!(length(&sheet.shown(), "a"), 5.);
    }

    #[test]
    fn what_is_dragged_stays_until_the_view_has_it() {
        let mut sheet = sheet();
        sheet.press(What::Resize, "a", px(0.), 0.);
        sheet.drag_to(-2., 0.);
        sheet.release(false);
        sheet.follow(&timeline());
        assert_eq!(length(&sheet.shown(), "a"), 3.);
    }

    #[test]
    fn the_end_of_a_drag_is_always_told() {
        let index = |news: News| news.map(|(event, value)| (event, value["index"].as_u64().unwrap()));
        let mut sheet = sheet();
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(9., 9.5);
        assert_eq!(index(sheet.news()), Some(("move", 2)));
        assert_eq!(index(sheet.release(true)), Some(("move", 0)), "Escape");
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(9., 9.5);
        sheet.drag_to(0.1, 1.);
        assert_eq!(index(sheet.release(false)), Some(("move", 0)), "dropped where it was");
        // A click is no drag.
        sheet.press(What::Move, "a", px(0.), 0.);
        assert_eq!(sheet.release(false), None);
    }

    #[test]
    fn a_drag_in_a_sequence_leaves_its_order_and_no_other_trace() {
        let index = |news: News| news.unwrap().1["index"].as_u64().unwrap();
        let starts = |sheet: &Sheet| ["a", "b", "c"].map(|id| sheet.rest().segment(id).unwrap().start);
        let mut sheet = sheet();
        // Dropped just before the middle of `b`: it stays the first.
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(5.9, 6.4);
        assert_eq!(index(sheet.release(false)), 0);
        assert_eq!(starts(&sheet), [0., 5., 8.]);
        // Taken again before the view comes, and put back.
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(0.3, 0.8);
        assert_eq!(index(sheet.release(true)), 0, "Escape changes nothing");
        assert_eq!(starts(&sheet), [0., 5., 8.]);
        // Past `b`: those that follow close up.
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(6.2, 6.7);
        assert_eq!(index(sheet.release(false)), 1);
        assert_eq!(starts(&sheet), [3., 0., 8.]);
        sheet.press(What::Move, "a", px(0.), 0.);
        sheet.drag_to(0.3, 4.);
        assert_eq!(index(sheet.release(true)), 1, "the next drag starts from there");
    }

    #[test]
    fn a_playhead_is_told_only_without_a_clock() {
        let mut sheet = sheet();
        sheet.press(What::Playhead, "", px(0.), 4.);
        sheet.drag_to(0., 6.);
        assert_eq!(sheet.news(), Some(("seek", json!(6.))));
        assert_eq!(sheet.release(true), Some(("seek", json!(4.))));
        sheet.model.clock = "main".into();
        sheet.press(What::Playhead, "", px(0.), 4.);
        assert_eq!(sheet.release(false), None);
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
