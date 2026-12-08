//! The settings of an entity's Tarsia script in Details: one row per public
//! field of the script's component, with the right control (number with the
//! `@range` bar and `@unit`, on/off, text, three axes), the `///` comment as
//! tooltip and a button back to the script's value.
//!
//! The values live in `TarsiaScript.overrides` (saved with the level); a row
//! without an override shows the script's default. The fields come from the
//! game (`oxide.tarsia.fields`), so the editor never parses `.ox` files.

use super::{Binding, DetailsPanel, Slot, format_float, row_button, writes};
use crate::i18n::{tr, trf};
use crate::reflect::Field;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px, rgb};
use serde_json::{Value, json};

pub const TARSIA_SCRIPT: &str = crate::brp::TARSIA_SCRIPT;

/// A field of the script, as the game describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptField {
    pub name: String,
    pub kind: String,
    pub doc: Option<String>,
    pub unit: Option<String>,
    pub range: Option<(f64, f64)>,
    pub default: String,
    /// The value now: the override if there is one, else the running value.
    pub value: String,
    pub overridden: bool,
}

/// The fields of `oxide.tarsia.fields`, with the overrides of the component
/// taking the place of the running values.
pub fn fields(reply: &Value, overrides: &Value) -> Vec<ScriptField> {
    let own = |name: &str| {
        overrides
            .as_array()
            .into_iter()
            .flatten()
            .find(|item| item.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|item| item.get("value").and_then(Value::as_str))
            .map(str::to_owned)
    };
    reply
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
            let name = text("name")?;
            let range = item.get("range").and_then(Value::as_array).and_then(|range| Some((range.first()?.as_f64()?, range.get(1)?.as_f64()?)));
            let overridden = own(&name);
            Some(ScriptField {
                kind: text("kind").unwrap_or_default(),
                doc: text("doc"),
                unit: text("unit"),
                range,
                default: text("default").unwrap_or_default(),
                value: overridden.clone().or_else(|| text("value")).unwrap_or_default(),
                overridden: overridden.is_some(),
                name,
            })
        })
        .collect()
}

/// The override list with `name` set to `value`, or removed with `None`.
pub fn with_override(raw: &Value, name: &str, value: Option<String>) -> Value {
    let mut list = raw.as_array().cloned().unwrap_or_default();
    let at = list.iter().position(|item| item.get("name").and_then(Value::as_str) == Some(name));
    match (at, value) {
        (Some(at), Some(value)) => list[at]["value"] = json!(value),
        (Some(at), None) => {
            list.remove(at);
        }
        (None, Some(value)) => list.push(json!({ "name": name, "value": value })),
        (None, None) => {}
    }
    Value::Array(list)
}

/// A number as override text: short, without trailing zeros.
pub fn number_text(value: f64, integer: bool) -> String {
    if integer {
        return (value.round() as i64).to_string();
    }
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" { "0".to_owned() } else { text.to_owned() }
}

/// The three numbers of a `vec3` override (`"1, 2, 3"`).
pub fn vector(text: &str) -> Option<[f64; 3]> {
    let numbers: Vec<f64> = text.split(',').filter_map(|part| part.trim().parse().ok()).collect();
    (numbers.len() == 3).then(|| [numbers[0], numbers[1], numbers[2]])
}

impl DetailsPanel {
    /// The "Script Settings" box. `field` is the `overrides` field of the
    /// component.
    pub(super) fn script_settings(&mut self, entity: u64, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let reply = Session::global(cx).read(cx).details.as_ref().filter(|details| details.entity == entity).and_then(|details| details.components.script_fields.clone());
        let component = reply.as_ref().and_then(|reply| reply.get("component")).and_then(Value::as_str).map(str::to_owned);
        let rows = reply.as_ref().map(|reply| fields(reply, &field.raw)).unwrap_or_default();
        let title: SharedString = match &component {
            Some(name) => trf("Script Settings · {name}", &[("name", name)]).into(),
            None => tr("Script Settings"),
        };
        let mut column = div()
            .flex()
            .flex_col()
            .mx_2()
            .my_1()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(rgb(ui::BORDER))
            .bg(rgb(0x202020))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(22.))
                    .text_xs()
                    .child(crate::icons::icon("script", crate::icons::SCRIPT_COLOR, 13.))
                    .child(title),
            );
        if rows.is_empty() {
            let text = if reply.is_none() {
                tr("The settings appear when the game runs the script.")
            } else if component.is_none() {
                tr("The script has no component with this name.")
            } else {
                tr("This script has no settings.")
            };
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text));
        }
        for row in rows {
            column = column.child(self.script_row(entity, field, row, window, cx));
        }
        column.into_any_element()
    }

    fn script_row(&mut self, entity: u64, field: &Field, row: ScriptField, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("{entity}|{TARSIA_SCRIPT}|.overrides|{}", row.name);
        let id = |what: &str| SharedString::from(format!("{key}|{what}"));
        let label = format!("{} › {}", row.name, tr("Script Settings"));
        let binding = |slot: Slot, text: String| Binding {
            entity,
            component: TARSIA_SCRIPT.to_owned(),
            path: field.path.clone(),
            label: label.clone(),
            raw: field.raw.clone(),
            slot,
            text,
        };
        let set = |value: Option<String>, cx: &mut Context<Self>| {
            let named = Field { label: row.name.clone(), ..field.clone() };
            writes(entity, TARSIA_SCRIPT, &named, with_override(&field.raw, &row.name, value), cx)
        };
        let control: AnyElement = match row.kind.as_str() {
            "float" | "int" | "duration" | "angle" => {
                let integer = row.kind == "int";
                let unit = row.unit.clone().or_else(|| match row.kind.as_str() {
                    "duration" => Some("s".to_owned()),
                    "angle" => Some("°".to_owned()),
                    _ => None,
                });
                let value = row.value.trim_end_matches("deg").trim_end_matches('s').trim().parse::<f64>().unwrap_or(0.);
                let slot = Slot::ScriptNumber { name: row.name.clone(), range: row.range, unit, integer };
                let text = if integer { number_text(value, true) } else { format_float(value) };
                let input = self.input(&key, binding(slot, text), window, cx);
                self.number_field(key.clone(), &input, None, cx)
            }
            "bool" => {
                let on = row.value == "true";
                ui::checkbox(id("bool"), on).on_click(set(Some((!on).to_string()), cx)).into_any_element()
            }
            "string" => {
                let input = self.input(&key, binding(Slot::ScriptText(row.name.clone()), row.value.clone()), window, cx);
                crate::material::fields::text_box(&input).into_any_element()
            }
            "vec3" if let Some(values) = vector(&row.value) => {
                let mut axes = div().flex().flex_wrap().gap_1().flex_1();
                for (axis, value) in values.iter().enumerate() {
                    let axis_key = format!("{key}|{axis}");
                    let input = self.input(&axis_key, binding(Slot::ScriptVector(row.name.clone(), axis, values), format_float(*value)), window, cx);
                    axes = axes.child(self.number_field(axis_key, &input, Some((["X", "Y", "Z"][axis].to_owned(), ui::axis_color(axis).into())), cx));
                }
                axes.into_any_element()
            }
            _ => crate::number_box::read_only(SharedString::from(row.value.clone())),
        };
        let mut tip = row.doc.clone().unwrap_or_default();
        if let Some((min, max)) = row.range {
            let unit = row.unit.clone().map(|unit| format!(" {unit}")).unwrap_or_default();
            if !tip.is_empty() {
                tip.push('\n');
            }
            tip.push_str(&trf("From {min} to {max}{unit}", &[("min", &format_float(min)), ("max", &format_float(max)), ("unit", &unit)]));
        }
        if !tip.is_empty() {
            tip.push('\n');
        }
        tip.push_str(&trf("Script value: {value}", &[("value", &row.default)]));
        let reset = row.overridden.then(|| row_button(id("reset"), "reset", tr("Reset to the script's value")).on_click(set(None, cx)));
        let name = div()
            .id(id("name"))
            .flex()
            .items_center()
            .gap_1()
            .child(div().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(ui::pretty_name(&row.name)))
            .when(row.overridden, |this| this.child(div().size(px(5.)).flex_none().rounded_full().bg(rgb(ui::ACCENT))))
            .tooltip(ui::tooltip(SharedString::from(tip)));
        ui::property_row(ui::property_label(name, 0), div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(div().flex_1().min_w(px(0.)).child(control)).child(div().w(px(20.)).flex_none().children(reset)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> Value {
        json!({
            "component": "Hunter",
            "fields": [
                { "name": "sight", "kind": "float", "doc": "How far it sees.", "unit": "m", "range": [0.0, 50.0], "default": "7", "value": "7", "overridden": false },
                { "name": "alert", "kind": "bool", "doc": null, "unit": null, "range": null, "default": "false", "value": "true", "overridden": false },
            ]
        })
    }

    #[test]
    fn overrides_take_the_place_of_running_values() {
        let rows = fields(&reply(), &json!([{ "name": "sight", "value": "12.5" }]));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].value.as_str(), rows[0].overridden, rows[0].range, rows[0].unit.as_deref()), ("12.5", true, Some((0.0, 50.0)), Some("m")));
        assert_eq!((rows[1].value.as_str(), rows[1].overridden), ("true", false));
    }

    #[test]
    fn setting_and_resetting_an_override() {
        let set = with_override(&json!([]), "sight", Some("9".into()));
        assert_eq!(set, json!([{ "name": "sight", "value": "9" }]));
        assert_eq!(with_override(&set, "sight", Some("3".into())), json!([{ "name": "sight", "value": "3" }]));
        assert_eq!(with_override(&set, "sight", None), json!([]));
    }

    #[test]
    fn numbers_and_vectors_as_text() {
        assert_eq!(number_text(3.30001, false), "3.3");
        assert_eq!(number_text(7.0, false), "7");
        assert_eq!(number_text(2.6, true), "3");
        assert_eq!(vector("1, 0.5, -2"), Some([1.0, 0.5, -2.0]));
        assert_eq!(vector("1, 2"), None);
    }
}
