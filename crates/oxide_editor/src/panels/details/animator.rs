//! The parameters of an `Animator`: one per row with its control, taken from the
//! chosen animation graph. The component saves only the changed ones; the
//! others take the graph's default.

use super::{Binding, DetailsPanel, Slot, format_float, row_button, writes};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::reflect::Field;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px, rgb};
use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, Motion, ParamDef, ParamValue, methods};
use serde_json::{Value, json};
use std::time::SystemTime;

pub const ANIMATOR: &str = "oxide_animation::animator::Animator";

/// The graph read from the Content, until the file changes.
pub struct LoadedGraph {
    path: String,
    modified: Option<SystemTime>,
    graph: Option<AnimGraphDef>,
}

impl DetailsPanel {
    /// The parameters of the graph `path`; `None` if the graph cannot be read (or it is a
    /// model, which has none).
    fn graph_of(&mut self, path: &str, cx: &Context<Self>) -> Option<&AnimGraphDef> {
        let file = ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(path);
        let modified = std::fs::metadata(&file).and_then(|data| data.modified()).ok();
        if self.anim_graph.as_ref().is_none_or(|loaded| loaded.path != path || loaded.modified != modified) {
            let text = path.ends_with(".oxanim").then(|| std::fs::read_to_string(&file).ok()).flatten();
            let graph = text.and_then(|text| ron::from_str(&text).ok());
            self.anim_graph = Some(LoadedGraph { path: path.to_owned(), modified, graph });
        }
        self.anim_graph.as_ref()?.graph.as_ref()
    }

    /// The parameter rows. `animator` is the whole component, `field` its
    /// `params` field.
    pub(super) fn animator_params(&mut self, entity: u64, animator: &Value, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path = animator.get("graph").and_then(Value::as_str).unwrap_or_default().to_owned();
        let graph = self.graph_of(&path, cx).cloned();
        let known = graph.is_some();
        let graph = graph.unwrap_or_default();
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
                    .child(crate::icons::icon("animation", 0xb8b8b8, 13.))
                    .child(tr("Animation Parameters")),
            );
        let rows = rows(&graph, known, &field.raw);
        if rows.is_empty() {
            let text = if path.is_empty() { tr("Choose a graph to see its parameters.") } else { tr("This graph has no parameters.") };
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text));
        }
        for row in rows {
            column = column.child(self.param_row(entity, field, &graph, known, row, window, cx));
        }
        column.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn param_row(&mut self, entity: u64, field: &Field, graph: &AnimGraphDef, known: bool, row: Row, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = format!("{entity}|{ANIMATOR}|.params|{}", row.name);
        let id = |what: &str| SharedString::from(format!("{key}|{what}"));
        let set = |value: Option<Value>, cx: &mut Context<Self>| {
            let named = Field { label: row.name.clone(), ..field.clone() };
            writes(entity, ANIMATOR, &named, with_param(&field.raw, &row.name, value), cx)
        };
        let (color, kind) = match row.value {
            ParamValue::Float(_) => (0x8fce5a, tr("Number")),
            ParamValue::Bool(_) => (0xd0503c, tr("On or off")),
            ParamValue::Trigger => (0xe8b04b, tr("Trigger: fires once")),
        };
        let control = match row.value {
            ParamValue::Float(value) => {
                let binding = Binding {
                    entity,
                    component: ANIMATOR.to_owned(),
                    path: field.path.clone(),
                    label: format!("Animator › {}", row.name),
                    raw: field.raw.clone(),
                    slot: Slot::AnimParam(row.name.clone()),
                    text: format_float(value as f64),
                };
                let input = self.input(&key, binding, window, cx);
                self.number_field(key.clone(), &input, None, cx)
            }
            ParamValue::Bool(on) => {
                let label = if on { tr("On") } else { tr("Off") };
                ui::tool_button(id("bool"), label, on, set(Some(json!({ "Bool": !on })), cx)).into_any_element()
            }
            ParamValue::Trigger => {
                let name = row.name.clone();
                // It holds for a moment: it is not a value to save or to undo.
                let fire = cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
                    let Some(client) = Session::global(cx).read(cx).client() else { return };
                    let params = json!({ "entity": entity, "name": name, "value": true });
                    cx.background_executor()
                        .spawn(async move {
                            let _ = client.call(methods::SET_PARAM, Some(params));
                        })
                        .detach();
                });
                ui::tool_button(id("fire"), tr("Fire"), false, fire).into_any_element()
            }
        };
        let hint = match (known && !row.in_graph, usage(graph, &row.name)) {
            (true, _) => tr("The graph does not have this parameter").to_string(),
            (_, used) if used.is_empty() => kind.to_string(),
            (_, used) => trf("{kind}. Drives {used}", &[("kind", &kind), ("used", &used.join(", "))]).to_string(),
        };
        let reset_hint = if known && !row.in_graph { tr("Remove") } else { tr("Reset to the graph's value") };
        let reset = row.changed.then(|| {
            if known && !row.in_graph { row_button(id("reset"), "trash", reset_hint) } else { super::reset_button(id("reset"), reset_hint) }.on_click(set(None, cx))
        });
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
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(div().size(px(7.)).flex_none().rounded_full().bg(rgb(color)))
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .when(known && !row.in_graph, |this| this.text_color(rgb(ui::TEXT_DIM)))
                            .child(row.name.clone()),
                    )
                    .tooltip(ui::tooltip(SharedString::from(hint))),
            )
            .child(div().flex().flex_1().min_w(px(0.)).child(control))
            .child(div().w(px(20.)).flex_none().children(reset))
            .into_any_element()
    }
}

#[derive(Debug, PartialEq)]
struct Row {
    name: String,
    value: ParamValue,
    in_graph: bool,
    /// Different from the graph's value.
    changed: bool,
}

/// The parameters of the graph with the current value, then those the component
/// has and the graph does not. With a graph that cannot be read (`known` false)
/// those of the component remain.
fn rows(graph: &AnimGraphDef, known: bool, saved: &Value) -> Vec<Row> {
    let saved: Vec<(&str, ParamValue)> = saved.as_array().into_iter().flatten().filter_map(|item| Some((item.get("name")?.as_str()?, value_of(item.get("value")?)?))).collect();
    let mut rows: Vec<Row> = graph
        .parameters
        .iter()
        .map(|ParamDef { name, default }| {
            let own = saved.iter().find(|(saved, _)| saved == name).map(|(_, value)| *value);
            let value = match (default, own) {
                (ParamValue::Trigger, _) => ParamValue::Trigger,
                (ParamValue::Float(_), Some(ParamValue::Bool(on))) => ParamValue::Float(if on { 1.0 } else { 0.0 }),
                (ParamValue::Bool(_), Some(ParamValue::Float(number))) => ParamValue::Bool(number > 0.5),
                (_, Some(own)) => own,
                (_, None) => *default,
            };
            Row { name: name.clone(), value, in_graph: true, changed: value != *default }
        })
        .collect();
    for (name, value) in saved {
        if !rows.iter().any(|row| row.name == name) {
            rows.push(Row { name: name.to_owned(), value, in_graph: false, changed: known });
        }
    }
    rows
}

/// `{"Float": 1.0}` o `{"Bool": true}`.
fn value_of(value: &Value) -> Option<ParamValue> {
    let content = |name: &str| match value.get(name)? {
        Value::Array(items) => items.first(),
        other => Some(other),
    };
    if let Some(number) = content("Float").and_then(Value::as_f64) {
        return Some(ParamValue::Float(number as f32));
    }
    content("Bool").and_then(Value::as_bool).map(ParamValue::Bool)
}

/// The list of parameters with `name` changed, or removed.
pub fn with_param(raw: &Value, name: &str, value: Option<Value>) -> Value {
    let mut list = raw.as_array().cloned().unwrap_or_default();
    let at = list.iter().position(|item| item.get("name").and_then(Value::as_str) == Some(name));
    match (at, value) {
        (Some(at), Some(value)) => list[at]["value"] = value,
        (Some(at), None) => {
            list.remove(at);
        }
        (None, Some(value)) => list.push(json!({ "name": name, "value": value })),
        (None, None) => {}
    }
    Value::Array(list)
}

/// What a parameter drives: states, layers and transitions.
fn usage(graph: &AnimGraphDef, name: &str) -> Vec<String> {
    let mut used = Vec::new();
    for layer in &graph.layers {
        if layer.weight_param == name {
            used.push(trf("the {layer} layer", &[("layer", &layer.name)]).to_string());
        }
        for state in &layer.states {
            let driven = match &state.motion {
                Motion::BlendSpace1D { param, .. } => param == name,
                Motion::BlendSpace2D { x, y, .. } => x == name || y == name,
                _ => false,
            };
            if driven {
                used.push(state.name.clone());
            }
        }
        for transition in &layer.transitions {
            if transition.when.iter().any(|condition| condition.param == name) {
                let from = if transition.from == ANY_STATE { tr("any state").to_string() } else { transition.from.clone() };
                used.push(format!("{from} → {}", transition.to));
            }
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> AnimGraphDef {
        let param = |name: &str, default| ParamDef { name: name.to_owned(), default };
        AnimGraphDef {
            parameters: vec![param("speed", ParamValue::Float(0.0)), param("wave", ParamValue::Bool(false)), param("jump", ParamValue::Trigger)],
            ..Default::default()
        }
    }

    #[test]
    fn parameters_come_from_the_graph() {
        let saved = json!([{ "name": "wave", "value": { "Bool": true } }, { "name": "old", "value": { "Float": 2.0 } }]);
        let rows = rows(&graph(), true, &saved);
        let names: Vec<_> = rows.iter().map(|row| (row.name.as_str(), row.value, row.in_graph, row.changed)).collect();
        assert_eq!(
            names,
            [
                ("speed", ParamValue::Float(0.0), true, false),
                ("wave", ParamValue::Bool(true), true, true),
                ("jump", ParamValue::Trigger, true, false),
                ("old", ParamValue::Float(2.0), false, true),
            ]
        );
    }

    #[test]
    fn setting_and_resetting_a_parameter() {
        let set = with_param(&json!([]), "speed", Some(json!({ "Float": 2.5 })));
        assert_eq!(set, json!([{ "name": "speed", "value": { "Float": 2.5 } }]));
        assert_eq!(with_param(&set, "speed", None), json!([]));
    }
}
