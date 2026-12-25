//! The settings of an entity's Tarsia script in Details: one row per public
//! field of the script's component, with the right control (number with the
//! `@range` bar and `@unit`, on/off, text, three axes), the `///` comment as
//! tooltip and a button back to the script's value.
//!
//! The values live in `TarsiaScript.overrides` (saved with the level); a row
//! without an override shows the script's default. The fields come from the
//! game (`oxide.tarsia.fields`). The script and component rows above them are
//! an asset picker and a menu of the components the `.ox` file declares, read
//! by the editor itself so they work before Play.

use super::{Binding, DetailsPanel, Slot, format_float, writes};
use crate::i18n::{tr, trf};
use crate::reflect::Field;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, App, Context, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::{Disableable as _, Sizable as _};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::SystemTime;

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

/// The names of the `component`s a Tarsia source declares, in order.
pub fn component_names(source: &str) -> Vec<String> {
    use oxide_tarsia::span::FileId;
    let lexed = oxide_tarsia::lexer::lex(FileId(0), source);
    oxide_tarsia::parser::parse(FileId(0), &lexed)
        .module
        .items
        .iter()
        .filter_map(|item| match item {
            oxide_tarsia::ast::Item::Component(component) => Some(component.name.name.clone()),
            _ => None,
        })
        .collect()
}

thread_local! {
    /// The components of each script file, kept until the file changes.
    static COMPONENTS: RefCell<HashMap<String, (Option<SystemTime>, Vec<String>)>> = RefCell::default();
}

/// The components of a script of the project; `None` if the file cannot be read.
pub fn script_components(script: &str, cx: &App) -> Option<Vec<String>> {
    let script = script.trim_start_matches(['/', '\\']);
    if script.is_empty() {
        return None;
    }
    let file = crate::project::ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(script);
    let modified = std::fs::metadata(&file).ok()?.modified().ok();
    COMPONENTS.with(|cache| {
        if let Some((when, names)) = cache.borrow().get(script)
            && *when == modified
        {
            return Some(names.clone());
        }
        let names = component_names(&std::fs::read_to_string(&file).ok()?);
        cache.borrow_mut().insert(script.to_owned(), (modified, names.clone()));
        Some(names)
    })
}

/// The component the game runs for `script` and `component`: the named one,
/// or the first one of the script when the name is empty.
pub fn effective_component<'a>(component: &'a str, names: &'a [String]) -> Option<&'a str> {
    if component.is_empty() { names.first().map(String::as_str) } else { names.iter().find(|name| *name == component).map(String::as_str) }
}

/// The whole `TarsiaScript` value with a new script; the component follows
/// when the new script does not declare it.
pub fn with_script(raw: &Value, script: &str, names: &[String]) -> Value {
    let mut value = raw.clone();
    let component = raw.get("component").and_then(Value::as_str).unwrap_or_default();
    value["script"] = json!(script);
    if !names.iter().any(|name| name == component) {
        value["component"] = json!(names.first().cloned().unwrap_or_default());
    }
    value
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

/// A `color` setting as text (`r, g, b, a`, linear) to its four channels;
/// without the alpha it is opaque.
pub fn color(text: &str) -> Option<[f64; 4]> {
    let inner = text.trim().trim_start_matches("color(").trim_start_matches('(').trim_end_matches(')');
    let numbers: Vec<f64> = inner.split(',').filter_map(|part| part.trim().parse().ok()).collect();
    match numbers.len() {
        3 => Some([numbers[0], numbers[1], numbers[2], 1.0]),
        4 => Some([numbers[0], numbers[1], numbers[2], numbers[3]]),
        _ => None,
    }
}

/// The text of a `color` override.
pub fn color_text(rgba: [f64; 4]) -> String {
    rgba.iter().map(|channel| number_text(*channel, false)).collect::<Vec<_>>().join(", ")
}

impl DetailsPanel {
    /// The script row: an asset picker. A new script also picks its first
    /// component when the current one is not in it.
    pub(super) fn script_asset(&mut self, entity: u64, whole: &Field, field: &Field, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        // The runtime also accepts "/Player.ox" or "\\Player.ox"; the asset database knows "Player.ox".
        let script = whole.raw.get("script").and_then(Value::as_str).unwrap_or_default();
        let current = script.trim_start_matches(['/', '\\']).replace('\\', "/");
        let (panel, whole) = (cx.entity().downgrade(), whole.clone());
        let pick = move |path: String, _: &mut Window, cx: &mut App| {
            let names = script_components(&path, cx).unwrap_or_default();
            let after = with_script(&whole.raw, &path, &names);
            let named = Field { label: tr("Script").to_string(), ..whole.clone() };
            let _ = panel.update(cx, |this, cx| this.write(entity, TARSIA_SCRIPT, &named, after, cx));
        };
        let picker = crate::asset_picker::field(format!("{entity}|{TARSIA_SCRIPT}|script"), &current, vec![oxide_project::AssetKind::Script], pick, cx);
        ui::property_row(super::row_label(&field.label, depth), picker).into_any_element()
    }

    /// The component row: a menu of the components the script declares.
    /// Empty and disabled without a script; red when the name is not in it.
    pub(super) fn script_component(&mut self, entity: u64, whole: &Field, field: &Field, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let script = whole.raw.get("script").and_then(Value::as_str).unwrap_or_default().to_owned();
        let component = whole.raw.get("component").and_then(Value::as_str).unwrap_or_default().to_owned();
        let names = script_components(&script, cx);
        let id = SharedString::from(format!("{entity}|{TARSIA_SCRIPT}|component"));
        let control: AnyElement = match &names {
            None => crate::number_box::read_only(SharedString::default()),
            Some(names) => {
                let shown = effective_component(&component, names).map(str::to_owned);
                let label = match &shown {
                    Some(name) => name.clone(),
                    None if component.is_empty() => tr("None").to_string(),
                    None => component.clone(),
                };
                let (panel, whole, items, checked) = (cx.entity().downgrade(), whole.clone(), names.clone(), shown.clone());
                let button = Button::new(id).label(SharedString::from(format!("{label} ▾"))).xsmall().disabled(names.is_empty()).dropdown_menu(move |mut menu, _, _| {
                    for name in &items {
                        let (panel, whole, name) = (panel.clone(), whole.clone(), name.clone());
                        menu = menu.item(PopupMenuItem::new(SharedString::from(name.clone())).checked(checked.as_deref() == Some(name.as_str())).on_click(move |_, _, cx| {
                            let mut after = whole.raw.clone();
                            after["component"] = json!(name);
                            let named = Field { label: tr("Component").to_string(), ..whole.clone() };
                            let _ = panel.update(cx, |this, cx| this.write(entity, TARSIA_SCRIPT, &named, after, cx));
                        }));
                    }
                    menu.scrollable(true)
                });
                let mut column = div().w_full().min_w_0().flex().flex_col().gap(px(2.)).py(px(2.)).child(div().flex().child(button));
                if shown.is_none() && !component.is_empty() {
                    let text = if names.is_empty() {
                        trf("“{name}” is not in the script, which declares no component.", &[("name", &component)])
                    } else {
                        trf("“{name}” is not in the script. Choose one of: {names}.", &[("name", &component), ("names", &names.join(", "))])
                    };
                    column = column.child(div().w_full().text_xs().text_color(rgb(ui::ERROR)).child(text));
                } else if names.is_empty() {
                    column = column.child(div().w_full().text_xs().text_color(rgb(ui::ERROR)).child(tr("The script declares no component.")));
                }
                column.into_any_element()
            }
        };
        ui::property_row(super::row_label(&field.label, depth), control).into_any_element()
    }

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
                tr("Choose a component of the script to see its settings.")
            } else {
                tr("This script has no settings.")
            };
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text));
        }
        if !Session::global(cx).read(cx).playing {
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("The script runs when you press Play.")));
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
            "actor" => {
                let (panel, whole, name) = (cx.entity().downgrade(), field.clone(), row.name.clone());
                let pick = move |path: String, _: &mut Window, cx: &mut App| {
                    let after = with_override(&whole.raw, &name, Some(path).filter(|path| !path.is_empty()));
                    let named = Field { label: name.clone(), ..whole.clone() };
                    let _ = panel.update(cx, |this, cx| this.write(entity, TARSIA_SCRIPT, &named, after, cx));
                };
                // `actor?` has no actor as `none`.
                let current = if row.value == "none" { "" } else { &row.value };
                crate::asset_picker::field(key.clone(), current, vec![oxide_project::AssetKind::Actor], pick, cx)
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
            "color" if let Some(rgba) = color(&row.value) => {
                // The swatch opens the colour picker, the channels one per row.
                let mut channels = div().flex().flex_col().gap(px(3.)).flex_1().min_w(px(0.));
                for (index, value) in rgba.iter().enumerate() {
                    let channel_key = format!("{key}|c{index}");
                    let input = self.input(&channel_key, binding(Slot::ScriptColor(row.name.clone(), index, rgba), format_float(*value)), window, cx);
                    let letter = ["R", "G", "B", "A"][index].to_owned();
                    let color = [ui::AXIS_X, ui::AXIS_Y, ui::AXIS_Z, ui::TEXT_DIM][index];
                    channels = channels.child(div().flex().child(self.number_field(channel_key, &input, Some((letter, rgb(color).into())), cx)));
                }
                let linear = rgba.map(|c| c as f32);
                let target = super::ColorTarget {
                    entity,
                    component: TARSIA_SCRIPT.to_owned(),
                    path: field.path.clone(),
                    label: label.clone(),
                    script: Some(row.name.clone()),
                    zone: None,
                };
                let raw = field.raw.clone();
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap(px(6.))
                    .child(
                        crate::material::fields::color_swatch(id("swatch"), crate::material::fields::swatch_color(linear))
                            .tooltip(ui::tooltip(tr("Choose a color")))
                            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                                this.open_picker(target.clone(), raw.clone(), linear, event.position(), Some(window), cx);
                            })),
                    )
                    .child(channels)
                    .into_any_element()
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
        let reset = row.overridden.then(|| super::reset_button(id("reset"), tr("Reset to the script's value")).on_click(set(None, cx)));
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
    fn the_components_of_a_script() {
        let source = "component Guard {\n    initial state Idle { wait tick }\n}\nsystem Waves {}\ncomponent Beacon {\n    initial state On { wait tick }\n}\n";
        let names = component_names(source);
        assert_eq!(names, ["Guard", "Beacon"]);
        assert_eq!(effective_component("", &names), Some("Guard"));
        assert_eq!(effective_component("Beacon", &names), Some("Beacon"));
        assert_eq!(effective_component("Guardian", &names), None);
    }

    #[test]
    fn a_new_script_keeps_the_component_only_if_it_declares_it() {
        let raw = json!({ "script": "a.ox", "component": "Guard", "enabled": true, "overrides": [] });
        let kept = with_script(&raw, "b.ox", &["Beacon".into(), "Guard".into()]);
        assert_eq!((kept["script"].as_str(), kept["component"].as_str()), (Some("b.ox"), Some("Guard")));
        let first = with_script(&raw, "c.ox", &["Beacon".into()]);
        assert_eq!(first["component"].as_str(), Some("Beacon"));
        assert_eq!(with_script(&raw, "d.ox", &[])["component"].as_str(), Some(""));
    }

    #[test]
    fn colors_as_text() {
        assert_eq!(color("1, 0.5, 0, 0.25"), Some([1.0, 0.5, 0.0, 0.25]));
        assert_eq!(color("color(1, 0, 0)"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(color("1, 2"), None);
        assert_eq!(color_text([1.0, 0.5, 0.0, 1.0]), "1, 0.5, 0, 1");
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
