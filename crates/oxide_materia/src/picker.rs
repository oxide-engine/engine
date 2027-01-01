//! The colour picker: a hue wheel with the saturation/value square inside,
//! the eyedropper, alpha, the recent colours, RGB (0–255) and hex fields,
//! intensity, previous and current colour.
//!
//! The graph colours are linear; here the colour is chosen as it appears on
//! screen (sRGB), which is the one of the object without lights. Values above
//! 1 (brighter than white, for surfaces that emit light) are a normal colour
//! times an intensity.
//!
//! It does not touch the document: it emits [`PickerEvent`] and the host
//! writes the value. A whole drag sits between a `Begin` and an `End`: a
//! single undo step. Every `End` puts the colour among the recent ones
//! (shared by all the pickers, kept in the editor preferences).

use super::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::host::{Eyedropper, Picking};
use crate::i18n::tr;
use crate::ui;
use gpui::{
    AnyElement, App, Background, Bounds, Context, DispatchPhase, EventEmitter, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, Render, Rgba, SharedString, Task, Window, canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, relative,
    rgb,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: f32 = 248.;
/// The diameter of the hue wheel.
const WHEEL: f32 = 168.;
/// The thickness of the hue ring.
const RING: f32 = 16.;
const BAR: f32 = 16.;
/// The side of a recent colour.
const RECENT: f32 = 18.;
/// How often the eyedropper reads the colour under the cursor.
const SAMPLE_EVERY: Duration = Duration::from_millis(30);

/// The saturation/value square inside the ring: its side.
fn square_side() -> f32 {
    ((WHEEL / 2. - RING) * std::f32::consts::SQRT_2 - 8.).floor()
}

#[derive(Clone, Debug, PartialEq)]
pub enum PickerEvent {
    /// An edit begins (a drag or a typed value).
    Begin,
    /// The new colour, linear RGBA.
    Change([f32; 4]),
    End,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The saturation/value square.
    Area,
    /// The hue ring.
    Hue,
    Alpha,
}

/// Where the wheel and the alpha bar sit in the window.
#[derive(Default)]
struct Places {
    wheel: Rc<Cell<Bounds<Pixels>>>,
    alpha: Rc<Cell<Bounds<Pixels>>>,
}

/// The eyedropper is on: the colour under the cursor is shown live.
struct Sampling {
    /// The colour before it started, back on Escape.
    before: Picked,
    _task: Task<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Red,
    Green,
    Blue,
    Alpha,
    Intensity,
    Hex,
}

/// The chosen colour: hue, saturation and value of what is seen (sRGB),
/// plus the intensity and the alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Picked {
    pub hsv: [f32; 3],
    pub alpha: f32,
    pub intensity: f32,
}

pub fn srgb_to_linear(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

pub fn rgb_to_hsv(c: [f32; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]);
    let min = c[0].min(c[1]).min(c[2]);
    let delta = max - min;
    let hue = if delta <= f32::EPSILON {
        0.
    } else if max == c[0] {
        ((c[1] - c[2]) / delta).rem_euclid(6.) / 6.
    } else if max == c[1] {
        ((c[2] - c[0]) / delta + 2.) / 6.
    } else {
        ((c[0] - c[1]) / delta + 4.) / 6.
    };
    [hue, if max <= f32::EPSILON { 0. } else { delta / max }, max]
}

pub fn hsv_to_rgb(hsv: [f32; 3]) -> [f32; 3] {
    let sector = (hsv[0].rem_euclid(1.)) * 6.;
    let chroma = hsv[1] * hsv[2];
    let x = chroma * (1. - (sector.rem_euclid(2.) - 1.).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.),
        1 => (x, chroma, 0.),
        2 => (0., chroma, x),
        3 => (0., x, chroma),
        4 => (x, 0., chroma),
        _ => (chroma, 0., x),
    };
    let m = hsv[2] - chroma;
    [r + m, g + m, b + m]
}

/// "#RRGGBB", "RRGGBB" or "RGB" as components from 0 to 1.
pub fn parse_hex(text: &str) -> Option<[f32; 3]> {
    let text = text.trim().trim_start_matches('#');
    if !text.is_ascii() {
        return None;
    }
    let full = match text.len() {
        3 => text.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => text.to_owned(),
        _ => return None,
    };
    let value = u32::from_str_radix(&full, 16).ok()?;
    Some([(value >> 16) & 255, (value >> 8) & 255, value & 255].map(|c| c as f32 / 255.))
}

impl Picked {
    pub fn from_linear(rgba: [f32; 4]) -> Self {
        let max = rgba[0].max(rgba[1]).max(rgba[2]);
        let intensity = max.max(1.);
        let seen = [0, 1, 2].map(|i| fields::linear_to_srgb(rgba[i] / intensity));
        Self { hsv: rgb_to_hsv(seen), alpha: rgba[3].clamp(0., 1.), intensity }
    }

    pub fn seen(&self) -> [f32; 3] {
        hsv_to_rgb(self.hsv)
    }

    pub fn linear(&self) -> [f32; 4] {
        let c = self.seen().map(|x| {
            // Six decimals: values come back equal after a round trip (255 stays 255).
            (srgb_to_linear(x) * self.intensity * 1e6).round() / 1e6
        });
        [c[0], c[1], c[2], self.alpha]
    }

    fn hex(&self) -> String {
        let c = self.seen().map(|x| (x * 255.).round() as u8);
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    }

    /// Changes the seen colour keeping the hue when the new one is a grey:
    /// otherwise, passing through black, the hue bar would jump to red.
    fn set_seen(&mut self, rgb: [f32; 3]) {
        let mut hsv = rgb_to_hsv(rgb.map(|x| x.clamp(0., 1.)));
        if hsv[1] <= f32::EPSILON || hsv[2] <= f32::EPSILON {
            hsv[0] = self.hsv[0];
        }
        self.hsv = hsv;
    }
}

pub struct ColorPicker {
    focus: FocusHandle,
    pub picked: Picked,
    before: [f32; 4],
    with_alpha: bool,
    drag: Option<Part>,
    places: Places,
    fields: Fields<Field>,
    /// A numeric field is being dragged: the `Begin` has already gone out.
    scrub_open: bool,
    sampling: Option<Sampling>,
    /// The recent colour this picker added (replaced by the next one, so a
    /// picker leaves one entry, the last colour chosen).
    remembered: Option<[f32; 4]>,
}

impl Drop for ColorPicker {
    fn drop(&mut self) {
        if self.sampling.is_some() {
            stop_eyedropper(true);
        }
    }
}

impl EventEmitter<PickerEvent> for ColorPicker {}

impl ColorPicker {
    pub fn new(value: [f32; 4], with_alpha: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            // A 255, 0, 0 is a red written in 0–255, not a light: choosing
            // another colour goes back to the right scale.
            picked: Picked::from_linear(fields::from_bytes(value).unwrap_or(value)),
            before: value,
            with_alpha,
            drag: None,
            places: Places::default(),
            fields: Fields::default(),
            scrub_open: false,
            sampling: None,
            remembered: None,
        }
    }

    /// The end of an edit: the host closes its undo step, the colour goes
    /// among the recent ones.
    fn end(&mut self, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::End);
        let color = self.picked.linear();
        let previous = self.remembered.replace(color);
        crate::host::get(cx).remember_color(color, previous, cx);
    }

    /// Sets a whole colour as one edit (a recent colour, the eyedropper).
    fn choose(&mut self, linear: [f32; 4], cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Begin);
        self.picked = Picked::from_linear(linear);
        cx.emit(PickerEvent::Change(linear));
        self.end(cx);
        cx.notify();
    }

    /// Turns the eyedropper on: the next click anywhere on the screen (the
    /// level in the viewport included) takes the colour there.
    pub fn start_eyedropper(&mut self, cx: &mut Context<Self>) {
        if self.sampling.is_some() {
            return self.cancel_eyedropper(cx);
        }
        let Some(eyedropper) = crate::host::get(cx).eyedropper() else { return };
        EYEDROPPER.with(|current| current.set(Some(eyedropper)));
        eyedropper.start();
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SAMPLE_EVERY).await;
                let outcome = eyedropper.poll();
                let alive = this.update(cx, |this, cx| {
                    match outcome {
                        Picking::Cancelled => this.cancel_eyedropper(cx),
                        Picking::Picked(pixel) => {
                            let before = this.sampling.take().map(|sampling| sampling.before);
                            match pixel {
                                Some(pixel) => {
                                    let mut picked = before.unwrap_or(this.picked);
                                    picked.intensity = 1.;
                                    picked.set_seen(pixel.map(|c| f32::from(c) / 255.));
                                    this.choose(picked.linear(), cx);
                                }
                                None => this.picked = before.unwrap_or(this.picked),
                            }
                            finish_eyedropper(cx);
                        }
                        Picking::Waiting(pixel) => {
                            // The colour under the cursor, shown in the picker only.
                            if let Some(pixel) = pixel
                                && let Some(sampling) = &this.sampling
                            {
                                let mut picked = sampling.before;
                                picked.intensity = 1.;
                                picked.set_seen(pixel.map(|c| f32::from(c) / 255.));
                                this.picked = picked;
                            }
                        }
                    }
                    cx.notify();
                    this.sampling.is_some()
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        });
        self.sampling = Some(Sampling { before: self.picked, _task: task });
        cx.notify();
    }

    fn cancel_eyedropper(&mut self, cx: &mut Context<Self>) {
        if let Some(sampling) = self.sampling.take() {
            self.picked = sampling.before;
            finish_eyedropper(cx);
            cx.notify();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Change(self.picked.linear()));
        cx.notify();
    }

    fn drag_to(&mut self, part: Part, position: Point<Pixels>, cx: &mut Context<Self>) {
        match part {
            Part::Area => {
                let square = square_bounds(self.places.wheel.get());
                let (x, y) = relative_in(square, position);
                self.picked.hsv[1] = x;
                self.picked.hsv[2] = 1. - y;
            }
            Part::Hue => {
                let wheel = self.places.wheel.get();
                let centre = wheel.center();
                self.picked.hsv[0] = hue_at(f32::from(position.x - centre.x), f32::from(position.y - centre.y));
            }
            Part::Alpha => self.picked.alpha = relative_in(self.places.alpha.get(), position).0,
        }
        self.changed(cx);
    }

    /// A press on the wheel: the square inside, or the ring around it.
    fn press_wheel(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let wheel = self.places.wheel.get();
        if square_bounds(wheel).contains(&position) {
            return self.press(Part::Area, position, cx);
        }
        let centre = wheel.center();
        let distance = f32::from(position.x - centre.x).hypot(f32::from(position.y - centre.y));
        let outer = f32::from(wheel.size.width) / 2.;
        if distance >= outer - RING - 4. && distance <= outer + 2. {
            self.press(Part::Hue, position, cx);
        }
    }

    fn tracker(cell: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
        canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    }

    fn press(&mut self, part: Part, position: Point<Pixels>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.cancel_eyedropper(cx);
        self.drag = Some(part);
        cx.emit(PickerEvent::Begin);
        self.drag_to(part, position, cx);
    }

    /// The hue ring, the square inside it and the two markers.
    fn wheel(&self, cx: &mut Context<Self>) -> AnyElement {
        let hue = opaque(hsv_to_rgb([self.picked.hsv[0], 1., 1.]));
        let (white, black) = (gpui::white(), gpui::black());
        let side = square_side();
        let inset = (WHEEL - side) / 2.;
        // The ring is painted in small slices, one hue each.
        let ring = canvas(
            |_, _, _| {},
            |bounds, _, window, _| {
                let centre = bounds.center();
                let outer = f32::from(bounds.size.width) / 2.;
                let inner = outer - RING;
                const SLICES: usize = 120;
                for slice in 0..SLICES {
                    let a0 = slice as f32 / SLICES as f32 * std::f32::consts::TAU;
                    // A little overlap: no seams between the slices.
                    let a1 = (slice as f32 + 1.15) / SLICES as f32 * std::f32::consts::TAU;
                    let at = |angle: f32, radius: f32| point(centre.x + px(angle.sin() * radius), centre.y - px(angle.cos() * radius));
                    let mut path = PathBuilder::fill();
                    path.move_to(at(a0, inner));
                    path.line_to(at(a0, outer));
                    path.line_to(at(a1, outer));
                    path.line_to(at(a1, inner));
                    path.close();
                    if let Ok(path) = path.build() {
                        let color = opaque(hsv_to_rgb([(slice as f32 + 0.5) / SLICES as f32, 1., 1.]));
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let angle = self.picked.hsv[0] * std::f32::consts::TAU;
        let middle = WHEEL / 2. - RING / 2.;
        let hue_marker = div()
            .absolute()
            .left(px(WHEEL / 2. + angle.sin() * middle - 7.))
            .top(px(WHEEL / 2. - angle.cos() * middle - 7.))
            .size(px(14.))
            .rounded_full()
            .border_2()
            .border_color(white)
            .bg(hue);
        let seen = self.picked.seen();
        let square = div()
            .absolute()
            .left(px(inset))
            .top(px(inset))
            .size(px(side))
            .rounded(px(2.))
            .overflow_hidden()
            .bg(horizontal(white, hue))
            .child(div().absolute().top_0().left_0().size_full().bg(linear_gradient(180., linear_color_stop(black.opacity(0.), 0.), linear_color_stop(black, 1.))))
            .child(
                div()
                    .absolute()
                    .left(relative(self.picked.hsv[1]))
                    .top(relative(1. - self.picked.hsv[2]))
                    .ml(px(-6.))
                    .mt(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .border_2()
                    .border_color(if self.picked.hsv[2] > 0.6 && self.picked.hsv[1] < 0.5 { black } else { white })
                    .bg(opaque(seen)),
            );
        div()
            .id("picker-wheel")
            .relative()
            .flex_none()
            .size(px(WHEEL))
            .child(ring)
            .child(Self::tracker(self.places.wheel.clone()))
            .child(square)
            .child(hue_marker)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.press_wheel(event.position, cx)))
            .into_any_element()
    }

    fn alpha_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let seen = self.picked.seen();
        div()
            .id("picker-alpha")
            .relative()
            .w_full()
            .h(px(BAR))
            .rounded(px(3.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x555555))
            .bg(gpui::checkerboard(rgb(0x808080), 6.))
            .child(div().size_full().bg(horizontal(opaque(seen).opacity(0.), opaque(seen))))
            .child(Self::tracker(self.places.alpha.clone()))
            .child(div().absolute().top_0().bottom_0().left(relative(self.picked.alpha.clamp(0., 1.))).ml(px(-2.)).w(px(4.)).bg(rgb(0xffffff)).border_1().border_color(rgb(0x000000)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(Part::Alpha, event.position, cx)))
            .tooltip(ui::tooltip(tr("Opacity")))
            .into_any_element()
    }

    /// The last colours chosen in any picker: a click takes one.
    fn recent_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent = crate::host::get(cx).recent_colors(cx);
        let mut row = div().flex().flex_wrap().gap(px(3.)).items_center();
        if recent.is_empty() {
            row = row.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Recent colors appear here.")));
        }
        for (index, color) in recent.into_iter().enumerate() {
            row = row.child(
                div()
                    .id(("picker-recent", index))
                    .size(px(RECENT))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(0x555555))
                    .hover(|swatch| swatch.border_color(rgb(0xffffff)))
                    .cursor_pointer()
                    .bg(fields::swatch_color(color))
                    .tooltip(ui::tooltip(SharedString::from(Picked::from_linear(color).hex())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_eyedropper(cx);
                        this.choose(color, cx);
                    })),
            );
        }
        row.into_any_element()
    }
}

thread_local! {
    /// The eyedropper in use: a picker that is dropped has no context to ask the host.
    static EYEDROPPER: std::cell::Cell<Option<&'static dyn Eyedropper>> = const { std::cell::Cell::new(None) };
}

fn stop_eyedropper(force: bool) -> bool {
    EYEDROPPER.with(std::cell::Cell::get).is_none_or(|eyedropper| eyedropper.stop(force))
}

/// Once the pick is over the hook goes away (after the release of the click).
fn finish_eyedropper(cx: &mut App) {
    if stop_eyedropper(false) {
        return;
    }
    cx.spawn(async move |cx| {
        for _ in 0..200 {
            cx.background_executor().timer(SAMPLE_EVERY).await;
            if stop_eyedropper(false) {
                return;
            }
        }
        stop_eyedropper(true);
    })
    .detach();
}

/// The square inside the wheel, from the wheel's bounds.
fn square_bounds(wheel: Bounds<Pixels>) -> Bounds<Pixels> {
    let side = px(square_side());
    let centre = wheel.center();
    Bounds::new(point(centre.x - side / 2., centre.y - side / 2.), gpui::size(side, side))
}

/// Where a point sits in the bounds, from 0 to 1 on both axes.
fn relative_in(bounds: Bounds<Pixels>, position: Point<Pixels>) -> (f32, f32) {
    let x = (f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.)).clamp(0., 1.);
    let y = (f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height).max(1.)).clamp(0., 1.);
    (x, y)
}

/// The hue at an offset from the centre of the wheel: red at the top,
/// going clockwise.
fn hue_at(dx: f32, dy: f32) -> f32 {
    (dx.atan2(-dy) / std::f32::consts::TAU).rem_euclid(1.).min(0.9999)
}

fn opaque(c: [f32; 3]) -> Hsla {
    Rgba { r: c[0], g: c[1], b: c[2], a: 1. }.into()
}

fn horizontal(from: Hsla, to: Hsla) -> Background {
    linear_gradient(90., linear_color_stop(from, 0.), linear_color_stop(to, 1.))
}

impl FieldHost for ColorPicker {
    type Target = Field;

    fn fields(&mut self) -> &mut Fields<Field> {
        &mut self.fields
    }

    fn panel_focus(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }

    fn begin_scrub(&mut self, _: &Field, cx: &mut Context<Self>) {
        self.scrub_open = true;
        cx.emit(PickerEvent::Begin);
    }

    fn apply_field(&mut self, field: &Field, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let mut picked = self.picked;
        match (field, edit) {
            (Field::Hex, FieldEdit::Text(text)) => match parse_hex(&text) {
                Some(rgb) => picked.set_seen(rgb),
                // Invalid text: the box goes back to the previous colour.
                None => return cx.notify(),
            },
            (Field::Red | Field::Green | Field::Blue, FieldEdit::Number(value)) => {
                let mut rgb = picked.seen();
                rgb[*field as usize] = value as f32 / 255.;
                picked.set_seen(rgb);
            }
            (Field::Alpha, FieldEdit::Number(value)) => picked.alpha = (value as f32).clamp(0., 1.),
            (Field::Intensity, FieldEdit::Number(value)) => picked.intensity = (value as f32).max(0.),
            _ => return,
        }
        let single = !live && !self.scrub_open;
        if single {
            cx.emit(PickerEvent::Begin);
        }
        self.picked = picked;
        self.changed(cx);
        if !live {
            self.scrub_open = false;
            self.end(cx);
        }
    }
}

impl Focusable for ColorPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ColorPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let seen = self.picked.seen();
        let wheel = self.wheel(cx);
        let alpha_bar = self.with_alpha.then(|| self.alpha_bar(cx));
        let recent = self.recent_row(cx);

        let byte = NumberOptions { min: Some(0.), max: Some(255.), step: Some(0.5), integer: true, ..Default::default() };
        let mut channels = div().flex().gap_1();
        for (index, (field, letter, color)) in
            [(Field::Red, "R", ui::AXIS_X), (Field::Green, "G", ui::AXIS_Y), (Field::Blue, "B", ui::AXIS_Z)].into_iter().enumerate()
        {
            let value = f64::from((seen[index] * 255.).round());
            channels = channels.child(fields::number_field(self, &format!("rgb{index}"), value, Some((letter, rgb(color).into())), byte, field, window, cx));
        }
        let hex = self.picked.hex();
        let hex = fields::text_field(self, "hex", &hex, "#RRGGBB", Field::Hex, window, cx);
        let intensity = NumberOptions { min: Some(0.), max: None, step: Some(0.02), color: false, ..Default::default() };
        let intensity = fields::number_field(self, "intensity", f64::from(self.picked.intensity), None, intensity, Field::Intensity, window, cx);
        let alpha = self.with_alpha.then(|| {
            let options = NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.005), color: false, ..Default::default() };
            fields::number_field(self, "alpha", f64::from(self.picked.alpha), None, options, Field::Alpha, window, cx)
        });
        let label = |text: &'static str| div().w(px(58.)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(text));

        // Previous (top, a click restores it) and current colour, stacked.
        let half = |id: &'static str, color: [f32; 4]| div().id(id).w_full().h(px(28.)).bg(fields::swatch_color(color));
        let compare = div()
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(3.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x555555))
            .child(half("picker-before", self.before).cursor_pointer().tooltip(ui::tooltip(tr("Previous color: click to restore it"))).on_click(cx.listener(|this, _, _, cx| {
                this.cancel_eyedropper(cx);
                this.picked = Picked::from_linear(this.before);
                cx.emit(PickerEvent::Begin);
                // The exact previous value, without going through the conversions.
                cx.emit(PickerEvent::Change(this.before));
                this.end(cx);
                cx.notify();
            })))
            .child(half("picker-after", self.picked.linear()).tooltip(ui::tooltip(tr("New color"))));
        let sampling = self.sampling.is_some();
        let eyedropper = ui::icon_button("picker-eyedropper", "eyedropper", None, sampling, cx.listener(|this, _, _, cx| this.start_eyedropper(cx)))
            .tooltip(ui::tooltip(tr("Pick a color from the screen, the level included (I)")));
        let side = div().flex_1().min_w(px(0.)).flex().flex_col().gap_2().items_center().child(eyedropper).child(compare);

        div()
            .id("color-picker")
            .track_focus(&self.focus)
            .occlude()
            .w(px(WIDTH))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(if sampling { ui::ACCENT } else { 0x4a4a4a }))
            .rounded(px(6.))
            .shadow_lg()
            .text_color(rgb(ui::TEXT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                // While picking, a click elsewhere is the pick, not a close.
                if this.sampling.is_none() {
                    cx.emit(PickerEvent::Close);
                }
            }))
            // While typing in a field, Escape is an action of the field: we catch it first.
            .capture_action(cx.listener(|this, _: &gpui_component::input::Escape, _, cx| {
                cx.stop_propagation();
                if this.sampling.is_some() {
                    return this.cancel_eyedropper(cx);
                }
                cx.emit(PickerEvent::Close);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" => {
                    cx.stop_propagation();
                    if this.sampling.is_some() {
                        return this.cancel_eyedropper(cx);
                    }
                    cx.emit(PickerEvent::Close);
                }
                // I: the eyedropper.
                // Not while typing in one of the fields.
                "i" if !event.keystroke.modifiers.modified() && this.focus.is_focused(window) => {
                    cx.stop_propagation();
                    this.start_eyedropper(cx);
                }
                _ => {}
            }))
            .child(div().flex().gap_2().items_start().child(wheel).child(side))
            .when(sampling, |root| root.child(div().text_xs().text_color(rgb(ui::ACCENT)).child(tr("Click anywhere to pick a color. Esc or right click cancels."))))
            .children(alpha_bar)
            .child(recent)
            .child(channels)
            .child(div().flex().items_center().gap_1().child(label("Hex")).child(hex))
            .children(alpha.map(|alpha| div().flex().items_center().gap_1().child(label("Opacity")).child(alpha)))
            .child(div().flex().items_center().gap_1().child(label("Intensity")).child(intensity))
            .map(|root| {
                // The drag continues outside the picker too.
                let picker = cx.entity().downgrade();
                root.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let moved = picker.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let _ = moved.update(cx, |this, cx| {
                                        if let Some(part) = this.drag {
                                            this.drag_to(part, event.position, cx);
                                        }
                                    });
                                }
                            });
                            let released = picker.clone();
                            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture {
                                    let _ = released.update(cx, |this, cx| {
                                        if this.drag.take().is_some() {
                                            this.end(cx);
                                            cx.notify();
                                        }
                                    });
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .child(fields::scrub_listeners(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_survive_the_round_trip() {
        for rgba in [[1., 0., 0., 1.], [0.16, 0.42, 0.09, 0.5], [0., 0., 0., 1.], [255., 0., 0., 1.], [0.5, 0.5, 0.5, 1.], [2., 1., 0.25, 1.]] {
            let back = Picked::from_linear(rgba).linear();
            for i in 0..4 {
                assert!((back[i] - rgba[i]).abs() <= 1e-3 * rgba[i].max(1.), "{rgba:?} → {back:?}");
            }
        }
        let bright = Picked::from_linear([255., 0., 0., 1.]);
        assert_eq!((bright.intensity, bright.hex().as_str()), (255., "#FF0000"));
    }

    #[test]
    fn the_wheel_starts_red_at_the_top() {
        assert_eq!(hue_at(0., -10.), 0.);
        assert!((hue_at(10., 0.) - 0.25).abs() < 1e-5);
        assert!((hue_at(0., 10.) - 0.5).abs() < 1e-5);
        assert!((hue_at(-10., 0.) - 0.75).abs() < 1e-5);
        // The square fits inside the ring.
        assert!(square_side() * std::f32::consts::FRAC_1_SQRT_2 < WHEEL / 2. - RING);
    }

    #[test]
    fn hex_and_hue() {
        assert_eq!(parse_hex("#ff8000").map(|c| c.map(|x| (x * 255.) as u8)), Some([255, 128, 0]));
        assert_eq!(parse_hex("0f0"), Some([0., 1., 0.]));
        assert!(parse_hex("xyz").is_none() && parse_hex("#12345").is_none() && parse_hex("éàù").is_none());
        // A grey does not lose the chosen hue.
        let mut picked = Picked::from_linear([0., 0., 1., 1.]);
        let hue = picked.hsv[0];
        picked.set_seen([0.2, 0.2, 0.2]);
        assert_eq!(picked.hsv[0], hue);
        // Mid grey on screen is #808080 = 0.216 linear.
        assert!((srgb_to_linear(128. / 255.) - 0.2159).abs() < 1e-3);
    }
}
