//! Il color picker: area saturazione/valore, barra della tinta, alpha, campi
//! RGB (0–255) e hex, intensità, colore di prima e di adesso.
//!
//! I colori del grafo sono lineari; qui si sceglie il colore come si vede a
//! schermo (sRGB), che è quello dell'oggetto senza luci. I valori oltre 1
//! (più luminosi del bianco, per le superfici che emettono luce) sono un
//! colore normale per un'intensità.
//!
//! Non tocca il documento: emette [`PickerEvent`] e chi lo ospita scrive il
//! valore. Un trascinamento intero è fra un `Begin` e un `End`: un solo passo
//! di annulla.

use super::fields::{self, FieldEdit, FieldHost, Fields, NumberOptions};
use crate::i18n::tr;
use crate::ui;
use gpui::{
    AnyElement, App, Background, Bounds, Context, DispatchPhase, EventEmitter, FocusHandle, Focusable, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Render, Rgba, Window, canvas, div, linear_color_stop, linear_gradient, prelude::*, px, relative, rgb,
};
use std::cell::Cell;
use std::rc::Rc;

const WIDTH: f32 = 248.;
const AREA_HEIGHT: f32 = 160.;
const BAR: f32 = 16.;

#[derive(Clone, Debug, PartialEq)]
pub enum PickerEvent {
    /// Comincia una modifica (un trascinamento o un valore scritto).
    Begin,
    /// Il colore nuovo, RGBA lineare.
    Change([f32; 4]),
    End,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Area,
    Hue,
    Alpha,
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

/// Il colore scelto: tinta, saturazione e valore di ciò che si vede (sRGB),
/// più l'intensità e l'alpha.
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

/// "#RRGGBB", "RRGGBB" o "RGB" in componenti da 0 a 1.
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
            // Sei decimali: i valori tornano uguali dopo un giro (255 resta 255).
            (srgb_to_linear(x) * self.intensity * 1e6).round() / 1e6
        });
        [c[0], c[1], c[2], self.alpha]
    }

    fn hex(&self) -> String {
        let c = self.seen().map(|x| (x * 255.).round() as u8);
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    }

    /// Cambia il colore visto tenendo la tinta quando il nuovo è un grigio:
    /// altrimenti passando dal nero la barra della tinta salterebbe al rosso.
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
    /// Dove stanno area, tinta e alpha nella finestra.
    bounds: [Rc<Cell<Bounds<Pixels>>>; 3],
    fields: Fields<Field>,
    /// Un campo numerico è in trascinamento: il `Begin` è già partito.
    scrub_open: bool,
}

impl EventEmitter<PickerEvent> for ColorPicker {}

impl ColorPicker {
    pub fn new(value: [f32; 4], with_alpha: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            // Un 255, 0, 0 è un rosso scritto in 0–255, non una luce: scegliendo
            // un altro colore si torna nella scala giusta.
            picked: Picked::from_linear(fields::from_bytes(value).unwrap_or(value)),
            before: value,
            with_alpha,
            drag: None,
            bounds: Default::default(),
            fields: Fields::default(),
            scrub_open: false,
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(PickerEvent::Change(self.picked.linear()));
        cx.notify();
    }

    fn drag_to(&mut self, part: Part, position: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = self.bounds[part as usize].get();
        let x = (f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.)).clamp(0., 1.);
        let y = (f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height).max(1.)).clamp(0., 1.);
        match part {
            Part::Area => {
                self.picked.hsv[1] = x;
                self.picked.hsv[2] = 1. - y;
            }
            // L'ultimo punto della barra è di nuovo il rosso dell'inizio.
            Part::Hue => self.picked.hsv[0] = x.min(0.9999),
            Part::Alpha => self.picked.alpha = x,
        }
        self.changed(cx);
    }

    fn bar(&self, part: Part, layers: Vec<AnyElement>, at: f32, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(("picker-bar", part as usize))
            .relative()
            .w_full()
            .h(px(BAR))
            .rounded(px(3.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x555555))
            .flex()
            .children(layers)
            .child(self.tracker(part))
            .child(div().absolute().top_0().bottom_0().left(relative(at.clamp(0., 1.))).ml(px(-2.)).w(px(4.)).bg(rgb(0xffffff)).border_1().border_color(rgb(0x000000)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| this.press(part, event.position, cx)))
            .into_any_element()
    }

    fn tracker(&self, part: Part) -> impl IntoElement + use<> {
        let cell = self.bounds[part as usize].clone();
        canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    }

    fn press(&mut self, part: Part, position: Point<Pixels>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.drag = Some(part);
        cx.emit(PickerEvent::Begin);
        self.drag_to(part, position, cx);
    }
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

    fn begin_scrub(&mut self, _: &Field, cx: &mut Context<Self>) {
        self.scrub_open = true;
        cx.emit(PickerEvent::Begin);
    }

    fn apply_field(&mut self, field: &Field, edit: FieldEdit, live: bool, _: &mut Window, cx: &mut Context<Self>) {
        let mut picked = self.picked;
        match (field, edit) {
            (Field::Hex, FieldEdit::Text(text)) => match parse_hex(&text) {
                Some(rgb) => picked.set_seen(rgb),
                // Testo non valido: la casella torna al colore di prima.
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
            cx.emit(PickerEvent::End);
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
        let hue = opaque(hsv_to_rgb([self.picked.hsv[0], 1., 1.]));
        let seen = self.picked.seen();
        let white = gpui::white();
        let black = gpui::black();

        // Saturazione in orizzontale (bianco → tinta), valore in verticale (→ nero).
        let area = div()
            .id("picker-area")
            .relative()
            .w_full()
            .h(px(AREA_HEIGHT))
            .rounded(px(3.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x555555))
            .bg(horizontal(white, hue))
            .child(div().absolute().top_0().left_0().size_full().bg(linear_gradient(180., linear_color_stop(black.opacity(0.), 0.), linear_color_stop(black, 1.))))
            .child(self.tracker(Part::Area))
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
            )
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(Part::Area, event.position, cx)));

        let rainbow = (0..6)
            .map(|i| {
                let stop = |i: i32| opaque(hsv_to_rgb([i as f32 / 6., 1., 1.]));
                div().flex_1().h_full().bg(horizontal(stop(i), stop(i + 1))).into_any_element()
            })
            .collect();
        let hue_bar = self.bar(Part::Hue, rainbow, self.picked.hsv[0], cx);
        let alpha_bar = self.with_alpha.then(|| {
            let fade = div()
                .size_full()
                .bg(gpui::checkerboard(rgb(0x808080), 6.))
                .child(div().size_full().bg(horizontal(opaque(seen).opacity(0.), opaque(seen))))
                .into_any_element();
            self.bar(Part::Alpha, vec![fade], self.picked.alpha, cx)
        });

        let byte = NumberOptions { min: Some(0.), max: Some(255.), step: Some(0.5), color: false };
        let mut channels = div().flex().gap_1();
        for (index, (field, letter, color)) in
            [(Field::Red, "R", ui::AXIS_X), (Field::Green, "G", ui::AXIS_Y), (Field::Blue, "B", ui::AXIS_Z)].into_iter().enumerate()
        {
            let value = f64::from((seen[index] * 255.).round());
            channels = channels.child(fields::number_field(self, &format!("rgb{index}"), value, Some((letter, rgb(color).into())), byte, field, window, cx));
        }
        let hex = self.picked.hex();
        let hex = fields::text_field(self, "hex", &hex, "#RRGGBB", Field::Hex, window, cx);
        let intensity = NumberOptions { min: Some(0.), max: None, step: Some(0.02), color: false };
        let intensity = fields::number_field(self, "intensity", f64::from(self.picked.intensity), None, intensity, Field::Intensity, window, cx);
        let alpha = self.with_alpha.then(|| {
            let options = NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.005), color: false };
            fields::number_field(self, "alpha", f64::from(self.picked.alpha), None, options, Field::Alpha, window, cx)
        });
        let label = |text: &'static str| div().w(px(58.)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(text));

        let half = |id: &'static str, color: [f32; 4]| div().id(id).flex_1().h(px(26.)).bg(fields::swatch_color(color));
        let compare = div()
            .flex()
            .rounded(px(3.))
            .overflow_hidden()
            .border_1()
            .border_color(rgb(0x555555))
            // Un click sul colore di prima lo rimette.
            .child(half("picker-before", self.before).cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                this.picked = Picked::from_linear(this.before);
                cx.emit(PickerEvent::Begin);
                // Il valore esatto di prima, senza passare dalle conversioni.
                cx.emit(PickerEvent::Change(this.before));
                cx.emit(PickerEvent::End);
                cx.notify();
            })))
            .child(half("picker-after", self.picked.linear()));

        let dragging = self.drag.is_some();
        let scrubbing = self.fields.scrubbing();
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
            .border_color(rgb(0x4a4a4a))
            .rounded(px(6.))
            .shadow_lg()
            .text_color(rgb(ui::TEXT))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Close)))
            // Mentre si scrive in un campo Escape è un'azione del campo: la si prende prima.
            .capture_action(cx.listener(|_, _: &gpui_component::input::Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(PickerEvent::Close);
            }))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(PickerEvent::Close);
                }
            }))
            .child(area)
            .child(hue_bar)
            .children(alpha_bar)
            .child(compare)
            .child(channels)
            .child(div().flex().items_center().gap_1().child(label("Hex")).child(hex))
            .children(alpha.map(|alpha| div().flex().items_center().gap_1().child(label("Opacity")).child(alpha)))
            .child(div().flex().items_center().gap_1().child(label("Intensity")).child(intensity))
            .when(dragging, |root| {
                // Il trascinamento continua anche fuori dal picker.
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
                                            cx.emit(PickerEvent::End);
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
            .when(scrubbing, |root| root.child(fields::scrub_listeners(cx)))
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
    fn hex_and_hue() {
        assert_eq!(parse_hex("#ff8000").map(|c| c.map(|x| (x * 255.) as u8)), Some([255, 128, 0]));
        assert_eq!(parse_hex("0f0"), Some([0., 1., 0.]));
        assert!(parse_hex("xyz").is_none() && parse_hex("#12345").is_none() && parse_hex("éàù").is_none());
        // Un grigio non fa perdere la tinta scelta.
        let mut picked = Picked::from_linear([0., 0., 1., 1.]);
        let hue = picked.hsv[0];
        picked.set_seen([0.2, 0.2, 0.2]);
        assert_eq!(picked.hsv[0], hue);
        // Il grigio medio a schermo è #808080 = 0,216 lineare.
        assert!((srgb_to_linear(128. / 255.) - 0.2159).abs() < 1e-3);
    }
}
