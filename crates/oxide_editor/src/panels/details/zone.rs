//! Zones in Details (`docs/zones.md`): the values a zone overrides, one per
//! row with its control, *Add Override* with a search over what can be
//! overridden, how much the zone weighs where the viewport camera is, and a
//! strip that shows the gradient of its shape.
//!
//! The component saves a list (`Zone.overrides`): every change rewrites it.

use super::{Binding, DetailsPanel, Slot, format_float, row_button, writes};
use crate::i18n::{tr, tr_dyn, trf};
use crate::reflect::{self, Field};
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px, rgb, rgba};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::zones::{TargetField, ZONE, ZoneState, methods};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

pub use oxide_protocol::zones::{ZONE_REGION, ZONE_SPHERE};

/// The override that stands for all the values of the weather (`docs/weather.md`).
const WEATHER_PRESET: &str = "Weather.preset";

/// How often the read-out follows the camera.
const REFRESH: Duration = Duration::from_millis(400);

/// What the game says about the zones where the camera is.
#[derive(Default)]
pub struct ZoneData {
    state: Option<ZoneState>,
    in_flight: bool,
    asked: Option<Instant>,
    /// The open *Add Override* list, with its search box.
    popup: Option<(Entity<InputState>, Subscription)>,
}

/// A value of an override, as the row shows it.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Number(f64),
    Vector([f64; 3]),
    /// The colour as the reflection writes it (`{ "Srgba": … }`).
    Color(Value),
    Switch(bool),
    Choice(String),
}

/// The content of a one-value variant: reflection writes it bare or in a
/// one-element array.
fn content<'a>(value: &'a Value, variant: &str) -> Option<&'a Value> {
    match value.get(variant)? {
        Value::Array(items) if items.len() == 1 && variant != "Vector" => items.first(),
        other => Some(other),
    }
}

fn shown(value: &Value) -> Option<Shown> {
    if let Some(number) = content(value, "Number").and_then(Value::as_f64) {
        return Some(Shown::Number(number));
    }
    if let Some(on) = content(value, "Switch").and_then(Value::as_bool) {
        return Some(Shown::Switch(on));
    }
    if let Some(name) = content(value, "Choice").and_then(Value::as_str) {
        return Some(Shown::Choice(name.to_owned()));
    }
    if let Some(color) = content(value, "Color") {
        return Some(Shown::Color(color.clone()));
    }
    let vector = content(value, "Vector")?;
    // `[x, y, z]`, or `[[x, y, z]]` when the variant is wrapped.
    let axes = match vector.as_array()?.as_slice() {
        [Value::Array(inner)] => inner.clone(),
        other => other.to_vec(),
    };
    let axis = |index: usize| axes.get(index).and_then(Value::as_f64);
    Some(Shown::Vector([axis(0)?, axis(1)?, axis(2)?]))
}

/// The list with the value of override `index` changed.
pub fn with_value(raw: &Value, index: usize, value: Value) -> Value {
    let mut list = raw.as_array().cloned().unwrap_or_default();
    if let Some(item) = list.get_mut(index) {
        item["value"] = value;
    }
    Value::Array(list)
}

/// The list with a number as the value of override `index`.
pub fn with_number(raw: &Value, index: usize, number: f64) -> Value {
    with_value(raw, index, json!({ "Number": number }))
}

/// The list with one axis of the vector of override `index` changed.
pub fn with_axis(raw: &Value, index: usize, axis: usize, mut values: [f64; 3], value: f64) -> Value {
    values[axis] = value;
    with_value(raw, index, json!({ "Vector": values }))
}

/// The list with the colour of override `index` set to linear `rgba`, in the
/// colour space it was written in.
pub fn with_color(raw: &Value, index: usize, rgba: [f32; 4]) -> Value {
    let like = raw.get(index).and_then(|item| content(item.get("value")?, "Color")).cloned().unwrap_or_else(|| json!({ "LinearRgba": {} }));
    with_value(raw, index, json!({ "Color": reflect::color_with_linear(&like, rgba) }))
}

fn without(raw: &Value, index: usize) -> Value {
    let mut list = raw.as_array().cloned().unwrap_or_default();
    if index < list.len() {
        list.remove(index);
    }
    Value::Array(list)
}

fn with_added(raw: &Value, field: &TargetField) -> Value {
    let mut list = raw.as_array().cloned().unwrap_or_default();
    list.push(json!({ "field": field.field, "value": field.value }));
    Value::Array(list)
}

/// `RenderSettings.height_fog.density` → ("Render Settings", "Height Fog › Density").
fn names(field: &str) -> (String, String) {
    let mut parts = field.split('.');
    let target = ui::pretty_name(parts.next().unwrap_or_default());
    let path = parts.map(ui::pretty_name).collect::<Vec<_>>().join(" › ");
    (target, path)
}

/// The weight of a gradient at `t`, from 0 (the centre) to 1 (the edge): the
/// same line the game draws (`oxide_zones::Gradient::at`).
fn gradient_at(gradient: &Value, t: f64) -> f64 {
    let number = |name: &str, default: f64| gradient.get(name).and_then(Value::as_f64).unwrap_or(default);
    let (center, edge) = (number("center", 1.0), number("edge", 0.0));
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let t = t.clamp(0.0, 1.0);
    let weight = if gradient.get("middle").and_then(Value::as_bool).unwrap_or(false) {
        let position = number("middle_position", 0.5).clamp(0.0, 1.0);
        let middle = number("middle_value", 0.5);
        if t <= position {
            if position <= 0.0 { middle } else { lerp(center, middle, t / position) }
        } else {
            lerp(middle, edge, (t - position) / (1.0 - position))
        }
    } else {
        lerp(center, edge, t)
    };
    weight.clamp(0.0, 1.0)
}

/// A weight as the viewport writes it on the shells.
fn percent(weight: f64) -> String {
    format!("{:.0}%", weight * 100.0)
}

impl DetailsPanel {
    /// Asks the game what the zones do where the camera is, now and then.
    fn refresh_zones(&mut self, cx: &mut Context<Self>) {
        if self.zone.in_flight || self.zone.asked.is_some_and(|asked| asked.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        self.zone.in_flight = true;
        self.zone.asked = Some(Instant::now());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(methods::STATE, None)?;
                    Ok::<ZoneState, anyhow::Error>(serde_json::from_value(value)?)
                })
                .await;
            this.update(cx, |this, cx| {
                this.zone.in_flight = false;
                // A failed read (slow game) does not erase what is on screen.
                if let Ok(state) = result
                    && this.zone.state.as_ref() != Some(&state)
                {
                    this.zone.state = Some(state);
                    cx.notify();
                }
            })
            .ok();
            // The camera moves: the weight here follows it while the zone is shown.
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The mark next to a rendering setting a zone changes where the camera
    /// is: the level's value is not what the viewport shows.
    pub(super) fn zone_marker(&mut self, component: &str, path: &str, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        if component != oxide_protocol::render::RENDER_SETTINGS {
            return None;
        }
        self.refresh_zones(cx);
        let field = format!("RenderSettings{path}");
        let state = self.zone.state.as_ref()?;
        let here = state.fields.iter().find(|shown| shown.field == field && shown.level != shown.value)?;
        let mut tip = trf("Zones change this where the camera is.\nLevel: {level}\nHere: {value}", &[("level", &short_number(&here.level)), ("value", &short_number(&here.value))]);
        // Which zones, and how much each weighs here.
        for zone in state.zones.iter().filter(|zone| zone.weight > 0.0 && zone.overrides.contains(&field)) {
            tip.push_str(&format!("\n{} · {}", zone.name, percent(f64::from(zone.weight))));
        }
        Some(
            div()
                .id(SharedString::from(id.to_owned()))
                .size(px(7.))
                .flex_none()
                .rounded_full()
                .bg(rgb(oxide_protocol::icon_colors::ZONE))
                .tooltip(ui::tooltip(SharedString::from(tip)))
                .into_any_element(),
        )
    }

    fn toggle_override_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.zone.popup.take().is_some() {
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search what to override…"), window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.zone.popup = Some((input, subscription));
        cx.notify();
    }

    /// The strip of a gradient: how much the zone weighs from its centre
    /// (left) to its edge (right), over the fields that set it.
    pub(super) fn zone_gradient(&mut self, gradient: &Value) -> AnyElement {
        const CELLS: usize = 48;
        let color = oxide_protocol::icon_colors::ZONE;
        let mut strip = div().flex().h(px(14.)).rounded(px(3.)).overflow_hidden().border_1().border_color(rgb(ui::BORDER)).bg(rgb(0x161616));
        for cell in 0..CELLS {
            let weight = gradient_at(gradient, (cell as f64 + 0.5) / CELLS as f64);
            strip = strip.child(div().flex_1().h_full().bg(rgba((color << 8) | (weight * 255.0).round() as u32)));
        }
        let end = |text: SharedString, weight: f64| div().flex().gap_1().child(text).child(div().text_color(rgb(0xd0d0d0)).child(percent(weight)));
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .mx_2()
            .mt_1()
            .child(strip)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(end(tr("Center"), gradient_at(gradient, 0.0)))
                    .child(end(tr("Edge"), gradient_at(gradient, 1.0))),
            )
            .into_any_element()
    }

    /// The overrides of a zone. `field` is the `overrides` field of `Zone`.
    pub(super) fn zone_overrides(&mut self, entity: u64, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.refresh_zones(cx);
        let state = self.zone.state.clone();
        let weight = state.as_ref().and_then(|state| state.zones.iter().find(|zone| zone.entity == entity)).map(|zone| f64::from(zone.weight));
        let popup_open = self.zone.popup.is_some();
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(24.))
            .text_xs()
            .child(crate::icons::icon("zone-sphere", oxide_protocol::icon_colors::ZONE, 13.))
            .child(tr("Overrides"));
        if let Some(weight) = weight {
            // How much of this zone the viewport shows right now.
            header = header.child(
                div()
                    .id(SharedString::from(format!("zone-here-{entity}")))
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(rgb(if weight > 0.0 { 0x1f4a44 } else { 0x2c2c2c }))
                    .text_color(rgb(if weight > 0.0 { 0xc8f3ec } else { ui::TEXT_DIM }))
                    .child(trf("Here {weight}", &[("weight", &percent(weight))]))
                    .tooltip(ui::tooltip(tr("How much this zone weighs where the viewport camera is. Fly in and out of it to see its values come and go."))),
            );
        }
        header = header.child(div().flex_1()).child(ui::tool_button(
            SharedString::from(format!("zone-add-{entity}")),
            tr("+ Add Override"),
            popup_open,
            cx.listener(|this, _, window, cx| this.toggle_override_popup(window, cx)),
        ));
        let mut column = div().flex().flex_col().mx_2().my_1().py_1().rounded(px(4.)).border_1().border_color(rgb(ui::BORDER)).bg(rgb(0x202020)).child(header);

        let items = field.raw.as_array().cloned().unwrap_or_default();
        if let Some((input, _)) = self.zone.popup.as_ref().map(|(input, subscription)| (input.clone(), subscription)) {
            column = column.child(self.override_popup(entity, field, &items, &input, state.as_ref(), cx));
        }
        if items.is_empty() && !popup_open {
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("This zone changes nothing yet. Add an override to choose what it changes inside it.")));
        }
        for (index, item) in items.iter().enumerate() {
            column = column.child(self.override_row(entity, field, index, item, state.as_ref(), window, cx));
        }
        column.into_any_element()
    }

    /// The list of what can be overridden, without what the zone already overrides.
    fn override_popup(&mut self, entity: u64, field: &Field, items: &[Value], input: &Entity<InputState>, state: Option<&ZoneState>, cx: &mut Context<Self>) -> AnyElement {
        let query = input.read(cx).value().to_lowercase();
        let taken: Vec<&str> = items.iter().filter_map(|item| item.get("field")?.as_str()).collect();
        let candidates: Vec<&TargetField> = state
            .map(|state| state.catalog.iter().collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|candidate| !taken.contains(&candidate.field.as_str()))
            .filter(|candidate| {
                let (target, path) = names(&candidate.field);
                query.is_empty() || candidate.field.to_lowercase().contains(&query) || format!("{target} {path}").to_lowercase().contains(&query)
            })
            .collect();
        let mut list = div().id(SharedString::from(format!("zone-override-list-{entity}"))).flex().flex_col().max_h(px(240.)).overflow_y_scrollbar();
        if candidates.is_empty() {
            let text = if state.is_none() { tr("Reading the level…") } else { tr("Nothing matches.") };
            list = list.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text));
        }
        for (index, candidate) in candidates.into_iter().enumerate() {
            let (target, path) = names(&candidate.field);
            let level = shown(&candidate.value).map(|value| value_text(&value)).unwrap_or_default();
            let after = with_added(&field.raw, candidate);
            let named = Field { label: path.clone(), ..field.clone() };
            let add = writes(entity, ZONE, &named, after, cx);
            list = list.child(
                div()
                    .id(("zone-override-candidate", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)))
                    .child(div().text_sm().child(path))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(target))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(level))
                    .on_click(cx.listener(move |this, event, window, cx| {
                        this.zone.popup = None;
                        add(event, window, cx);
                        cx.notify();
                    })),
            );
        }
        div().flex().flex_col().gap_1().p_2().bg(rgb(0x262626)).border_b_1().border_color(rgb(0x4a4a4a)).child(Input::new(input).xsmall()).child(list).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn override_row(&mut self, entity: u64, field: &Field, index: usize, item: &Value, state: Option<&ZoneState>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let name = item.get("field").and_then(Value::as_str).unwrap_or_default().to_owned();
        let (target, path) = names(&name);
        let key = format!("{entity}|{ZONE}|.overrides|{index}|{name}");
        let id = |what: &str| SharedString::from(format!("{key}|{what}"));
        let label = format!("{} › {}", tr("Zone"), path);
        let binding = |slot: Slot, text: String| Binding { entity, component: ZONE.to_owned(), path: field.path.clone(), label: label.clone(), raw: field.raw.clone(), slot, text };
        let set = |value: Value, cx: &mut Context<Self>| {
            let named = Field { label: path.clone(), ..field.clone() };
            writes(entity, ZONE, &named, value, cx)
        };
        let known = state.and_then(|state| state.catalog.iter().find(|candidate| candidate.field == name));
        let value = item.get("value").and_then(shown);
        let control: AnyElement = match &value {
            Some(Shown::Number(number)) => {
                let input = self.input(&key, binding(Slot::ZoneNumber(index), format_float(*number)), window, cx);
                self.number_field(key.clone(), &input, None, cx)
            }
            Some(Shown::Switch(on)) => {
                let on = *on;
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::checkbox(id("switch"), on).on_click(set(with_value(&field.raw, index, json!({ "Switch": !on })), cx)))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if on { tr("On") } else { tr("Off") }))
                    .into_any_element()
            }
            // The preset of the weather: its name here, the grid of icons under the row.
            Some(Shown::Choice(selected)) if name == WEATHER_PRESET => {
                div().text_sm().child(tr_dyn(&value_text(&Shown::Choice(selected.clone())))).into_any_element()
            }
            Some(Shown::Choice(selected)) => {
                let options = known.map(|known| known.options.clone()).filter(|options| !options.is_empty()).unwrap_or_else(|| vec![selected.clone()]);
                let mut row = div().flex().gap_1().flex_wrap();
                for option in options {
                    let after = with_value(&field.raw, index, json!({ "Choice": option }));
                    row = row.child(ui::tool_button(id(&format!("choice-{option}")), ui::pretty_name(&option), option == *selected, set(after, cx)));
                }
                row.into_any_element()
            }
            Some(Shown::Vector(values)) => {
                let mut axes = div().flex().flex_wrap().gap_1().flex_1();
                for (axis, value) in values.iter().enumerate() {
                    let axis_key = format!("{key}|{axis}");
                    let input = self.input(&axis_key, binding(Slot::ZoneVector(index, axis, *values), format_float(*value)), window, cx);
                    axes = axes.child(self.number_field(axis_key, &input, Some((["X", "Y", "Z"][axis].to_owned(), ui::axis_color(axis).into())), cx));
                }
                axes.into_any_element()
            }
            Some(Shown::Color(color)) => match reflect::color_linear(color) {
                Some(linear) => {
                    let target = super::ColorTarget { entity, component: ZONE.to_owned(), path: field.path.clone(), label: label.clone(), script: None, zone: Some(index) };
                    let raw = field.raw.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            crate::material::fields::color_swatch(id("swatch"), crate::material::fields::swatch_color(linear))
                                .tooltip(ui::tooltip(tr("Choose a color")))
                                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                    this.open_picker(target.clone(), raw.clone(), linear, event.position(), Some(window), cx);
                                })),
                        )
                        .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(value_text(&Shown::Color(color.clone()))))
                        .into_any_element()
                }
                None => crate::number_box::read_only(SharedString::from(color.to_string())),
            },
            None => crate::number_box::read_only(SharedString::from(item.get("value").map(Value::to_string).unwrap_or_default())),
        };

        // What the level has and what the viewport shows now: the zone at work.
        let here = state.and_then(|state| state.fields.iter().find(|shown| shown.field == name));
        let mut tip = name.clone();
        if let Some(here) = here {
            tip.push('\n');
            tip.push_str(&trf("Level: {level}\nHere: {value}", &[("level", &here.level), ("value", &here.value)]));
        }
        if state.is_some() && known.is_none() {
            tip.push('\n');
            tip.push_str(tr("The level has no such value: this override does nothing.").as_ref());
        }
        let missing = state.is_some() && known.is_none();
        let readout = here.filter(|_| matches!(value, Some(Shown::Number(_) | Shown::Switch(_) | Shown::Choice(_)))).map(|here| {
            div()
                .pl(px(126.))
                .pr(px(28.))
                .pb(px(2.))
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(trf("Level {level} → here {value}", &[("level", &short_number(&here.level)), ("value", &short_number(&here.value))]))
        });
        let presets = match &value {
            // The same grid as the Sky's.
            Some(Shown::Choice(selected)) if name == WEATHER_PRESET => {
                let (raw, named) = (field.raw.clone(), Field { label: path.clone(), ..field.clone() });
                Some(self.preset_grid(&format!("zone-{entity}-{index}"), selected, cx, move |preset, cx| {
                    Box::new(writes(entity, ZONE, &named, with_value(&raw, index, json!({ "Choice": preset })), cx))
                }))
            }
            _ => None,
        };
        let remove = row_button(id("remove"), "trash", tr("Remove this override")).on_click(set(without(&field.raw, index), cx));
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(26.))
                    .px_2()
                    .child(
                        div()
                            .id(id("name"))
                            .w(px(112.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .text_xs()
                            .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().when(missing, |this| this.text_color(rgb(0xe8b04b))).child(path.clone()))
                            .child(div().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(target))
                            .tooltip(ui::tooltip(SharedString::from(tip))),
                    )
                    .child(div().flex().flex_1().min_w(px(0.)).child(control))
                    .child(div().w(px(20.)).flex_none().child(remove)),
            )
            .children(readout)
            .children(presets)
            .into_any_element()
    }
}

/// A value in a few characters, for the lists.
fn value_text(value: &Shown) -> String {
    match value {
        Shown::Number(number) => format_float(*number),
        Shown::Vector(values) => values.iter().map(|value| format_float(*value)).collect::<Vec<_>>().join("  "),
        Shown::Switch(on) => (if *on { tr("On") } else { tr("Off") }).to_string(),
        // A preset of the weather is a path: its name is enough.
        Shown::Choice(name) => ui::pretty_name(name.rsplit('/').next().unwrap_or(name).trim_end_matches(".oxweather")),
        Shown::Color(color) => reflect::color_linear(color)
            .map(|[r, g, b, _]| {
                let channel = |x: f32| (reflect::linear_to_srgb(x).clamp(0.0, 1.0) * 255.0).round() as u8;
                format!("#{:02X}{:02X}{:02X}", channel(r), channel(g), channel(b))
            })
            .unwrap_or_default(),
    }
}

/// A number the game printed in full (`0.019999999`), as Details writes numbers.
fn short_number(text: &str) -> String {
    text.parse::<f64>().map(format_float).unwrap_or_else(|_| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> Value {
        json!([
            { "field": "RenderSettings.height_fog.density", "value": { "Number": 0.02 } },
            { "field": "RenderSettings.height_fog.enabled", "value": { "Switch": true } },
            { "field": "RenderSettings.wind", "value": { "Vector": [1.0, 2.0, 3.0] } },
            { "field": "RenderSettings.height_fog.color", "value": { "Color": { "LinearRgba": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } } } },
            { "field": "RenderSettings.anti_aliasing", "value": { "Choice": "Taa" } },
        ])
    }

    #[test]
    fn the_values_of_an_override_are_read_by_kind() {
        let list = list();
        let value = |index: usize| shown(&list[index]["value"]);
        assert_eq!(value(0), Some(Shown::Number(0.02)));
        assert_eq!(value(1), Some(Shown::Switch(true)));
        assert_eq!(value(2), Some(Shown::Vector([1.0, 2.0, 3.0])));
        assert!(matches!(value(3), Some(Shown::Color(_))));
        assert_eq!(value(4), Some(Shown::Choice("Taa".into())));
        // Reflection may wrap the content of a variant in an array.
        assert_eq!(shown(&json!({ "Number": [0.5] })), Some(Shown::Number(0.5)));
        assert_eq!(shown(&json!({ "Vector": [[1.0, 0.0, 0.0]] })), Some(Shown::Vector([1.0, 0.0, 0.0])));
    }

    #[test]
    fn a_change_rewrites_the_list_and_leaves_the_rest() {
        let list = list();
        let changed = with_number(&list, 0, 0.5);
        assert_eq!(changed[0]["value"], json!({ "Number": 0.5 }));
        assert_eq!(changed[1], list[1]);
        assert_eq!(with_axis(&list, 2, 1, [1.0, 2.0, 3.0], 9.0)[2]["value"], json!({ "Vector": [1.0, 9.0, 3.0] }));
        let recolored = with_color(&list, 3, [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(recolored[3]["value"]["Color"]["LinearRgba"]["green"], json!(1.0));
        assert_eq!(without(&list, 1).as_array().unwrap().len(), 4);
        let added = with_added(&list, &TargetField { field: "RenderSettings.exposure.ev100".into(), value: json!({ "Number": 9.7 }), options: Vec::new() });
        assert_eq!(added[5], json!({ "field": "RenderSettings.exposure.ev100", "value": { "Number": 9.7 } }));
    }

    #[test]
    fn a_field_is_named_as_the_panels_name_it() {
        assert_eq!(names("RenderSettings.height_fog.density"), ("Render Settings".to_owned(), "Height Fog › Density".to_owned()));
    }

    #[test]
    fn the_strip_follows_the_gradient_of_the_game() {
        let plain = json!({ "center": 1.0, "edge": 0.0, "middle": false, "middle_position": 0.5, "middle_value": 0.5 });
        assert_eq!(gradient_at(&plain, 0.25), 0.75);
        let with_middle = json!({ "center": 1.0, "edge": 0.0, "middle": true, "middle_position": 0.8, "middle_value": 0.9 });
        assert!((gradient_at(&with_middle, 0.4) - 0.95).abs() < 1e-9);
        assert!((gradient_at(&with_middle, 0.9) - 0.45).abs() < 1e-9);
        assert_eq!(gradient_at(&with_middle, 2.0), 0.0);
    }
}
