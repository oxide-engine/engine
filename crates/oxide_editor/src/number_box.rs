//! Il campo numerico dell'editor, sul modello di quello di Unreal: si
//! trascina a destra o a sinistra (Shift passo fine, Ctrl grosso), un click
//! senza trascinare lo apre alla scrittura.
//!
//! Con un intervallo (min e max) dietro al numero c'è una barra bianca che si
//! riempie: da sinistra, o dallo zero quando l'intervallo va sia sotto sia
//! sopra lo zero. Trascinando, la barra segue il mouse. Gli angoli hanno un
//! piccolo quadrante con la fetta dell'angolo.
//!
//! Qui ci sono solo l'aspetto e i conti del trascinamento: lo stato (quale
//! campo si trascina, la casella di testo) lo tiene chi ospita il campo
//! (il pannello Details, `material::fields`).

use crate::ui;
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Div, ElementId, Hsla, Modifiers, MouseButton, MouseDownEvent, PathBuilder, Pixels, Point, SharedString,
    Stateful, Window, canvas, div, point, prelude::*, px, relative, rgb,
};
use std::cell::Cell;
use std::rc::Rc;

/// Altezza dei campi di una riga di proprietà (numeri, testo, scelte).
pub const FIELD_HEIGHT: f32 = 22.;
pub const FIELD_RADIUS: f32 = 3.;
pub const BORDER: u32 = 0x363636;
const BORDER_HOVER: u32 = 0x5e5e5e;
/// Pixel di movimento prima che un click diventi un trascinamento.
pub const SCRUB_THRESHOLD: f32 = 3.;

/// Che cosa si disegna dietro o accanto al numero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Gauge {
    #[default]
    None,
    /// Una barra fra `min` e `max`. `power` > 1 dà più spazio ai valori piccoli.
    Bar { min: f64, max: f64, power: f64 },
    /// Un angolo in gradi: il quadrante con la fetta.
    Angle,
}

impl Gauge {
    /// La barra, se l'intervallo è completo e non vuoto.
    pub fn bar(min: Option<f64>, max: Option<f64>, power: f64) -> Self {
        match (min, max) {
            (Some(min), Some(max)) if min.is_finite() && max.is_finite() && max > min => {
                Gauge::Bar { min, max, power: if power > 0. { power } else { 1. } }
            }
            _ => Gauge::None,
        }
    }

    /// Dove sta `value` nella barra, da 0 a 1.
    pub fn position(self, value: f64) -> Option<f64> {
        let Gauge::Bar { min, max, power } = self else { return None };
        Some(((value - min) / (max - min)).clamp(0., 1.).powf(1. / power))
    }

    /// Il valore nella posizione `t` della barra.
    pub fn value_at(self, t: f64) -> Option<f64> {
        let Gauge::Bar { min, max, power } = self else { return None };
        Some(min + (max - min) * t.clamp(0., 1.).powf(power))
    }

    /// Da dove parte il riempimento: lo zero, se sta dentro l'intervallo.
    fn origin(self) -> Option<f64> {
        match self {
            Gauge::Bar { min, max, .. } if min < 0. && max > 0. => self.position(0.),
            Gauge::Bar { .. } => Some(0.),
            _ => None,
        }
    }
}

/// Come si mostra un campo.
pub struct NumberLook {
    /// Il numero già scritto (vedi [`format`]).
    pub text: SharedString,
    pub value: f64,
    /// La lettera dell'asse (X, Y, Z, R…) o un'etichetta corta (Min, Max), col suo colore.
    pub axis: Option<(SharedString, Hsla)>,
    pub gauge: Gauge,
    /// L'unità, scritta in grigio dopo il numero ("°", "s", "%").
    pub unit: Option<SharedString>,
    /// Il campo si sta trascinando.
    pub active: bool,
}

/// Il numero da mostrare: i decimali che servono, almeno uno se non è intero
/// (come Unreal: "1.0", "0.25", "-12.5"), senza il "-0".
pub fn format(value: f64, integer: bool) -> String {
    format_with(value, if integer { 0 } else { 4 })
}

/// Come [`format`], con al più `decimals` decimali (0: un intero).
pub fn format_with(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if decimals == 0 {
        let rounded = value.round();
        return if rounded == 0. { "0".to_owned() } else { format!("{rounded}") };
    }
    // Sopra mille i decimali sono rumore.
    let decimals = if value.abs() >= 100_000. { 1 } else if value.abs() >= 1000. { decimals.min(2) } else { decimals };
    let text = format!("{value:.decimals$}");
    let mut text = text.trim_end_matches('0').to_owned();
    if text.ends_with('.') {
        text.push('0');
    }
    if text == "-0.0" { "0.0".to_owned() } else { text }
}

/// Il testo scritto dall'utente come numero: accetta la virgola decimale.
pub fn parse(text: &str) -> Option<f64> {
    let text = text.trim().trim_end_matches('°').trim().replace(',', ".");
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// Il campo. `on_press` riceve la pressione del mouse e la larghezza del
/// campo in pixel: serve perché trascinando la barra segua il mouse.
pub fn number_box(id: impl Into<ElementId>, look: NumberLook, on_press: impl Fn(&MouseDownEvent, f32, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    let measured = Rc::new(Cell::new(0f32));
    let measure = measured.clone();
    let NumberLook { text, value, axis, gauge, unit, active } = look;

    // Il campo non taglia i figli (così la sua larghezza minima è quella del
    // numero): la barra e la striscia hanno i loro angoli arrotondati.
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
    // Lo zero di una barra che va sia sotto sia sopra.
    let zero = match gauge {
        Gauge::Bar { min, max, .. } if min < 0. && max > 0. => gauge.position(0.),
        _ => None,
    }
    .map(|at| div().absolute().top(px(3.)).bottom(px(3.)).left(relative(at as f32)).w(px(1.)).bg(ui::with_alpha(0xffffff, 0.28)));
    let dial = (gauge == Gauge::Angle).then(|| {
        canvas(|_, _, _| {}, move |bounds, _, window, _| paint_dial(bounds, value, window)).size(px(14.)).flex_none()
    });
    // La striscia colorata a sinistra, come Unreal 5: per X, Y, Z (o R, G,
    // B) basta il colore; le etichette più lunghe (Min, Max) si scrivono.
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

/// Il quadrante di un angolo: il cerchio, la fetta da 0° (a destra) verso
/// l'alto per gli angoli positivi, verso il basso per i negativi, e la lancetta.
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

/// I parametri di un trascinamento, fissati alla pressione.
#[derive(Clone, Copy, Debug)]
pub struct DragSpec {
    pub start: f64,
    /// Larghezza del campo in pixel (per la barra).
    pub width: f32,
    pub gauge: Gauge,
    /// Di quanto cambia il valore per pixel, senza barra.
    pub step: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Il valore va a multipli di `snap`.
    pub snap: Option<f64>,
    pub integer: bool,
}

/// Il passo per pixel di un campo senza barra: più piccolo per i valori piccoli.
pub fn free_step(start: f64) -> f64 {
    10f64.powf(start.abs().max(1.).log10().floor() - 2.)
}

/// Il valore dopo `dx` pixel di trascinamento.
pub fn dragged(spec: &DragSpec, dx: f32, modifiers: &Modifiers) -> f64 {
    let fine = if modifiers.shift { 0.1 } else { 1. };
    let coarse = if modifiers.control { 10. } else { 1. };
    // Con la barra il trascinamento la segue, finché il valore ci sta dentro
    // (un numero scritto oltre il massimo si trascina come gli altri).
    let along_bar = match spec.gauge {
        Gauge::Bar { min, max, .. } if spec.width > 8. && (min..=max).contains(&spec.start) => {
            let start = spec.gauge.position(spec.start).unwrap_or(0.);
            spec.gauge.value_at(start + f64::from(dx / spec.width) * fine)
        }
        _ => None,
    };
    let mut value = along_bar.unwrap_or_else(|| spec.start + f64::from(dx) * spec.step * fine * coarse);
    if along_bar.is_some() && spec.snap.is_none() {
        // Lungo la barra ogni pixel vale tanto: tre cifre significative bastano.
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
    // Niente code di cifre nei file.
    if value.abs() < 1e6 { (value * 10_000.).round() / 10_000. } else { value.round() }
}

/// Un campo di sola lettura con lo stesso aspetto (per i valori calcolati).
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
        // Oltre il massimo (scritto a mano) si trascina col passo libero.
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
