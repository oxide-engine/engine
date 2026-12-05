//! I campi di modifica dell'editor dei materiali: numeri (trascinabili come
//! nel pannello Details: click e trascina, Shift fine, Ctrl grosso; un click
//! senza trascinare apre la casella di testo), testo, e i valori dei grafi
//! (`Value`: scalari, vettori, colori, bool, texture).
//!
//! Chi li ospita ([`FieldHost`]) riceve le modifiche con il bersaglio che
//! aveva indicato disegnando il campo: durante un trascinamento con
//! `live = true`, alla fine con `live = false` (un solo passo di annulla).

use crate::number_box::{self, DragSpec, FIELD_HEIGHT, FIELD_RADIUS, Gauge, NumberLook, SCRUB_THRESHOLD};
use crate::ui;
use gpui::{
    AnyElement, Context, DispatchPhase, Entity, Focusable as _, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Subscription,
    Window, canvas, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_render::material_graph::core::Value;
use std::collections::HashMap;

/// Che cosa l'utente ha scritto o trascinato.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldEdit {
    Number(f64),
    Text(String),
}

pub trait FieldHost: Sized + 'static {
    type Target: Clone + 'static;

    fn fields(&mut self) -> &mut Fields<Self::Target>;

    /// Applica una modifica. `live` durante un trascinamento.
    fn apply_field(&mut self, target: &Self::Target, edit: FieldEdit, live: bool, window: &mut Window, cx: &mut Context<Self>);

    /// Un click sul campione di un colore: chi ospita apre il color picker.
    fn open_color(&mut self, _target: &Self::Target, _value: &Value, _at: gpui::Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Un trascinamento comincia: è il momento di salvare lo stato per l'annulla.
    fn begin_scrub(&mut self, _target: &Self::Target, _cx: &mut Context<Self>) {}
}

struct Binding<T> {
    target: T,
    text: String,
    value: f64,
    numeric: bool,
    options: NumberOptions,
}

struct Scrub<T> {
    key: String,
    target: T,
    start_x: Pixels,
    spec: DragSpec,
    current: f64,
    moved: bool,
}

pub struct Fields<T> {
    inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    bindings: HashMap<String, Binding<T>>,
    scrub: Option<Scrub<T>>,
    /// Il campo numerico aperto come casella di testo.
    editing: Option<String>,
}

impl<T> Default for Fields<T> {
    fn default() -> Self {
        Self { inputs: HashMap::new(), bindings: HashMap::new(), scrub: None, editing: None }
    }
}

impl<T> Fields<T> {
    pub fn scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    /// Butta le caselle dei campi che non si disegnano più (cambio di selezione).
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.inputs.retain(|key, _| keep(key));
        self.bindings.retain(|key, _| keep(key));
    }
}

/// Il numero più corto (per le etichette dei nodi e i messaggi); i campi
/// usano [`number_box::format`].
pub fn format_number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" || text == "-0" { "0".to_owned() } else { text.to_owned() }
}

/// Il passo di trascinamento: più piccolo per i valori piccoli.
fn scrub_step(start: f64) -> f64 {
    let magnitude = start.abs();
    if magnitude < 2. {
        0.005
    } else if magnitude < 20. {
        0.05
    } else {
        (magnitude / 200.).max(0.1)
    }
}

/// La casella di testo con l'altezza e gli angoli dei campi numerici.
pub fn text_box(input: &Entity<InputState>) -> Input {
    Input::new(input).xsmall().h(px(FIELD_HEIGHT)).rounded(px(FIELD_RADIUS)).bg(rgb(ui::INPUT_BG)).border_color(rgb(number_box::BORDER))
}

/// La casella di testo per `key`, creata se manca; segue `text` finché non ha il fuoco.
fn input_for<H: FieldHost>(host: &mut H, key: &str, text: &str, placeholder: &str, window: &mut Window, cx: &mut Context<H>) -> Entity<InputState> {
    if let Some((input, _)) = host.fields().inputs.get(key) {
        let input = input.clone();
        if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().as_ref() != text {
            input.update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        }
        return input;
    }
    let input = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        if !placeholder.is_empty() {
            state.set_placeholder(placeholder.to_owned(), window, cx);
        }
        state.set_value(text.to_owned(), window, cx);
        state
    });
    let commit_key = key.to_owned();
    let subscription = cx.subscribe_in(&input, window, move |this: &mut H, input, event: &InputEvent, window, cx| {
        if !matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
            return;
        }
        let text = input.read(cx).value().trim().to_owned();
        let Some(binding) = this.fields().bindings.get(&commit_key) else { return };
        let (target, numeric, previous, options) = (binding.target.clone(), binding.numeric, binding.text.clone(), binding.options);
        if this.fields().editing.as_deref() == Some(commit_key.as_str()) {
            this.fields().editing = None;
            cx.notify();
        }
        if text == previous {
            return;
        }
        if numeric {
            // Testo non valido: resta il valore di prima.
            if let Some(mut value) = number_box::parse(&text) {
                if options.integer {
                    value = value.round();
                }
                if let Some(min) = options.min {
                    value = value.max(min);
                }
                if let Some(max) = options.max {
                    value = value.min(max);
                }
                this.apply_field(&target, FieldEdit::Number(value), false, window, cx);
            } else {
                cx.notify();
            }
        } else {
            this.apply_field(&target, FieldEdit::Text(text), false, window, cx);
        }
    });
    host.fields().inputs.insert(key.to_owned(), (input.clone(), subscription));
    input
}

/// Una casella di testo.
pub fn text_field<H: FieldHost>(host: &mut H, key: &str, text: &str, placeholder: &str, target: H::Target, window: &mut Window, cx: &mut Context<H>) -> AnyElement {
    host.fields().bindings.insert(key.to_owned(), Binding { target, text: text.to_owned(), value: 0., numeric: false, options: NumberOptions::default() });
    let input = input_for(host, key, text, placeholder, window, cx);
    div().flex_1().min_w(px(40.)).child(text_box(&input)).into_any_element()
}

/// Un asset del progetto, da scegliere dall'elenco.
pub fn asset_field<H: FieldHost>(key: &str, current: &str, kinds: Vec<oxide_project::AssetKind>, target: H::Target, cx: &mut Context<H>) -> AnyElement {
    let host = cx.entity().downgrade();
    let pick = move |path: String, window: &mut Window, cx: &mut gpui::App| {
        let _ = host.update(cx, |host, cx| host.apply_field(&target, FieldEdit::Text(path), false, window, cx));
    };
    crate::asset_picker::field(format!("{}|{key}", cx.entity_id()), current, kinds, pick, cx)
}

/// Opzioni di un campo numerico.
#[derive(Clone, Copy, Default)]
pub struct NumberOptions {
    /// Limiti che il valore non passa, né scritto né trascinato.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Passo di trascinamento (per pixel) senza barra; `None` = dal valore.
    pub step: Option<f64>,
    /// Un vettore che è un colore: si mostra il campione.
    pub color: bool,
    /// L'intervallo della barra, quando non è `min..max` (come i limiti
    /// dello slider di Unreal: oltre si va scrivendo il numero).
    pub slider: Option<(f64, f64)>,
    /// Oltre 1: la barra dà più spazio ai valori piccoli.
    pub power: f64,
    /// Il valore va a multipli di `snap`.
    pub snap: Option<f64>,
    pub integer: bool,
    /// Gradi: il campo mostra il quadrante.
    pub angle: bool,
    /// L'unità, dopo il numero.
    pub unit: Option<&'static str>,
    /// Niente barra anche con `min` e `max` (una misura, non una quantità
    /// da dosare: la larghezza del terreno).
    pub no_bar: bool,
}

impl NumberOptions {
    /// Fra `min` e `max`, con la barra.
    pub fn range(min: f64, max: f64) -> Self {
        Self { min: Some(min), max: Some(max), ..Default::default() }
    }

    /// La barra va da `min` a `max`, ma scrivendo si va fino ai limiti.
    pub fn slider(self, min: f64, max: f64, power: f64) -> Self {
        Self { slider: Some((min, max)), power, ..self }
    }

    pub fn gauge(&self) -> Gauge {
        if self.angle {
            return Gauge::Angle;
        }
        if self.no_bar {
            return Gauge::None;
        }
        let (min, max) = self.slider.map_or((self.min, self.max), |(min, max)| (Some(min), Some(max)));
        Gauge::bar(min, max, self.power)
    }
}

/// Un campo numerico trascinabile, con una lettera colorata opzionale (X, Y, R…),
/// la barra se ha un intervallo e il quadrante se è un angolo.
#[allow(clippy::too_many_arguments)]
pub fn number_field<H: FieldHost>(
    host: &mut H,
    key: &str,
    value: f64,
    axis: Option<(&'static str, Hsla)>,
    options: NumberOptions,
    target: H::Target,
    window: &mut Window,
    cx: &mut Context<H>,
) -> AnyElement {
    let text = number_box::format(value, options.integer);
    host.fields().bindings.insert(key.to_owned(), Binding { target, text: text.clone(), value, numeric: true, options });
    let input = input_for(host, key, &text, "", window, cx);
    if host.fields().editing.as_deref() == Some(key) {
        let mut field = text_box(&input);
        if let Some((letter, color)) = axis {
            field = field.prefix(div().text_xs().text_color(color).child(letter));
        }
        return div().flex_1().min_w(px(60.)).child(field).into_any_element();
    }
    let scrubbing = host.fields().scrub.as_ref().filter(|scrub| scrub.key == key && scrub.moved).map(|scrub| scrub.current);
    let look = NumberLook {
        text: scrubbing.map(|value| number_box::format(value, options.integer)).unwrap_or(text).into(),
        value: scrubbing.unwrap_or(value),
        axis: axis.map(|(letter, color)| (SharedString::from(letter), color)),
        gauge: options.gauge(),
        unit: options.unit.map(SharedString::from),
        active: scrubbing.is_some(),
    };
    let (host_entity, press_key) = (cx.entity().downgrade(), key.to_owned());
    number_box::number_box(SharedString::from(format!("matfield|{key}")), look, move |event, width, _, cx| {
        let _ = host_entity.update(cx, |this, cx| {
            let Some(binding) = this.fields().bindings.get(&press_key) else { return };
            let options = binding.options;
            let start = binding.value;
            let spec = DragSpec {
                start,
                width,
                gauge: options.gauge(),
                step: options.step.unwrap_or_else(|| if options.angle { 0.5 } else { scrub_step(start) }),
                min: options.min,
                max: options.max,
                snap: options.snap,
                integer: options.integer,
            };
            let scrub = Scrub { key: press_key.clone(), target: binding.target.clone(), start_x: event.position.x, spec, current: start, moved: false };
            this.fields().scrub = Some(scrub);
            cx.notify();
        });
    })
    .into_any_element()
}

fn scrub_move<H: FieldHost>(host: &mut H, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<H>) {
    let Some(scrub) = host.fields().scrub.as_mut() else { return };
    let dx = f32::from(event.position.x - scrub.start_x);
    if !scrub.moved && dx.abs() < SCRUB_THRESHOLD {
        return;
    }
    let first = !scrub.moved;
    scrub.moved = true;
    let value = number_box::dragged(&scrub.spec, dx, &event.modifiers);
    let target = scrub.target.clone();
    let changed = value != scrub.current;
    scrub.current = value;
    if first {
        host.begin_scrub(&target, cx);
    }
    if changed {
        host.apply_field(&target, FieldEdit::Number(value), true, window, cx);
    }
    cx.notify();
}

fn scrub_end<H: FieldHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let Some(scrub) = host.fields().scrub.take() else { return };
    if scrub.moved {
        host.apply_field(&scrub.target, FieldEdit::Number(scrub.current), false, window, cx);
    } else if let Some((input, _)) = host.fields().inputs.get(&scrub.key) {
        // Click senza trascinare: modifica testuale, con tutto selezionato.
        let input = input.clone();
        host.fields().editing = Some(scrub.key.clone());
        input.update(cx, |input, cx| input.focus(window, cx));
        // La casella riceve le azioni solo dopo il suo primo disegno.
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
        });
    }
    cx.notify();
}

/// Durante un trascinamento il mouse si segue in tutta la finestra: chi
/// ospita i campi aggiunge sempre questo elemento, perché in un click veloce
/// il rilascio arriva prima del disegno che segue la pressione.
pub fn scrub_listeners<H: FieldHost>(cx: &mut Context<H>) -> AnyElement {
    let host = cx.entity().downgrade();
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let moved = host.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = moved.update(cx, |this, cx| scrub_move(this, event, window, cx));
                }
            });
            let released = host.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    let _ = released.update(cx, |this, cx| scrub_end(this, window, cx));
                }
            });
        },
    )
    .absolute()
    .size_0()
    .into_any_element()
}

/// Il valore con la componente `index` sostituita (o tutto, per gli scalari).
pub fn with_component(value: &Value, index: usize, number: f64) -> Value {
    let x = number as f32;
    let set = |components: &mut [f32]| {
        if let Some(slot) = components.get_mut(index) {
            *slot = x;
        }
    };
    match value.clone() {
        Value::Float(_) => Value::Float(x),
        Value::Int(_) => Value::Int(number.round() as i32),
        Value::Vec2(mut v) => {
            set(&mut v);
            Value::Vec2(v)
        }
        Value::Vec3(mut v) => {
            set(&mut v);
            Value::Vec3(v)
        }
        Value::Vec4(mut v) => {
            set(&mut v);
            Value::Vec4(v)
        }
        Value::Color(mut v) => {
            set(&mut v);
            Value::Color(v)
        }
        other => other,
    }
}

/// Il campione di un colore accanto ai suoi canali: un quadrato alto due righe.
pub fn color_swatch(id: SharedString, color: impl Into<gpui::Fill>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(FIELD_HEIGHT * 2. + 3.))
        .flex_none()
        .rounded(px(FIELD_RADIUS))
        .border_1()
        .border_color(rgb(0x555555))
        .hover(|swatch| swatch.border_color(rgb(0xffffff)))
        .cursor_pointer()
        .bg(color)
}

/// Lineare → sRGB, per mostrare a schermo un colore del grafo.
pub fn linear_to_srgb(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1. / 2.4) - 0.055 }
}

pub fn swatch_color(rgba: [f32; 4]) -> Hsla {
    gpui::Rgba { r: linear_to_srgb(rgba[0]), g: linear_to_srgb(rgba[1]), b: linear_to_srgb(rgba[2]), a: 1. }.into()
}

/// Il valore come colore RGBA lineare, se ha almeno tre componenti.
pub fn as_rgba(value: &Value) -> Option<[f32; 4]> {
    match value {
        Value::Vec3([r, g, b]) => Some([*r, *g, *b, 1.]),
        Value::Vec4(v) | Value::Color(v) => Some(*v),
        _ => None,
    }
}

/// Un colore nel tipo del valore che sostituisce.
pub fn with_rgba(value: &Value, rgba: [f32; 4]) -> Value {
    match value {
        Value::Vec3(_) => Value::Vec3([rgba[0], rgba[1], rgba[2]]),
        Value::Vec4(_) => Value::Vec4(rgba),
        _ => Value::Color(rgba),
    }
}

/// Più luminoso del bianco: il campione da solo non lo può mostrare.
pub fn is_bright(rgba: [f32; 4]) -> bool {
    rgba[..3].iter().any(|x| *x > 1.0001)
}

/// Un colore scritto nella scala 0–255 invece che 0–1 (numeri interi, almeno
/// uno ben oltre il bianco), riportato in quella giusta.
pub fn from_bytes(rgba: [f32; 4]) -> Option<[f32; 4]> {
    let bytes = rgba[..3].iter().all(|x| x.fract() == 0. && (0. ..=255.).contains(x)) && rgba[..3].iter().any(|x| *x >= 16.);
    let linear = |x: f32| super::picker::srgb_to_linear(x / 255.);
    bytes.then(|| [linear(rgba[0]), linear(rgba[1]), linear(rgba[2]), if rgba[3] > 1. { rgba[3] / 255. } else { rgba[3] }])
}

/// L'editor di un [`Value`] numerico: una casella per componente (più il
/// campione per i colori). `target(i)` è il bersaglio della componente `i`.
/// Per bool, testo e texture restituisce `None`: li disegna chi ospita.
pub fn value_numbers<H: FieldHost>(
    host: &mut H,
    key: &str,
    value: &Value,
    options: NumberOptions,
    target: impl Fn(usize) -> H::Target,
    window: &mut Window,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    let (components, letters): (Vec<f32>, &[&'static str]) = match value {
        Value::Float(x) => (vec![*x], &[""]),
        Value::Int(i) => (vec![*i as f32], &[""]),
        Value::Vec2(v) => (v.to_vec(), &["X", "Y"]),
        // I pin di colore del materiale sono vettori: si leggono come colori.
        Value::Vec3(v) if key.ends_with("color") || key.ends_with("emissive") => (v.to_vec(), &["R", "G", "B"]),
        Value::Vec3(v) => (v.to_vec(), &["X", "Y", "Z"]),
        Value::Vec4(v) => (v.to_vec(), &["X", "Y", "Z", "W"]),
        Value::Color(v) => (v.to_vec(), &["R", "G", "B", "A"]),
        Value::Bool(_) | Value::Text(_) | Value::Texture(_) => return None,
    };
    let is_color = matches!(value, Value::Color(_)) || options.color || (letters.len() == 3 && letters[0] == "R");
    let is_int = matches!(value, Value::Int(_));
    // Se lo spazio non basta per leggere tutti i numeri, vanno a capo. I
    // colori: il campione grande a sinistra e un canale per riga.
    let mut row = div().flex().flex_wrap().flex_1().min_w(px(0.)).gap_1().items_center();
    let mut swatch = None;
    if is_color && let Some(rgba) = as_rgba(value) {
        let (picked, target) = (value.clone(), target(0));
        swatch = Some(
            color_swatch(SharedString::from(format!("matswatch|{key}")), swatch_color(rgba))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.open_color(&target, &picked, event.position(), window, cx))),
        );
        row = div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(3.));
    }
    for (index, component) in components.iter().enumerate() {
        let letter = letters[index];
        let axis = (!letter.is_empty()).then(|| (letter, Hsla::from(rgb([ui::AXIS_X, ui::AXIS_Y, ui::AXIS_Z, ui::TEXT_DIM][index]))));
        let mut options = options;
        if is_color {
            // I canali: la barra va da 0 a 1, oltre (HDR) si scrive.
            options.min = Some(0.);
            options.step = Some(0.004);
            options.slider = Some((0., 1.));
        }
        if is_int {
            options.step = Some(0.05);
            options.integer = true;
        }
        let field = number_field(host, &format!("{key}|{index}"), f64::from(*component), axis, options, target(index), window, cx);
        row = row.child(if swatch.is_some() { div().flex().child(field).into_any_element() } else { field });
    }
    match swatch {
        Some(swatch) => Some(div().flex().flex_1().min_w(px(0.)).gap(px(6.)).child(swatch).child(row).into_any_element()),
        None => Some(row.into_any_element()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_compact() {
        assert_eq!(format_number(0.5), "0.5");
        assert_eq!(format_number(2.0), "2");
        assert_eq!(format_number(-0.00001), "0");
        assert_eq!(format_number(1.23456), "1.2346");
    }

    #[test]
    fn components_are_replaced_in_place() {
        assert_eq!(with_component(&Value::Vec3([1., 2., 3.]), 1, 9.), Value::Vec3([1., 9., 3.]));
        assert_eq!(with_component(&Value::Color([0.; 4]), 3, 1.), Value::Color([0., 0., 0., 1.]));
        assert_eq!(with_component(&Value::Float(1.), 0, 0.25), Value::Float(0.25));
        assert_eq!(with_component(&Value::Int(1), 0, 3.6), Value::Int(4));
        assert_eq!(with_component(&Value::Bool(true), 0, 3.), Value::Bool(true));
        assert_eq!(with_rgba(&Value::Vec3([0.; 3]), [1., 2., 3., 4.]), Value::Vec3([1., 2., 3.]));
        assert_eq!(from_bytes([255., 0., 0., 1.]), Some([1., 0., 0., 1.]));
        assert!(from_bytes([2., 1., 0., 1.]).is_none() && from_bytes([20.5, 0., 0., 1.]).is_none());
        assert!(is_bright([1.5, 0., 0., 1.]) && !is_bright([1., 1., 1., 1.]));
    }

    #[test]
    fn srgb_swatch() {
        assert!((linear_to_srgb(0.2140) - 0.5).abs() < 0.01);
        assert!((linear_to_srgb(2.0) - 1.0).abs() < 1e-5);
        assert!(scrub_step(0.5) < scrub_step(50.));
    }
}
