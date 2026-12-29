//! The parameters of a `ProceduralContent`: the numbers its graph leaves to who uses it, one
//! per row, with the limits the graph gives them. The component saves only those that are not
//! as in the graph.

use super::{Binding, DetailsPanel, Slot, format_float, reset_button, row_button, writes};
use crate::i18n::tr;
use crate::project::ProjectState;
use crate::reflect::Field;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*, px, rgb};
use oxide_procedural::{Graph, Parameter};
use serde_json::{Value, json};
use std::time::SystemTime;

pub use crate::component_info::PROCEDURAL_CONTENT;

/// The parameters of the graph read from the Content, until the file changes.
pub struct LoadedParameters {
    path: String,
    modified: Option<SystemTime>,
    parameters: Option<Vec<Parameter>>,
}

#[derive(Debug, PartialEq)]
struct Row {
    name: String,
    value: f64,
    /// Its limits; none if the graph does not have it.
    range: Option<(f64, f64)>,
    /// Not as in the graph.
    changed: bool,
}

impl DetailsPanel {
    /// The parameters of the graph `path`; `None` if it cannot be read.
    fn parameters_of(&mut self, path: &str, cx: &Context<Self>) -> Option<&[Parameter]> {
        let file = ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(path);
        let modified = std::fs::metadata(&file).and_then(|data| data.modified()).ok();
        if self.graph_parameters.as_ref().is_none_or(|loaded| loaded.path != path || loaded.modified != modified) {
            let graph = std::fs::read_to_string(&file).ok().and_then(|text| Graph::from_ron(&text).ok());
            self.graph_parameters = Some(LoadedParameters { path: path.to_owned(), modified, parameters: graph.map(|graph| graph.parameters()) });
        }
        self.graph_parameters.as_ref()?.parameters.as_deref()
    }

    /// The parameter rows. `content` is the whole component, `field` its `parameters` field.
    pub(super) fn procedural_parameters(&mut self, entity: u64, content: &Value, field: &Field, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path = content.get("graph").and_then(Value::as_str).unwrap_or_default().to_owned();
        let found = self.parameters_of(&path, cx).map(<[_]>::to_vec);
        let known = found.is_some();
        let rows = rows(&found.unwrap_or_default(), &field.raw);
        let convert = row_button(SharedString::from(format!("{entity}|convert")), "unpack", tr("Convert to Objects: puts its models in the level one by one, in the place of this object"));
        let convert = convert.on_click(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.convert_procedural(entity, cx)));
        let title = div().flex().items_center().gap_2().px_2().h(px(22.)).text_xs().child(crate::icons::icon("procedural-graph", 0xb8b8b8, 13.)).child(tr("Parameters"));
        let title = title.child(div().flex_1()).when(!Session::global(cx).read(cx).playing, |title| title.child(convert));
        let mut column = div().flex().flex_col().mx_2().my_1().py_1().rounded(px(4.)).border_1().border_color(rgb(ui::BORDER)).bg(rgb(0x202020)).child(title);
        if rows.is_empty() {
            let text = if path.is_empty() { tr("Choose a graph to see its parameters.") } else { tr("This graph has no parameters.") };
            column = column.child(div().px_2().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text));
        }
        for row in rows {
            let key = format!("{entity}|{PROCEDURAL_CONTENT}|.parameters|{}", row.name);
            let binding = Binding {
                entity,
                component: PROCEDURAL_CONTENT.to_owned(),
                path: field.path.clone(),
                label: format!("Procedural Content › {}", row.name),
                raw: field.raw.clone(),
                slot: Slot::GraphNumber(row.name.clone(), row.range),
                text: format_float(row.value),
            };
            let input = self.input(&key, binding, window, cx);
            let control = self.number_field(key.clone(), &input, None, cx);
            let gone = known && row.range.is_none();
            let hint = if gone { tr("The graph does not have this parameter") } else { tr("Only for this object: the graph and the other objects that use it stay as they are") };
            let id = |what: &str| SharedString::from(format!("{key}|{what}"));
            let reset = row.changed.then(|| {
                let named = Field { label: row.name.clone(), ..field.clone() };
                let button = if gone { row_button(id("reset"), "trash", tr("Remove")) } else { reset_button(id("reset"), tr("Reset to the graph's value")) };
                button.on_click(writes(entity, PROCEDURAL_CONTENT, &named, with_parameter(&field.raw, &row.name, None), cx))
            });
            let name = div()
                .id(id("name"))
                .w(px(112.))
                .flex_none()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_xs()
                .when(gone, |this| this.text_color(rgb(ui::TEXT_DIM)))
                .child(row.name.clone())
                .tooltip(ui::tooltip(hint));
            let row = div().flex().items_center().gap_2().min_h(px(26.)).px_2().child(name);
            column = column.child(row.child(div().flex().flex_1().min_w(px(0.)).child(control)).child(div().w(px(20.)).flex_none().children(reset)));
        }
        column.into_any_element()
    }
}

/// The parameters of the graph with the value they have here, then those that only the
/// component has.
fn rows(parameters: &[Parameter], saved: &Value) -> Vec<Row> {
    let own = |name: &str| saved.get(name).and_then(Value::as_f64);
    let mut rows: Vec<Row> = parameters
        .iter()
        .map(|parameter| {
            let default = f64::from(parameter.default);
            let value = own(&parameter.name).unwrap_or(default);
            // The two have been a number of 32 bits on the way.
            let changed = (value - default).abs() > 1e-6 * default.abs().max(1.0);
            Row { name: parameter.name.clone(), value, range: Some((parameter.min.into(), parameter.max.into())), changed }
        })
        .collect();
    for (name, value) in saved.as_object().into_iter().flatten() {
        if !rows.iter().any(|row| row.name == *name) {
            rows.push(Row { name: name.clone(), value: value.as_f64().unwrap_or_default(), range: None, changed: true });
        }
    }
    rows
}

/// The parameters of the component with `name` changed, or as in the graph.
pub fn with_parameter(raw: &Value, name: &str, value: Option<f64>) -> Value {
    let mut all = raw.as_object().cloned().unwrap_or_default();
    match value {
        Some(value) => all.insert(name.to_owned(), json!(value)),
        None => all.remove(name),
    };
    Value::Object(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameters_come_from_the_graph() {
        let graph = [Parameter { name: "Spacing".into(), default: 6.0, min: 1.0, max: 20.0 }, Parameter { name: "Size".into(), default: 1.0, min: 0.5, max: 2.0 }];
        let raw = with_parameter(&json!({}), "Size", Some(1.5));
        let raw = with_parameter(&raw, "Old", Some(3.0));
        let row = |name: &str, value: f64, range: Option<(f64, f64)>, changed: bool| Row { name: name.into(), value, range, changed };
        assert_eq!(rows(&graph, &raw), [row("Spacing", 6.0, Some((1.0, 20.0)), false), row("Size", 1.5, Some((0.5, 2.0)), true), row("Old", 3.0, None, true)]);
        let raw = with_parameter(&with_parameter(&raw, "Size", None), "Old", None);
        assert_eq!(raw, json!({}));
        assert!(rows(&graph, &raw).iter().all(|row| !row.changed));
        assert_eq!(rows(&[], &Value::Null), []);
    }
}
