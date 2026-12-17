//! The number field of the editor, modeled on Unreal's: it is
//! dragged right or left (Shift fine step, Ctrl coarse), a click
//! without dragging opens it for typing.
//!
//! With a range (min and max) behind the number there is a white bar that
//! fills up: from the left, or from zero when the range goes both below and
//! above zero. While dragging, the bar follows the mouse. Angles have a
//! small dial with the slice of the angle.
//!
//! Only the look and the drag math are here: the state (which
//! field is being dragged, the text box) is kept by whoever hosts the field
//! (the Details panel, `material::fields`).

use crate::ui;
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Div, ElementId, Hsla, Modifiers, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, SharedString,
    Stateful, Window, canvas, div, point, prelude::*, px, relative, rgb,
};
use std::cell::Cell;
use std::rc::Rc;

/// Height of the fields of a property row (numbers, text, choices).
pub const FIELD_HEIGHT: f32 = 22.;
pub const FIELD_RADIUS: f32 = 3.;
pub const BORDER: u32 = 0x363636;
const BORDER_HOVER: u32 = 0x5e5e5e;
/// Pixels of movement before a click becomes a drag.
pub const SCRUB_THRESHOLD: f32 = 3.;

/// What is drawn behind or next to the number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Gauge {
    #[default]
    None,
    /// A bar between `min` and `max`. `power` > 1 gives more room to small values.
    Bar { min: f64, max: f64, power: f64 },
    /// An angle in degrees: the dial with the slice.
    Angle,
}

impl Gauge {
    /// The bar, if the range is complete and not empty.
    pub fn bar(min: Option<f64>, max: Option<f64>, power: f64) -> Self {
        match (min, max) {
            (Some(min), Some(max)) if min.is_finite() && max.is_finite() && max > min => {
                Gauge::Bar { min, max, power: if power > 0. { power } else { 1. } }
            }
            _ => Gauge::None,
        }
    }

    /// Where `value` is in the bar, from 0 to 1.
    pub fn position(self, value: f64) -> Option<f64> {
        let Gauge::Bar { min, max, power } = self else { return None };
        Some(((value - min) / (max - min)).clamp(0., 1.).powf(1. / power))
    }

    /// The value at position `t` of the bar.
    pub fn value_at(self, t: f64) -> Option<f64> {
        let Gauge::Bar { min, max, power } = self else { return None };
        Some(min + (max - min) * t.clamp(0., 1.).powf(power))
    }

    /// Where the fill starts: zero, if it is inside the range.
    fn origin(self) -> Option<f64> {
        match self {
            Gauge::Bar { min, max, .. } if min < 0. && max > 0. => self.position(0.),
            Gauge::Bar { .. } => Some(0.),
            _ => None,
        }
    }
}

/// How a field is shown.
pub struct NumberLook {
    /// The number already written (see [`format`]).
    pub text: SharedString,
    pub value: f64,
    /// The axis letter (X, Y, Z, R…) or a short label (Min, Max), with its color.
    pub axis: Option<(SharedString, Hsla)>,
    pub gauge: Gauge,
    /// The unit, written in gray after the number ("°", "s", "%").
    pub unit: Option<SharedString>,
    /// The field is being dragged.
    pub active: bool,
}

/// The number to show: the decimals that are needed, at least one if it is not an integer
/// (like Unreal: "1.0", "0.25", "-12.5"), without the "-0".
pub fn format(value: f64, integer: bool) -> String {
    format_with(value, if integer { 0 } else { 4 })
}

/// Like [`format`], with at most `decimals` decimals (0: an integer).
pub fn format_with(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if decimals == 0 {
        let rounded = value.round();
        return if rounded == 0. { "0".to_owned() } else { format!("{rounded}") };
    }
    // Above a thousand the decimals are noise.
    let decimals = if value.abs() >= 100_000. { 1 } else if value.abs() >= 1000. { decimals.min(2) } else { decimals };
    let text = format!("{value:.decimals$}");
    let mut text = text.trim_end_matches('0').to_owned();
    if text.ends_with('.') {
        text.push('0');
    }
    if text == "-0.0" { "0.0".to_owned() } else { text }
}

/// The text written by the user as a number: accepts the decimal comma.
pub fn parse(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('°').trim().replace(',', ".");
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// What the user typed in a numeric field: a number or an expression
/// (`2*3+1`, `+=0.5`, `x*2`; see [`crate::number_expr`]). `current` is the
/// value of the field, `vars` the other components of the same vector.
pub fn evaluate(text: &str, current: f64, vars: &[(&str, f64)]) -> Option<f64> {
    crate::number_expr::evaluate(text, current, vars)
}

/// A key pressed in a numeric field open for typing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditKey {
    /// Tab: the value is kept and the next field opens.
    Next,
    /// Shift+Tab: the value is kept and the previous field opens.
    Previous,
    /// Up (+1) or Down (-1): the value goes one step up or down and is kept.
    /// Shift makes the step ten times smaller, Ctrl ten times larger.
    Step(f64),
    /// Escape: the typing is dropped.
    Cancel,
    /// A click outside the field: the value is kept.
    ClickOutside,
}

/// The step of the arrow keys: `base`, ten times smaller with Shift, larger with Ctrl.
pub fn arrow_step(base: f64, modifiers: &Modifiers) -> f64 {
    base * if modifiers.shift { 0.1 } else { 1. } * if modifiers.control { 10. } else { 1. }
}

/// The value after an arrow key: `value` moved by `direction * step`, rounded
/// like a dragged value and kept inside the limits.
pub fn stepped(value: f64, direction: f64, step: f64, min: Option<f64>, max: Option<f64>, integer: bool) -> f64 {
    let mut value = value + direction * step;
    if integer {
        value = value.round();
    }
    if let Some(min) = min {
        value = value.max(min);
    }
    if let Some(max) = max {
        value = value.min(max);
    }
    if value.abs() < 1e6 { (value * 10_000.).round() / 10_000. } else { value.round() }
}

/// The keys of a numeric field open for typing, as in Unreal: Enter keeps
/// the value (the text box already does it), Tab and Shift+Tab keep it and
/// move to the next field, the arrows step it, a click outside keeps it,
/// Escape drops the typing. `field` wraps the text box.
pub fn editing_keys(field: Div, on_key: impl Fn(EditKey, &mut Window, &mut App) + 'static) -> Div {
    use gpui_component::input::{Escape, IndentInline, MoveDown, MoveUp, OutdentInline};
    let on_key = Rc::new(on_key);
    let key = |key: EditKey, on_key: &Rc<dyn Fn(EditKey, &mut Window, &mut App)>| {
        let on_key = on_key.clone();
        move |window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            on_key(key, window, cx);
        }
    };
    let on_key: Rc<dyn Fn(EditKey, &mut Window, &mut App)> = on_key;
    let (next, previous, up, down, cancel) = (
        key(EditKey::Next, &on_key),
        key(EditKey::Previous, &on_key),
        key(EditKey::Step(1.), &on_key),
        key(EditKey::Step(-1.), &on_key),
        key(EditKey::Cancel, &on_key),
    );
    let outside = on_key.clone();
    field
        // In the capture phase: before the text box, which would indent or
        // move the caret.
        .capture_action(move |_: &IndentInline, window, cx| next(window, cx))
        .capture_action(move |_: &OutdentInline, window, cx| previous(window, cx))
        .capture_action(move |_: &MoveUp, window, cx| up(window, cx))
        .capture_action(move |_: &MoveDown, window, cx| down(window, cx))
        .capture_action(move |_: &Escape, window, cx| cancel(window, cx))
        .on_mouse_down_out(move |_, window, cx| outside(EditKey::ClickOutside, window, cx))
}

/// The field. `on_press` receives the mouse press and the width of the
/// field in pixels: it is needed so the bar follows the mouse while dragging.
pub fn number_box(id: impl Into<ElementId>, look: NumberLook, on_press: impl Fn(&MouseDownEvent, f32, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    let measured = Rc::new(Cell::new(0f32));
    let measure = measured.clone();
    let NumberLook { text, value, axis, gauge, unit, active } = look;

    // The field does not clip its children (so its minimum width is that of the
    // number): the bar and the strip have their own rounded corners.
    let inner = px(FIELD_RADIUS - 1.);
    let fill = gauge.position(value).zip(gauge.origin()).map(|(at, origin)| {
        let (from, to) = if at < origin { (at, origin) } else { (origin, at) };
        let (from, to) = (from as f32, to as f32);
        let (left, right) = (from <= 0.001, to >= 0.999);
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(from))
            .w(relative(to - from))
            .when(left, |this| this.rounded_l(inner))
            .when(right, |this| this.rounded_r(inner))
            .bg(ui::with_alpha(0xffffff, if active { 0.16 } else { 0.10 }))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .when(left, |this| this.rounded_bl(inner))
                    .when(right, |this| this.rounded_br(inner))
                    .bg(ui::with_alpha(0xffffff, if active { 1. } else { 0.78 })),
            )
    });
    // The zero of a bar that goes both below and above.
    let zero = match gauge {
        Gauge::Bar { min, max, .. } if min < 0. && max > 0. => gauge.position(0.),
        _ => None,
    }
    .map(|at| div().absolute().top(px(3.)).bottom(px(3.)).left(relative(at as f32)).w(px(1.)).bg(ui::with_alpha(0xffffff, 0.28)));
    let dial = (gauge == Gauge::Angle).then(|| {
        canvas(|_, _, _| {}, move |bounds, _, window, _| paint_dial(bounds, value, window)).size(px(14.)).flex_none()
    });
    // The colored strip on the left, like Unreal 5: for X, Y, Z (or R, G,
    // B) the color is enough; the longer labels (Min, Max) are written.
    let short = axis.as_ref().is_some_and(|(label, _)| label.chars().count() == 1);
    let strip = axis.as_ref().filter(|_| short).map(|(_, color)| div().absolute().left_0().top_0().bottom_0().w(px(3.)).rounded_l(inner).bg(*color));
    let letter = axis.filter(|(label, _)| label.chars().count() > 1).map(|(label, color)| div().flex_none().text_color(color).child(label));

    div()
        .id(id)
        .relative()
        .flex_grow(1.)
        .flex_shrink(1.)
        .flex_basis(px(0.))
        .h(px(FIELD_HEIGHT))
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(if strip.is_some() { 8. } else { 6. }))
        .pr(px(5.))
        .rounded(px(FIELD_RADIUS))
        .bg(rgb(ui::INPUT_BG))
        .border_1()
        .border_color(rgb(if active { ui::ACCENT } else { BORDER }))
        .hover(|this| this.border_color(rgb(BORDER_HOVER)))
        .cursor(CursorStyle::ResizeLeftRight)
        .text_xs()
        .child(canvas(move |bounds, _, _| measure.set(f32::from(bounds.size.width)), |_, _, _, _| {}).absolute().size_full())
        .children(fill)
        .children(zero)
        .children(strip)
        .children(letter)
        .children(dial)
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(1.))
                .whitespace_nowrap()
                .child(div().text_color(rgb(0xe6e6e6)).child(text))
                .children(unit.map(|unit| div().text_color(rgb(ui::TEXT_DIM)).child(unit))),
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            on_press(event, measured.get(), window, cx);
        })
}

/// The dial of an angle: the circle, the slice from 0° (on the right) toward
/// the top for positive angles, toward the bottom for negative ones, and the hand.
fn paint_dial(bounds: Bounds<Pixels>, degrees: f64, window: &mut Window) {
    let center = bounds.center();
    let radius = f32::from(bounds.size.width.min(bounds.size.height)) / 2. - 0.5;
    let at = |angle: f32, r: f32| -> Point<Pixels> { point(center.x + px(r * angle.cos()), center.y - px(r * angle.sin())) };
    let mut circle = PathBuilder::stroke(px(1.));
    let ring: Vec<_> = (0..32).map(|i| at(i as f32 / 32. * std::f32::consts::TAU, radius)).collect();
    circle.add_polygon(&ring, true);
    if let Ok(path) = circle.build() {
        window.paint_path(path, ui::with_alpha(0xffffff, 0.35));
    }
    let sweep = (degrees as f32).clamp(-360., 360.).to_radians();
    if sweep.abs() > 0.001 {
        let steps = ((sweep.abs() / 0.15).ceil() as usize).max(2);
        let mut slice = PathBuilder::fill();
        slice.move_to(center);
        for step in 0..=steps {
            slice.line_to(at(sweep * step as f32 / steps as f32, radius));
        }
        slice.close();
        if let Ok(path) = slice.build() {
            window.paint_path(path, ui::with_alpha(0xffffff, 0.55));
        }
    }
    let mut hand = PathBuilder::stroke(px(1.5));
    hand.move_to(center);
    hand.line_to(at(sweep, radius));
    if let Ok(path) = hand.build() {
        window.paint_path(path, rgb(0xffffff));
    }
}

/// The parameters of a drag, fixed at the press.
#[derive(Clone, Copy, Debug)]
pub struct DragSpec {
    pub start: f64,
    /// Width of the field in pixels (for the bar).
    pub width: f32,
    pub gauge: Gauge,
    /// How much the value changes per pixel, without a bar.
    pub step: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The value goes in multiples of `snap`.
    pub snap: Option<f64>,
    pub integer: bool,
}

/// The step per pixel of a field without a bar: smaller for small values.
pub fn free_step(start: f64) -> f64 {
    10f64.powf(start.abs().max(1.).log10().floor() - 2.)
}

/// The value after `dx` pixels of dragging.
pub fn dragged(spec: &DragSpec, dx: f32, modifiers: &Modifiers) -> f64 {
    let fine = if modifiers.shift { 0.1 } else { 1. };
    let coarse = if modifiers.control { 10. } else { 1. };
    // With the bar the drag follows it, as long as the value fits inside it
    // (a number written beyond the maximum is dragged like the others).
    let along_bar = match spec.gauge {
        Gauge::Bar { min, max, .. } if spec.width > 8. && (min..=max).contains(&spec.start) => {
            let start = spec.gauge.position(spec.start).unwrap_or(0.);
            spec.gauge.value_at(start + f64::from(dx / spec.width) * fine)
        }
        _ => None,
    };
    let mut value = along_bar.unwrap_or_else(|| spec.start + f64::from(dx) * spec.step * fine * coarse);
    if along_bar.is_some() && spec.snap.is_none() {
        // Along the bar every pixel is worth a lot: three significant digits are enough.
        let digits = match value.abs() {
            x if x < 1. => 1000.,
            x if x < 10. => 100.,
            x if x < 100. => 10.,
            _ => 1.,
        };
        value = (value * digits).round() / digits;
    }
    if let Some(snap) = spec.snap.filter(|snap| *snap > 0.) {
        let origin = spec.min.unwrap_or(0.);
        value = origin + ((value - origin) / snap).round() * snap;
    }
    if spec.integer {
        value = value.round();
    }
    if let Some(min) = spec.min {
        value = value.max(min);
    }
    if let Some(max) = spec.max {
        value = value.min(max);
    }
    // No trailing digits in the files.
    if value.abs() < 1e6 { (value * 10_000.).round() / 10_000. } else { value.round() }
}

/// A read-only field with the same look (for computed values).
pub fn read_only(text: impl Into<SharedString>) -> AnyElement {
    div()
        .flex_1()
        .h(px(FIELD_HEIGHT))
        .flex()
        .items_center()
        .px(px(7.))
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .overflow_hidden()
        .whitespace_nowrap()
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(start: f64, gauge: Gauge) -> DragSpec {
        DragSpec { start, width: 100., gauge, step: 0.01, min: None, max: None, snap: None, integer: false }
    }

    #[test]
    fn numbers_read_like_unreal() {
        assert_eq!(format(1., false), "1.0");
        assert_eq!(format(0.25, false), "0.25");
        assert_eq!(format(-0.00001, false), "0.0");
        assert_eq!(format(1.234_56, false), "1.2346");
        assert_eq!(format(12_345.678, false), "12345.68");
        assert_eq!(format(3.6, true), "4");
        assert_eq!(format(-0.2, true), "0");
        assert_eq!(format_with(-63.434_948, 2), "-63.43");
        assert_eq!(parse(" 1,5 "), Some(1.5));
        assert_eq!(parse("90°"), Some(90.));
        assert_eq!(parse("abc"), None);
    }

    #[test]
    fn the_bar_fills_from_zero_when_the_range_crosses_it() {
        let unit = Gauge::bar(Some(0.), Some(1.), 1.);
        assert_eq!(unit.origin(), Some(0.));
        assert_eq!(unit.position(0.25), Some(0.25));
        let both = Gauge::bar(Some(-1.), Some(1.), 1.);
        assert_eq!(both.origin(), Some(0.5));
        assert_eq!(both.position(-1.), Some(0.));
        assert_eq!(Gauge::bar(Some(0.), None, 1.), Gauge::None);
        assert_eq!(Gauge::bar(Some(1.), Some(1.), 1.), Gauge::None);
    }

    #[test]
    fn dragging_a_bar_follows_the_mouse() {
        let bar = Gauge::bar(Some(0.), Some(10.), 1.);
        let none = Modifiers::default();
        assert_eq!(dragged(&spec(5., bar), 10., &none), 6.);
        assert_eq!(dragged(&spec(5., bar), 500., &none), 10.);
        // Beyond the maximum (written by hand) it is dragged with the free step.
        assert_eq!(dragged(&spec(20., bar), 100., &none), 21.);
        let snapped = DragSpec { snap: Some(0.5), min: Some(0.), ..spec(5., bar) };
        assert_eq!(dragged(&snapped, 7., &none), 5.5);
        assert_eq!(dragged(&DragSpec { integer: true, ..spec(1., Gauge::None) }, 60., &none), 2.);
    }

    #[test]
    fn the_free_step_follows_the_magnitude() {
        assert!((free_step(0.3) - 0.01).abs() < 1e-9);
        assert!((free_step(42.) - 0.1).abs() < 1e-9);
        assert!((free_step(-250.) - 1.).abs() < 1e-9);
    }
}
