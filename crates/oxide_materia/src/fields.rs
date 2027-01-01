//! The edit fields of the Materia Editor: numbers (draggable as in the
//! Details panel: click and drag, Shift fine, Ctrl coarse; a click without
//! dragging opens the text box), text, and the values of the graphs
//! (`Value`: scalars, vectors, colours, bool, texture).
//!
//! Whoever hosts them ([`FieldHost`]) receives the edits with the target it
//! gave when drawing the field: during a drag with `live = true`, at the
//! end with `live = false` (a single undo step).

use crate::number_box::{self, DragSpec, FIELD_HEIGHT, FIELD_RADIUS, Gauge, NumberLook, SCRUB_THRESHOLD};
use crate::ui;
use gpui::{
    AnyElement, Context, DispatchPhase, Entity, Focusable as _, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Subscription,
    Window, canvas, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_material::Value;
use std::collections::HashMap;

/// What the user typed or dragged.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldEdit {
    Number(f64),
    Text(String),
}

pub trait FieldHost: Sized + 'static {
    type Target: Clone + 'static;

    fn fields(&mut self) -> &mut Fields<Self::Target>;

    /// The focus of the panel: a number that is dragged gives it the keyboard, and with it Ctrl+Z.
    fn panel_focus(&self, cx: &gpui::App) -> gpui::FocusHandle;

    /// Applies an edit. `live` during a drag.
    fn apply_field(&mut self, target: &Self::Target, edit: FieldEdit, live: bool, window: &mut Window, cx: &mut Context<Self>);

    /// A click on a colour swatch: the host opens the colour picker.
    fn open_color(&mut self, _target: &Self::Target, _value: &Value, _at: gpui::Point<Pixels>, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// A drag begins: time to save the state for undo.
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
    /// The numeric field open as a text box.
    editing: Option<String>,
    /// The numeric fields in the order they were first drawn: Tab moves along it.
    order: Vec<String>,
    /// The last value written by an arrow step in the open field: closing
    /// the field does not write it again.
    committed: Option<(String, f64)>,
    /// The field and the text that [`keep_typed`] has seen: leaving the field with the same
    /// text writes nothing, whatever the field stands for by then.
    kept: Option<(String, String)>,
}

impl<T> Default for Fields<T> {
    fn default() -> Self {
        Self { inputs: HashMap::new(), bindings: HashMap::new(), scrub: None, editing: None, order: Vec::new(), committed: None, kept: None }
    }
}

impl<T> Fields<T> {
    pub fn scrubbing(&self) -> bool {
        self.scrub.is_some()
    }

    /// The numeric field open for typing.
    pub fn editing(&self) -> Option<&str> {
        self.editing.as_deref()
    }

    /// Drops the boxes of the fields that are no longer drawn (selection change).
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.inputs.retain(|key, _| keep(key));
        self.bindings.retain(|key, _| keep(key));
        self.order.retain(|key| keep(key));
    }
}

/// The shortest number (for node labels and messages); the fields use
/// [`number_box::format`].
pub fn format_number(value: f64) -> String {
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" || text == "-0" { "0".to_owned() } else { text.to_owned() }
}

/// The drag step: smaller for small values.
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

/// The text box with the height and corners of the numeric fields.
pub fn text_box(input: &Entity<InputState>) -> Input {
    Input::new(input).xsmall().h(px(FIELD_HEIGHT)).rounded(px(FIELD_RADIUS)).bg(rgb(ui::INPUT_BG)).border_color(rgb(number_box::BORDER))
}

/// The text box for `key`, created if missing; it follows `text` until it has focus.
fn input_for<H: FieldHost>(host: &mut H, key: &str, text: &str, placeholder: &str, window: &mut Window, cx: &mut Context<H>) -> Entity<InputState> {
    if let Some((input, _)) = host.fields().inputs.get(key) {
        let input = input.clone();
        // Open for typing counts too: the focus alone is lost while the window is not the active one.
        let typing = input.focus_handle(cx).is_focused(window) || host.fields().editing.as_deref() == Some(key);
        if !typing && input.read(cx).value().as_ref() != text {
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
        if this.fields().editing.as_deref() == Some(commit_key.as_str()) {
            this.fields().editing = None;
            cx.notify();
        }
        let kept = this.fields().kept.take();
        if kept.is_none_or(|kept| kept != (commit_key.clone(), text.clone())) {
            commit(this, &commit_key, text, window, cx);
        }
        // The value is given: the keys are of the panel again.
        if matches!(event, InputEvent::PressEnter { .. }) {
            window.focus(&this.panel_focus(cx), cx);
        }
    });
    host.fields().inputs.insert(key.to_owned(), (input.clone(), subscription));
    input
}

/// Writes what was typed in the box of `key`: a number or an expression
/// (`2*3+1`, `+=0.5`) for the numeric fields.
fn commit<H: FieldHost>(host: &mut H, key: &str, text: String, window: &mut Window, cx: &mut Context<H>) {
    let Some(binding) = host.fields().bindings.get(key) else { return };
    let (target, numeric, previous, options, current) = (binding.target.clone(), binding.numeric, binding.text.clone(), binding.options, binding.value);
    if text == previous {
        return;
    }
    if !numeric {
        host.apply_field(&target, FieldEdit::Text(text), false, window, cx);
        return;
    }
    // Invalid text: the previous value stays.
    let Some(mut value) = number_box::evaluate(&text, current, &[]) else {
        cx.notify();
        return;
    };
    if options.integer {
        value = value.round();
    }
    if let Some(min) = options.min {
        value = value.max(min);
    }
    if let Some(max) = options.max {
        value = value.min(max);
    }
    if host.fields().committed.as_ref().is_some_and(|(committed, last)| committed == key && *last == value) {
        return;
    }
    host.fields().committed = Some((key.to_owned(), value));
    host.apply_field(&target, FieldEdit::Number(value), false, window, cx);
}

/// Keeps now what is typed in the open numeric field: its `Blur` comes only with the next
/// draw, when what the target stands for may already be something else.
pub fn keep_typed<H: FieldHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let Some(key) = host.fields().editing.clone() else { return };
    let Some(text) = host.fields().inputs.get(&key).map(|(input, _)| input.read(cx).value().trim().to_owned()) else { return };
    host.fields().kept = Some((key.clone(), text.clone()));
    commit(host, &key, text, window, cx);
}

/// Opens a numeric field for typing, with all its text selected.
fn open_editing<H: FieldHost>(host: &mut H, key: &str, window: &mut Window, cx: &mut Context<H>) {
    let Some((input, _)) = host.fields().inputs.get(key) else { return };
    let input = input.clone();
    host.fields().editing = Some(key.to_owned());
    host.fields().committed = None;
    host.fields().kept = None;
    input.update(cx, |input, cx| input.focus(window, cx));
    // The box receives actions only after its first draw.
    window.on_next_frame(|window, _| {
        window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
    });
    cx.notify();
}

/// A key in the numeric field open for typing (Tab, arrows, Escape, a click outside).
fn edit_key<H: FieldHost>(host: &mut H, key: &str, edit: number_box::EditKey, window: &mut Window, cx: &mut Context<H>) {
    use number_box::EditKey;
    if host.fields().editing.as_deref() != Some(key) {
        return;
    }
    let Some(input) = host.fields().inputs.get(key).map(|(input, _)| input.clone()) else { return };
    match edit {
        // Losing the focus keeps the value (the box's `Blur`).
        EditKey::ClickOutside => window.blur(cx),
        EditKey::Cancel => {
            if let Some(text) = host.fields().bindings.get(key).map(|binding| binding.text.clone()) {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
            host.fields().editing = None;
            window.focus(&host.panel_focus(cx), cx);
            cx.notify();
        }
        EditKey::Next | EditKey::Previous => {
            let fields = host.fields();
            let index = fields.order.iter().position(|other| other == key);
            let next = index.and_then(|index| match edit {
                EditKey::Next => fields.order.get(index + 1),
                _ => index.checked_sub(1).and_then(|index| fields.order.get(index)),
            });
            match next.cloned() {
                // The value is kept now: the `Blur` that follows finds it written already.
                Some(next) => {
                    let text = input.read(cx).value().trim().to_owned();
                    commit(host, key, text, window, cx);
                    let committed = host.fields().committed.take();
                    open_editing(host, &next, window, cx);
                    host.fields().committed = committed;
                }
                None => window.focus(&host.panel_focus(cx), cx),
            }
        }
        EditKey::Step(direction) => {
            let Some(binding) = host.fields().bindings.get(key) else { return };
            let options = binding.options;
            let shown = binding.value;
            let text = input.read(cx).value().to_string();
            let current = number_box::evaluate(&text, shown, &[]).unwrap_or(shown);
            let base = if options.angle || options.integer {
                1.
            } else if let Some((min, max)) = options.slider.or(options.min.zip(options.max)) {
                ((max - min) / 100.).max(1e-4)
            } else {
                0.1
            };
            let step = number_box::arrow_step(base, &window.modifiers());
            let value = number_box::stepped(current, direction, step, options.min, options.max, options.integer);
            let text = number_box::format(value, options.integer);
            input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
            commit(host, key, text, window, cx);
            window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
        }
    }
}

/// A text box.
pub fn text_field<H: FieldHost>(host: &mut H, key: &str, text: &str, placeholder: &str, target: H::Target, window: &mut Window, cx: &mut Context<H>) -> AnyElement {
    host.fields().bindings.insert(key.to_owned(), Binding { target, text: text.to_owned(), value: 0., numeric: false, options: NumberOptions::default() });
    let input = input_for(host, key, text, placeholder, window, cx);
    div().flex_1().min_w(px(40.)).child(text_box(&input)).into_any_element()
}

/// A project asset, to pick from the list.
pub fn asset_field<H: FieldHost>(key: &str, current: &str, kinds: Vec<oxide_project::AssetKind>, target: H::Target, cx: &mut Context<H>) -> AnyElement {
    let host = cx.entity().downgrade();
    let pick = std::rc::Rc::new(move |path: String, window: &mut Window, cx: &mut gpui::App| {
        let _ = host.update(cx, |host, cx| host.apply_field(&target, FieldEdit::Text(path), false, window, cx));
    });
    crate::host::get(cx).asset_field(format!("{}|{key}", cx.entity_id()).into(), current, kinds, pick, cx)
}

/// Options of a numeric field.
#[derive(Clone, Copy, Default)]
pub struct NumberOptions {
    /// Limits the value does not cross, neither typed nor dragged.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Drag step (per pixel) without a bar; `None` = from the value.
    pub step: Option<f64>,
    /// A vector that is a colour: the swatch is shown.
    pub color: bool,
    /// The range of the bar, when it is not `min..max` (like the limits of
    /// the usual slider: beyond it you type the number).
    pub slider: Option<(f64, f64)>,
    /// Above 1: the bar gives more room to small values.
    pub power: f64,
    /// The value goes in multiples of `snap`.
    pub snap: Option<f64>,
    pub integer: bool,
    /// Degrees: the field shows the dial.
    pub angle: bool,
    /// The unit, after the number.
    pub unit: Option<&'static str>,
    /// No bar even with `min` and `max` (a measure, not a quantity to
    /// dose: the width of the terrain).
    pub no_bar: bool,
}

impl NumberOptions {
    /// Between `min` and `max`, with the bar.
    pub fn range(min: f64, max: f64) -> Self {
        Self { min: Some(min), max: Some(max), ..Default::default() }
    }

    /// The bar goes from `min` to `max`, but typing reaches the limits.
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

/// A draggable numeric field, with an optional coloured letter (X, Y, R…),
/// the bar if it has a range and the dial if it is an angle.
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
    if !host.fields().order.iter().any(|other| other == key) {
        host.fields().order.push(key.to_owned());
    }
    if host.fields().editing.as_deref() == Some(key) {
        let mut field = text_box(&input);
        if let Some((letter, color)) = axis {
            field = field.prefix(div().text_xs().text_color(color).child(letter));
        }
        let (host_entity, edit_key_name) = (cx.entity().downgrade(), key.to_owned());
        return number_box::editing_keys(div().flex_1().min_w(px(60.)).child(field), move |edit, window, cx| {
            let _ = host_entity.update(cx, |host, cx| edit_key(host, &edit_key_name, edit, window, cx));
        })
        .into_any_element();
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
    number_box::number_box(SharedString::from(format!("matfield|{key}")), look, move |event, width, window, cx| {
        let _ = host_entity.update(cx, |this, cx| {
            window.focus(&this.panel_focus(cx), cx);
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
    } else {
        // Click without dragging: text edit, with everything selected.
        open_editing(host, &scrub.key, window, cx);
    }
    cx.notify();
}

/// During a drag the mouse is followed across the whole window: whoever
/// hosts the fields always adds this element, because in a fast click the
/// release arrives before the draw that follows the press.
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

/// The value with component `index` replaced (or all of it, for scalars).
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

/// The swatch of a colour next to its channels: a square two rows tall.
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

/// Linear → sRGB, to show a graph colour on screen.
pub fn linear_to_srgb(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1. / 2.4) - 0.055 }
}

pub fn swatch_color(rgba: [f32; 4]) -> Hsla {
    gpui::Rgba { r: linear_to_srgb(rgba[0]), g: linear_to_srgb(rgba[1]), b: linear_to_srgb(rgba[2]), a: 1. }.into()
}

/// The value as a linear RGBA colour, if it has at least three components.
pub fn as_rgba(value: &Value) -> Option<[f32; 4]> {
    match value {
        Value::Vec3([r, g, b]) => Some([*r, *g, *b, 1.]),
        Value::Vec4(v) | Value::Color(v) => Some(*v),
        _ => None,
    }
}

/// A colour in the type of the value it replaces.
pub fn with_rgba(value: &Value, rgba: [f32; 4]) -> Value {
    match value {
        Value::Vec3(_) => Value::Vec3([rgba[0], rgba[1], rgba[2]]),
        Value::Vec4(_) => Value::Vec4(rgba),
        _ => Value::Color(rgba),
    }
}

/// Brighter than white: the swatch alone cannot show it.
pub fn is_bright(rgba: [f32; 4]) -> bool {
    rgba[..3].iter().any(|x| *x > 1.0001)
}

/// A colour written on the 0–255 scale instead of 0–1 (whole numbers, at
/// least one well beyond white), brought back to the right one.
pub fn from_bytes(rgba: [f32; 4]) -> Option<[f32; 4]> {
    let bytes = rgba[..3].iter().all(|x| x.fract() == 0. && (0. ..=255.).contains(x)) && rgba[..3].iter().any(|x| *x >= 16.);
    let linear = |x: f32| super::picker::srgb_to_linear(x / 255.);
    bytes.then(|| [linear(rgba[0]), linear(rgba[1]), linear(rgba[2]), if rgba[3] > 1. { rgba[3] / 255. } else { rgba[3] }])
}

/// The editor of a numeric [`Value`]: one box per component (plus the
/// swatch for colours). `target(i)` is the target of component `i`.
/// For bool, text and texture it returns `None`: the host draws them.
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
        // The colour pins of the material are vectors: they read as colours.
        Value::Vec3(v) if key.ends_with("color") || key.ends_with("emissive") => (v.to_vec(), &["R", "G", "B"]),
        Value::Vec3(v) => (v.to_vec(), &["X", "Y", "Z"]),
        Value::Vec4(v) => (v.to_vec(), &["X", "Y", "Z", "W"]),
        Value::Color(v) => (v.to_vec(), &["R", "G", "B", "A"]),
        Value::Bool(_) | Value::Text(_) | Value::Texture(_) | Value::Ramp(_) => return None,
    };
    let is_color = matches!(value, Value::Color(_)) || options.color || (letters.len() == 3 && letters[0] == "R");
    let is_int = matches!(value, Value::Int(_));
    // If there is not enough room to read all the numbers, they wrap. For
    // colours: the big swatch on the left and one channel per row.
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
            // The channels: the bar goes from 0 to 1, beyond (HDR) you type.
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
