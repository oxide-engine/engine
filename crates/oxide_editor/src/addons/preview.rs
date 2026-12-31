//! A character that moves, in a panel of an add-on: the studio of the animation editor, with
//! a clip that may be anywhere on the disk, and lines and handles over the image.
//!
//! The image comes from the game with the camera that took it, so what is drawn over it here
//! stays on the character while the view turns. The time is the [`Clock`] of the window.

use super::Spot;
use super::timeline::Clock;
use crate::i18n::tr;
use crate::panels::anim_document::{fetch_frame, show_menu, studio_owner, take_studio, use_studio};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use gpui::{
    App, Bounds, Context, DispatchPhase, Entity, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, Render, RenderImage,
    ScrollEvent, SharedString, Subscription, Window, canvas, div, img, point, prelude::*, px, rgb,
};
use oxide_axes::glam::{Quat, Vec2, Vec3};
use oxide_protocol::addon::view::{MarkerDrag, MarkerShape, Overlay, OverlayMarker, Preview};
use oxide_protocol::animation::{PREVIEW_FOLDER, PreviewCamera, PreviewFrame, PreviewShow, methods};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const RETRY: Duration = Duration::from_millis(500);
const HOLD: Duration = Duration::from_millis(1500);
/// The images already on their way when the time is changed show the one of before.
const SETTLE: Duration = Duration::from_millis(150);
const RESIZE_STEP: u32 = 8;
const RESIZE_INTERVAL: Duration = Duration::from_millis(250);
/// How near a handle the pointer takes it, in pixels.
const REACH: f32 = 13.;
/// The ring of an arrow on the ground, in metres.
const RING: f32 = 0.42;

/// A clip on the disk, and the same once the game can read it.
struct Prepared {
    file: String,
    modified: Option<SystemTime>,
    /// `.preview/<name>.glb`, with the names of its animations.
    ready: Option<Result<(String, Vec<String>), String>>,
}

enum Hand {
    Orbit(Point<Pixels>),
    Marker { id: String, moved: bool },
}

pub struct PreviewView {
    spot: Spot,
    model: Preview,
    clock: Entity<Clock>,
    prepared: Option<Prepared>,
    frame: Option<PreviewFrame>,
    image: Option<Arc<RenderImage>>,
    stale: Vec<Arc<RenderImage>>,
    error: Option<String>,
    orbit: [f32; 3],
    show: PreviewShow,
    area: Rc<Cell<Bounds<Pixels>>>,
    wanted_size: [u32; 2],
    sent_size: [u32; 2],
    last_resize: Option<Instant>,
    in_flight: bool,
    last_frame: Option<Instant>,
    opening: bool,
    /// The move of the clock that the game was told of, and when.
    told: Option<(u64, Instant)>,
    hand: Option<Hand>,
    /// The handle that is dragged, or was a moment ago.
    held: Option<(OverlayMarker, Instant)>,
    _clock: Subscription,
}

impl PreviewView {
    pub fn new(spot: Spot, cx: &mut Context<Self>) -> Self {
        let clock = Clock::get(&spot, "", "preview", cx);
        let observe = cx.observe(&clock, |_, _, cx| cx.notify());
        Self {
            spot,
            model: Preview::default(),
            clock,
            prepared: None,
            frame: None,
            image: None,
            stale: Vec::new(),
            error: None,
            orbit: [30., 8., 3.4],
            show: PreviewShow::default(),
            area: Rc::default(),
            wanted_size: [0; 2],
            sent_size: [0; 2],
            last_resize: None,
            in_flight: false,
            last_frame: None,
            opening: false,
            told: None,
            hand: None,
            held: None,
            _clock: observe,
        }
    }

    pub fn show(&mut self, preview: &Preview, cx: &mut Context<Self>) {
        // The file may be another with the same name.
        self.prepare(preview, cx);
        if self.model == *preview {
            return;
        }
        if self.model.clock != preview.clock {
            self.clock.update(cx, |clock, _| clock.driven = false);
            self.clock = Clock::get(&self.spot, &preview.clock, &preview.id, cx);
            self._clock = cx.observe(&self.clock, |_, _, cx| cx.notify());
        }
        if self.model.looping != preview.looping || self.model.id.is_empty() {
            let looping = preview.looping;
            self.clock.update(cx, |clock, _| {
                clock.looping = looping;
                clock.moved += 1;
            });
        }
        // The handle in the hand follows the hand; one just left waits for the view that has it.
        let in_hand = matches!(self.hand, Some(Hand::Marker { .. }));
        let arrived = self.held.as_ref().is_none_or(|(held, since)| {
            let there = preview.overlays.iter().any(|overlay| matches!(overlay, Overlay::Marker(marker) if marker.id == held.id && marker.at == held.at && marker.yaw == held.yaw));
            there || since.elapsed() > SETTLE * 2
        });
        if !in_hand && arrived {
            self.held = None;
        }
        self.model = preview.clone();
        cx.notify();
    }

    fn tell(&self, event: &'static str, value: Value, done: bool, cx: &mut Context<Self>) {
        let (spot, id) = (self.spot.clone(), self.model.id.clone());
        cx.defer(move |cx| super::event(&spot, &id, event, value, done, cx));
    }

    /// Makes the clip one that the game can read, away from the interface.
    fn prepare(&mut self, preview: &Preview, cx: &mut Context<Self>) {
        let Some(clip) = &preview.clip else {
            self.prepared = None;
            return;
        };
        let modified = std::fs::metadata(&clip.file).and_then(|file| file.modified()).ok();
        if self.prepared.as_ref().is_some_and(|prepared| prepared.file == clip.file && prepared.modified == modified) {
            return;
        }
        let Some(folder) = ProjectState::global(cx).read(cx).root().map(|root| root.join(".oxide").join("preview")) else { return };
        let file = clip.file.clone();
        // The one of before stays on the screen until this is ready.
        let before = self.prepared.take().and_then(|prepared| prepared.ready);
        self.prepared = Some(Prepared { file: file.clone(), modified, ready: before });
        cx.spawn(async move |this, cx| {
            let source = PathBuf::from(&file);
            let result = cx.background_executor().spawn(async move { oxide_import::preview_clip::prepare(&source, &folder) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(prepared) = this.prepared.as_mut().filter(|prepared| prepared.file == file && prepared.modified == modified) {
                    prepared.ready = Some(result.map(|(name, animations)| (format!("{PREVIEW_FOLDER}/{name}"), animations)).map_err(|error| format!("{error:#}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What the studio must have open: the name for its ownership, and how to open it.
    fn wanted(&self) -> Option<(String, Value)> {
        let Ok((path, animations)) = self.prepared.as_ref()?.ready.as_ref()? else { return None };
        let name = self.model.clip.as_ref().map(|clip| clip.name.as_str()).filter(|name| !name.is_empty());
        let name = name.or(animations.first().map(String::as_str))?;
        let clip = format!("{path}#{name}");
        let character = &self.model.character;
        let key = format!("addon:{}:{character}:{clip}:{}", self.spot.addon, self.model.travels);
        let mut open = json!({ "clip": clip, "travels": self.model.travels });
        if character.to_ascii_lowercase().ends_with(".oxanim") {
            open["graph"] = json!(character);
        } else if !character.is_empty() {
            open["model"] = json!(character);
        }
        Some((key, open))
    }

    fn send(&mut self, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(methods::PREVIEW_SET, Some(params)) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.error = Some(format!("{error:#}"));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn play_state(&self, cx: &App) -> Value {
        let clock = self.clock.read(cx);
        json!({ "time": clock.now(), "playing": clock.playing, "looping": clock.looping })
    }

    /// At every draw: the panel is on the screen.
    fn tick(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(Err(error)) = self.prepared.as_ref().and_then(|prepared| prepared.ready.as_ref()) {
            self.error = Some(error.clone());
            return;
        }
        let Some((key, open)) = self.wanted() else {
            self.clock.update(cx, |clock, _| clock.driven = false);
            return;
        };
        let (client, port) = {
            let session = Session::global(cx).read(cx);
            (session.client(), session.brp_port())
        };
        let Some(client) = client else {
            self.error = Some(tr("The preview is in the game, which is still loading…").to_string());
            self.again(RETRY, cx);
            return;
        };
        let mine = studio_owner(cx) == Some((key.clone(), port));
        if !use_studio(window, mine, cx) {
            return self.again(RETRY, cx);
        }
        if !mine {
            if self.opening || self.last_frame.is_some_and(|last| last > Instant::now()) {
                return self.again(RETRY, cx);
            }
            self.opening = true;
            let mut open = open;
            if self.wanted_size[0] > 0 {
                open["size"] = json!(self.wanted_size);
            }
            self.sent_size = self.wanted_size;
            let shown = self.parts();
            let mut state = self.play_state(cx);
            state["orbit"] = json!(self.orbit);
            state["show"] = json!(shown);
            let moved = self.clock.read(cx).moved;
            cx.spawn(async move |this, cx| {
                let opened = cx.background_executor().spawn(async move {
                    client.call(methods::PREVIEW_OPEN, Some(open))?;
                    client.call(methods::PREVIEW_SET, Some(state))
                });
                let opened = opened.await;
                let _ = this.update(cx, |this, cx| {
                    this.opening = false;
                    match opened {
                        Ok(_) => {
                            take_studio(Some((key, port)), cx);
                            this.told = Some((moved, Instant::now()));
                            this.error = None;
                            this.last_frame = None;
                        }
                        Err(error) => {
                            this.error = Some(format!("{error:#}"));
                            this.last_frame = Some(Instant::now() + RETRY);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let resized = (0..2).any(|side| self.wanted_size[side].abs_diff(self.sent_size[side]) >= RESIZE_STEP);
        if resized && self.last_resize.is_none_or(|last| last.elapsed() >= RESIZE_INTERVAL) {
            self.last_resize = Some(Instant::now());
            self.sent_size = self.wanted_size;
            self.send(json!({ "size": self.sent_size }), cx);
        }
        let moved = self.clock.read(cx).moved;
        if self.told.is_none_or(|(told, _)| told != moved) {
            self.told = Some((moved, Instant::now()));
            let state = self.play_state(cx);
            self.send(state, cx);
        }
        if !self.in_flight && self.last_frame.is_none_or(|last| last.elapsed() >= FRAME_INTERVAL) {
            self.in_flight = true;
            self.last_frame = Some(Instant::now());
            let known = self.frame.as_ref().map(|frame| (frame.shared.clone(), frame.frame)).unwrap_or_default();
            cx.spawn(async move |this, cx| {
                let result = cx.background_executor().spawn(async move { fetch_frame(&client, known) }).await;
                let _ = this.update(cx, |this, cx| {
                    this.in_flight = false;
                    match result {
                        Ok((frame, image)) => this.received(frame, image, cx),
                        Err(error) => this.error = Some(format!("{error:#}")),
                    }
                    cx.notify();
                });
            })
            .detach();
            self.again(FRAME_INTERVAL, cx);
        }
    }

    fn received(&mut self, frame: PreviewFrame, image: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        if !frame.open {
            // The game restarted, or the studio was closed.
            take_studio(None, cx);
        }
        if let Some(image) = image {
            self.stale.extend(self.image.replace(image));
        }
        self.error.clone_from(&frame.error);
        // While the hand moves the clock, the game is a moment behind.
        let settled = self.told.is_none_or(|(moved, since)| moved == self.clock.read(cx).moved && since.elapsed() > SETTLE);
        if frame.duration > 0. {
            self.clock.update(cx, |clock, cx| {
                clock.driven = true;
                clock.length = f64::from(frame.duration);
                if settled {
                    clock.follow(f64::from(frame.time));
                }
                cx.notify();
            });
        }
        self.frame = Some(frame);
    }

    fn again(&self, after: Duration, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// What is shown of the character.
    fn parts(&self) -> PreviewShow {
        seen(self.show, self.model.character.is_empty())
    }

    // ---- The hand --------------------------------------------------------------------

    fn lens(&self) -> Option<Lens> {
        let frame = self.frame.as_ref()?;
        Some(Lens::new(frame.camera?, self.area.get(), frame.scale))
    }

    fn markers(&self) -> impl Iterator<Item = OverlayMarker> {
        let held = self.held.as_ref().filter(|(_, since)| since.elapsed() < HOLD || self.hand.is_some()).map(|(marker, _)| marker.clone());
        self.model.overlays.iter().filter_map(move |overlay| match overlay {
            Overlay::Marker(marker) if held.as_ref().is_some_and(|held| held.id == marker.id) => held.clone(),
            Overlay::Marker(marker) => Some(marker.clone()),
            Overlay::Path(_) => None,
        })
    }

    /// The handle under the pointer: the nearest.
    fn marker_at(&self, at: Point<Pixels>) -> Option<OverlayMarker> {
        let lens = self.lens()?;
        let distance = |marker: &OverlayMarker| {
            let center = lens.project(Vec3::from_array(marker.at)).map(|center| distance(center, at));
            let ring = (marker.shape == MarkerShape::Arrow)
                .then(|| ring(marker).filter_map(|place| lens.project(place)).map(|place| distance(place, at)).fold(f32::MAX, f32::min))
                .unwrap_or(f32::MAX);
            center.unwrap_or(f32::MAX).min(ring)
        };
        let near = self.markers().map(|marker| (distance(&marker), marker)).filter(|(distance, _)| *distance < REACH);
        near.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, marker)| marker)
    }

    fn path_at(&self, at: Point<Pixels>) -> Option<String> {
        let lens = self.lens()?;
        self.model.overlays.iter().find_map(|overlay| match overlay {
            Overlay::Path(path) if path.points.iter().filter_map(|place| lens.project(Vec3::from_array(*place))).any(|place| distance(place, at) < REACH * 0.7) => Some(path.id.clone()),
            _ => None,
        })
    }

    fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if let Some(marker) = self.marker_at(event.position) {
            self.tell("select", json!(marker.id), true, cx);
            if marker.drag != MarkerDrag::None {
                self.hand = Some(Hand::Marker { id: marker.id.clone(), moved: false });
                self.held = Some((marker, Instant::now()));
                return cx.notify();
            }
        } else if event.click_count == 2 {
            if let Some(ground) = self.lens().and_then(|lens| lens.ground(event.position)) {
                self.tell("floor", json!({ "at": round(ground) }), true, cx);
            }
            return;
        } else if let Some(path) = self.path_at(event.position) {
            self.tell("select", json!(path), true, cx);
        }
        self.hand = Some(Hand::Orbit(event.position));
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return self.release(cx);
        }
        match &mut self.hand {
            None => {}
            Some(Hand::Orbit(from)) => {
                let by = event.position - *from;
                *from = event.position;
                self.orbit[0] -= f32::from(by.x) * 0.4;
                self.orbit[1] = (self.orbit[1] + f32::from(by.y) * 0.25).clamp(-30., 80.);
                let orbit = self.orbit;
                self.send(json!({ "orbit": orbit }), cx);
            }
            Some(Hand::Marker { moved, .. }) => {
                *moved = true;
                let Some(ground) = self.lens().and_then(|lens| lens.ground(event.position)) else { return };
                let Some((marker, since)) = &mut self.held else { return };
                *since = Instant::now();
                let snap = if event.modifiers.shift { marker.snap } else { 0. };
                turn_or_move(marker, ground, snap);
                let value = json!({ "marker": marker.id, "at": marker.at, "yaw": marker.yaw });
                self.tell("change", value, false, cx);
                cx.notify();
            }
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(Hand::Marker { id, moved: true }) = self.hand.take()
            && let Some((marker, since)) = self.held.as_mut().filter(|(marker, _)| marker.id == id)
        {
            *since = Instant::now();
            let value = json!({ "marker": marker.id, "at": marker.at, "yaw": marker.yaw });
            self.tell("change", value, true, cx);
            self.again(HOLD, cx);
        }
        self.hand = None;
    }

    // ---- Drawing ---------------------------------------------------------------------

    fn paint(&self) -> impl Fn(Bounds<Pixels>, &mut Window) + 'static {
        let overlays: Vec<Overlay> = self.model.overlays.iter().filter(|overlay| matches!(overlay, Overlay::Path(_))).cloned().collect();
        let markers: Vec<OverlayMarker> = self.markers().collect();
        let camera = self.frame.as_ref().and_then(|frame| Some((frame.camera?, frame.scale)));
        move |bounds, window| {
            let Some((camera, scale)) = camera else { return };
            let lens = Lens::new(camera, bounds, scale);
            for overlay in &overlays {
                let Overlay::Path(path) = overlay else { continue };
                let color = oxide_protocol::addon::color(&path.color).unwrap_or(0x5b8def);
                let places: Vec<Vec3> = path.points.iter().map(|place| Vec3::from_array(*place)).collect();
                lens.line(&places, if path.bold { 4. } else { 2.5 }, color, path.dashed, window);
                if path.ticks > 0 {
                    for (index, pair) in places.windows(2).enumerate().filter(|(index, _)| index % path.ticks as usize == 0) {
                        // Across the path, longer every two.
                        let along = (pair[1] - pair[0]).with_z(0.).normalize_or_zero();
                        let across = Vec3::new(-along.y, along.x, 0.) * if (index / path.ticks as usize).is_multiple_of(2) { 0.05 } else { 0.03 };
                        lens.line(&[pair[0] - across, pair[0] + across], 1.5, color, false, window);
                    }
                }
            }
            for marker in &markers {
                paint_marker(&lens, marker, window);
            }
        }
    }
}

/// Without a character only the bones can be seen: they are there, whatever is chosen for when
/// there is one.
fn seen(chosen: PreviewShow, alone: bool) -> PreviewShow {
    PreviewShow { skeleton: chosen.skeleton || alone, ..chosen }
}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let by = a - b;
    f32::from(by.x).hypot(f32::from(by.y))
}

fn round(place: Vec3) -> [f32; 3] {
    place.to_array().map(|number| (number * 1000.).round() / 1000.)
}

fn ring(marker: &OverlayMarker) -> impl Iterator<Item = Vec3> {
    let center = Vec3::from_array(marker.at);
    (0..=40).map(move |step| {
        let angle = step as f32 / 40. * std::f32::consts::TAU;
        center + Vec3::new(angle.cos(), angle.sin(), 0.) * RING
    })
}

/// A handle that follows the pointer, which is over `ground`.
fn turn_or_move(marker: &mut OverlayMarker, ground: Vec3, snap: f32) {
    let snapped = |value: f32| if snap > 0. { (value / snap).round() * snap } else { value };
    match marker.drag {
        MarkerDrag::None => {}
        MarkerDrag::Floor => {
            marker.at = round(Vec3::new(snapped(ground.x), snapped(ground.y), marker.at[2]));
        }
        MarkerDrag::Turn => {
            let to = ground - Vec3::from_array(marker.at);
            if to.truncate().length() > 0.02 {
                let yaw = snapped(to.y.atan2(to.x).to_degrees());
                marker.yaw = (yaw * 10.).round() / 10.;
            }
        }
    }
}

fn paint_marker(lens: &Lens, marker: &OverlayMarker, window: &mut Window) {
    let color = oxide_protocol::addon::color(&marker.color).unwrap_or(0x4fc3a1);
    let center = Vec3::from_array(marker.at);
    let width = if marker.selected { 3.5 } else { 2. };
    match marker.shape {
        MarkerShape::Point => {
            let Some(at) = lens.project(center) else { return };
            // Where it is on the ground.
            lens.line(&[center, center.with_z(0.)], 1.5, color, true, window);
            window.paint_quad(gpui::fill(Bounds::centered_at(at, gpui::size(px(15.), px(15.))), rgb(if marker.selected { 0xffffff } else { 0x202124 })).corner_radii(px(7.5)));
            window.paint_quad(gpui::fill(Bounds::centered_at(at, gpui::size(px(11.), px(11.))), rgb(color)).corner_radii(px(5.5)));
        }
        MarkerShape::Arrow => {
            let circle: Vec<Vec3> = ring(marker).collect();
            lens.line(&circle, width, color, false, window);
            let (sin, cos) = marker.yaw.to_radians().sin_cos();
            let (ahead, side) = (Vec3::new(cos, sin, 0.), Vec3::new(-sin, cos, 0.));
            let shape = [(0.02, -0.035), (0.30, -0.035), (0.30, -0.10), (0.52, 0.), (0.30, 0.10), (0.30, 0.035), (0.02, 0.035)];
            let shape: Option<Vec<Point<Pixels>>> = shape.iter().map(|(along, across)| lens.project(center + ahead * *along + side * *across)).collect();
            if let Some(shape) = shape {
                let mut arrow = PathBuilder::fill();
                arrow.add_polygon(&shape, true);
                if let Ok(arrow) = arrow.build() {
                    window.paint_path(arrow, rgb(color));
                }
            }
        }
        MarkerShape::Flag => {
            let top = center + Vec3::Z * 0.55;
            lens.line(&[center, top], width, 0xe8e8e8, false, window);
            let cloth: Option<Vec<Point<Pixels>>> = [top, top - Vec3::Z * 0.2, top - Vec3::Z * 0.1 + Vec3::Y * 0.26].iter().map(|place| lens.project(*place)).collect();
            if let Some(cloth) = cloth {
                let mut flag = PathBuilder::fill();
                flag.add_polygon(&cloth, true);
                if let Ok(flag) = flag.build() {
                    window.paint_path(flag, rgb(color));
                }
            }
        }
    }
}

/// From the space of the studio to the pixels of the panel, and back. The cameras of the
/// engine mirror the picture (docs/axes.md): x goes the other way.
struct Lens {
    /// The overlays are in the metres of the clip; a larger character takes longer steps.
    unit: f32,
    position: Vec3,
    turn: Quat,
    /// Pixels per unit at a distance of one.
    scale: f32,
    center: Vec2,
}

impl Lens {
    fn new(camera: PreviewCamera, area: Bounds<Pixels>, unit: f32) -> Self {
        let height = f32::from(area.size.height);
        let center = area.center();
        Self {
            unit: if unit > 0. { unit } else { 1. },
            position: Vec3::from_array(camera.position),
            turn: Quat::from_array(camera.rotation),
            scale: height / 2. / (camera.fov / 2.).tan().max(1e-4),
            center: Vec2::new(f32::from(center.x), f32::from(center.y)),
        }
    }

    /// `None`: behind the camera.
    fn project(&self, place: Vec3) -> Option<Point<Pixels>> {
        let seen = self.turn.inverse() * (place * self.unit - self.position);
        (seen.z < -0.05).then(|| point(px(self.center.x - seen.x / -seen.z * self.scale), px(self.center.y - seen.y / -seen.z * self.scale)))
    }

    /// The place of the ground under a pixel; `None`: the sky.
    fn ground(&self, at: Point<Pixels>) -> Option<Vec3> {
        let seen = Vec3::new((self.center.x - f32::from(at.x)) / self.scale, (self.center.y - f32::from(at.y)) / self.scale, -1.);
        let ray = self.turn * seen;
        let far = -self.position.z / ray.z;
        (ray.z.abs() > 1e-4 && far > 0. && far < 200.).then(|| (self.position + ray * far) / self.unit)
    }

    fn line(&self, places: &[Vec3], width: f32, color: u32, dashed: bool, window: &mut Window) {
        let mut path = PathBuilder::stroke(px(width));
        if dashed {
            path = path.dash_array(&[px(6.), px(5.)]);
        }
        let mut drawing = false;
        for place in places {
            match self.project(*place) {
                Some(at) if drawing => path.line_to(at),
                Some(at) => {
                    path.move_to(at);
                    drawing = true;
                }
                None => drawing = false,
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(color));
        }
    }
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tick(window, cx);
        for image in std::mem::take(&mut self.stale) {
            let _ = window.drop_image(image);
        }
        let has_clip = self.model.clip.is_some();
        let image = self.image.clone().filter(|_| has_clip);
        let waiting = image.is_none();
        let message = match (&self.error, has_clip) {
            (_, false) => SharedString::from(self.model.empty.clone()),
            (Some(error), _) => error.clone().into(),
            (None, _) => tr("Loading the preview…"),
        };
        let host = cx.entity().downgrade();
        let measured = host.clone();
        let area = self.area.clone();
        let measure = canvas(
            move |bounds, window, cx| {
                area.set(bounds);
                let scale = window.scale_factor();
                let size = [bounds.size.width, bounds.size.height].map(|side| (f32::from(side) * scale).round().max(0.) as u32);
                let _ = measured.update(cx, |this, _| this.wanted_size = size);
            },
            move |_, _, window, _| {
                // What the hand holds follows it, and is left, also outside of the picture.
                let moved = host.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = moved.update(cx, |this, cx| if this.hand.is_some() { this.drag(event, cx) });
                    }
                });
                let released = host.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = released.update(cx, |this, cx| if this.hand.is_some() { this.release(cx) });
                    }
                });
            },
        );
        let paint = self.paint();
        let overlay = canvas(|_, _, _| {}, move |bounds, _, window, _| window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| paint(bounds, window)));
        // The names of the handles, near them.
        let origin = self.area.get().origin;
        let names: Vec<_> = match self.lens().filter(|_| !waiting) {
            Some(lens) => self
                .markers()
                .filter(|marker| !marker.label.is_empty())
                .filter_map(|marker| {
                    let at = lens.project(Vec3::from_array(marker.at))? - origin;
                    Some(div().absolute().left(at.x + px(12.)).top(at.y + px(6.)).px_1().rounded(px(3.)).bg(ui::with_alpha(0x000000, 0.45)).text_xs().child(marker.label))
                })
                .collect(),
            None => Vec::new(),
        };
        let clock = self.clock.clone();
        let (playing, time, length) = {
            let clock = clock.read(cx);
            (clock.playing, clock.now(), clock.length)
        };
        let me = cx.entity();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(28.))
            .bg(rgb(ui::HEADER_BG))
            .child(
                ui::icon_button("preview-play", if playing { "pause" } else { "play" }, None, playing, move |_, _, cx| {
                    clock.update(cx, |clock, cx| {
                        let playing = clock.playing;
                        clock.play(!playing);
                        cx.notify();
                    })
                })
                .tooltip(ui::tooltip(if playing { tr("Pause") } else { tr("Play") })),
            )
            .child(show_menu(self.parts(), move |show, cx| {
                me.update(cx, |this, cx| {
                    let bones = if this.model.character.is_empty() { this.show.skeleton } else { show.skeleton };
                    this.show = PreviewShow { skeleton: bones, ..show };
                    this.send(json!({ "show": this.parts() }), cx);
                    cx.notify();
                });
            }))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{time:.2} / {length:.2} s")));
        let picture = div()
            .id("addon-preview")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .overflow_hidden()
            .bg(rgb(0x202124))
            .child(measure.absolute().size_full())
            .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Fill)))
            .when(waiting, |this| this.child(div().size_full().flex().items_center().justify_center().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(message)))
            .when(!waiting, |this| this.child(overlay.absolute().top_0().left_0().size_full()))
            .children(names)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event, _, cx| this.press(event, cx)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let by = f32::from(event.delta.pixel_delta(window.line_height()).y);
                this.orbit[2] = (this.orbit[2] * (1. - by * 0.002)).clamp(0.8, 20.);
                let orbit = this.orbit;
                this.send(json!({ "orbit": orbit }), cx);
            }));
        div().size_full().flex().flex_col().child(picture).child(bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    /// Three metres in front of the character, one metre high, looking at it.
    fn lens() -> Lens {
        let turn = Quat::from_mat3(&oxide_axes::glam::Mat3::from_cols(Vec3::Y, Vec3::Z, Vec3::X));
        let camera = PreviewCamera { position: [3., 0., 1.], rotation: turn.to_array(), fov: 0.8 };
        Lens::new(camera, Bounds::new(point(px(100.), px(50.)), size(px(400.), px(300.))), 1.)
    }

    #[test]
    fn a_place_is_where_it_is_seen() {
        let lens = lens();
        let center = lens.project(Vec3::new(0., 0., 1.)).unwrap();
        assert_eq!((f32::from(center.x), f32::from(center.y)), (300., 200.));
        let up = lens.project(Vec3::new(0., 0., 1.5)).unwrap();
        assert!(up.y < center.y);
        // Facing the character, its right hand (+Y) is on the left.
        assert!(lens.project(Vec3::new(0., 0.5, 1.)).unwrap().x < center.x);
        assert!(lens.project(Vec3::new(5., 0., 1.)).is_none(), "behind the camera");
    }

    #[test]
    fn the_ground_under_the_pointer_comes_back() {
        let lens = lens();
        let large = Lens { unit: 1.3, ..self::lens() };
        let place = Vec3::new(0.5, 0.4, 0.);
        assert!(large.ground(large.project(place).unwrap()).unwrap().distance(place) < 0.01);
        for place in [Vec3::new(1., 0.4, 0.), Vec3::new(-2., -1., 0.)] {
            let found = lens.ground(lens.project(place).unwrap()).unwrap();
            assert!(found.distance(place) < 0.01, "{found} {place}");
        }
        assert!(lens.ground(point(px(300.), px(60.))).is_none(), "the sky");
    }

    #[test]
    fn the_bones_are_seen_when_there_is_nothing_else() {
        let chosen = PreviewShow { skeleton: false, ..PreviewShow::default() };
        assert!(seen(chosen, true).skeleton);
        assert!(!seen(chosen, false).skeleton);
        assert_eq!(PreviewShow { skeleton: false, ..seen(chosen, true) }, chosen, "the rest is as chosen");
    }

    #[test]
    fn a_handle_turns_and_moves() {
        let mut arrow = OverlayMarker { drag: MarkerDrag::Turn, ..OverlayMarker::default() };
        turn_or_move(&mut arrow, Vec3::new(0., 2., 0.), 0.);
        assert_eq!(arrow.yaw, 90.);
        turn_or_move(&mut arrow, Vec3::new(1., 0.2, 0.), 15.);
        assert_eq!(arrow.yaw, 15.);
        let mut goal = OverlayMarker { drag: MarkerDrag::Floor, at: [0., 0., 0.5], ..OverlayMarker::default() };
        turn_or_move(&mut goal, Vec3::new(1.234_56, 2., 0.), 0.);
        assert_eq!(goal.at, [1.235, 2., 0.5]);
    }
}
