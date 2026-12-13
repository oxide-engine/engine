//! The per-entity parameters and textures of a Graph Material in Details:
//! the name is a menu of the parameters the material (or the chain of its
//! instances) declares. A name the material no longer has shows in red, with
//! the menu still there to choose another one.

use super::{DetailsPanel, row_label};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::reflect::Field;
use crate::session::Session;
use crate::ui;
use gpui::{AnyElement, App, Context, SharedString, div, prelude::*, px, rgb};
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Disableable as _, Sizable as _};
use oxide_protocol::material::GRAPH_MATERIAL;
use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance, Value as MatValue};
use serde_json::{Value, json};
use std::path::Path;

/// A parameter a Graph Material can change for one entity, with the value
/// the material gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub name: String,
    pub value: MatValue,
}

/// The parameters of a material or instance of the Content, in the order of
/// the graph; `None` if it cannot be read.
pub fn known_parameters(material: &str, content: &Path) -> Option<Vec<Known>> {
    let text = std::fs::read_to_string(content.join(material)).ok()?;
    if material.ends_with(".oxmatinst") {
        let instance = MaterialInstance::from_ron(&text).ok()?;
        let inherited = crate::material::instance::inherit(material, &instance, content);
        if inherited.error.is_some() {
            return None;
        }
        let mut values = inherited.values.clone();
        values.extend(instance.overrides.clone());
        return Some(
            inherited
                .parameters
                .iter()
                .map(|parameter| Known {
                    name: parameter.name.clone(),
                    value: oxide_render::material_graph::core::instance::parameter_value(&parameter.default, &values, &parameter.name),
                })
                .collect(),
        );
    }
    let graph = MaterialGraph::from_ron(&text).ok()?;
    Some(graph.parameters().into_iter().map(|parameter| Known { name: parameter.name, value: parameter.default }).collect())
}

/// The four numbers an entity override stores for a parameter value; `None`
/// for values it cannot hold (textures, switches, text).
pub fn as_vec4(value: &MatValue) -> Option<[f32; 4]> {
    Some(match value {
        MatValue::Float(x) => [*x, 0.0, 0.0, 0.0],
        MatValue::Vec2([x, y]) => [*x, *y, 0.0, 0.0],
        MatValue::Vec3([x, y, z]) => [*x, *y, *z, 0.0],
        MatValue::Vec4(v) | MatValue::Color(v) => *v,
        _ => return None,
    })
}

/// `value` written with the same shape as `like` (`{x, y, z, w}` or an array).
fn vec4_json(value: [f32; 4], like: &Value) -> Value {
    if like.is_object() { json!({ "x": value[0], "y": value[1], "z": value[2], "w": value[3] }) } else { json!(value) }
}

/// Is this a `name` row of a Graph Material parameter or texture override?
/// Returns `true` for textures.
pub fn override_name(component: &str, item: &Field, child: &Field) -> Option<bool> {
    if component != GRAPH_MATERIAL || !child.path.ends_with(".name") {
        return None;
    }
    if item.path.starts_with(".parameters[") {
        Some(false)
    } else if item.path.starts_with(".textures[") {
        Some(true)
    } else {
        None
    }
}

/// The material assigned to an entity, from the values Details has.
fn material_of(entity: u64, cx: &App) -> Option<String> {
    let session = Session::global(cx).read(cx);
    let details = session.details.as_ref().filter(|details| details.entity == entity)?;
    let (_, value) = details.components.values.iter().find(|(name, _)| name == GRAPH_MATERIAL)?;
    value.get("material").and_then(Value::as_str).map(str::to_owned)
}

impl DetailsPanel {
    /// The name row of one override: a menu of the material's parameters
    /// (`textures`: its texture parameters). Picking one also sets the value
    /// to what the material gives it, so the override starts from there.
    pub(super) fn material_override_name(&mut self, entity: u64, item: &Field, child: &Field, textures: bool, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let current = item.raw.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
        let material = material_of(entity, cx);
        let content = ProjectState::global(cx).read(cx).current.as_ref().map(|project| project.content_dir());
        let known = match (&material, &content) {
            (Some(material), Some(content)) => known_parameters(material, content),
            _ => None,
        };
        let usable: Vec<Known> = known
            .clone()
            .unwrap_or_default()
            .into_iter()
            .filter(|parameter| if textures { matches!(parameter.value, MatValue::Texture(_)) } else { as_vec4(&parameter.value).is_some() })
            .collect();
        let found = usable.iter().any(|parameter| parameter.name == current);
        let label = if current.is_empty() { tr("Choose a parameter").to_string() } else { current.clone() };
        let (panel, item_field, items, checked) = (cx.entity().downgrade(), item.clone(), usable.clone(), current.clone());
        let id = SharedString::from(format!("{entity}|{GRAPH_MATERIAL}|{}|name", item.path));
        let button = Button::new(id).label(SharedString::from(format!("{label} ▾"))).xsmall().disabled(usable.is_empty()).dropdown_menu(move |mut menu, _, _| {
            for parameter in &items {
                let (panel, item_field, parameter) = (panel.clone(), item_field.clone(), parameter.clone());
                menu = menu.item(PopupMenuItem::new(SharedString::from(parameter.name.clone())).checked(parameter.name == checked).on_click(move |_, _, cx| {
                    let mut after = item_field.raw.clone();
                    after["name"] = json!(parameter.name);
                    match &parameter.value {
                        MatValue::Texture(path) if textures && after.get("texture").and_then(Value::as_str).is_none_or(str::is_empty) => after["texture"] = json!(path),
                        value => {
                            if let Some(numbers) = as_vec4(value) {
                                let like = after.get("value").cloned().unwrap_or(Value::Null);
                                after["value"] = vec4_json(numbers, &like);
                            }
                        }
                    }
                    let named = Field { label: tr("Parameter").to_string(), ..item_field.clone() };
                    let _ = panel.update(cx, |this, cx| this.write(entity, GRAPH_MATERIAL, &named, after, cx));
                }));
            }
            menu.scrollable(true)
        });
        let mut column = div().w_full().min_w_0().flex().flex_col().gap(px(2.)).py(px(2.)).child(div().flex().child(button));
        let problem = match (&material, &known) {
            (None, _) => None,
            (Some(material), None) => Some(trf("Cannot read the parameters of {material}.", &[("material", material)])),
            (Some(material), Some(_)) if !current.is_empty() && !found => {
                Some(trf("{material} has no parameter named “{name}”. Choose another one.", &[("material", material), ("name", &current)]))
            }
            (Some(material), Some(_)) if usable.is_empty() => Some(if textures {
                trf("{material} has no texture parameters.", &[("material", material)])
            } else {
                trf("{material} has no parameters to change.", &[("material", material)])
            }),
            _ => None,
        };
        if let Some(text) = problem {
            column = column.child(div().w_full().text_xs().text_color(rgb(ui::ERROR)).child(text));
        }
        ui::property_row(row_label(&child.label, depth), column).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_an_override_can_hold() {
        assert_eq!(as_vec4(&MatValue::Float(0.5)), Some([0.5, 0.0, 0.0, 0.0]));
        assert_eq!(as_vec4(&MatValue::Color([1.0, 0.5, 0.25, 1.0])), Some([1.0, 0.5, 0.25, 1.0]));
        assert_eq!(as_vec4(&MatValue::Texture("rock.png".into())), None);
        assert_eq!(vec4_json([1.0, 2.0, 3.0, 4.0], &json!({ "x": 0 })), json!({ "x": 1.0, "y": 2.0, "z": 3.0, "w": 4.0 }));
        assert_eq!(vec4_json([1.0, 2.0, 3.0, 4.0], &json!([0, 0, 0, 0])), json!([1.0, 2.0, 3.0, 4.0]));
    }

    #[test]
    fn the_parameters_of_an_example_material() {
        let dir = std::env::temp_dir().join(format!("oxide-material-params-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let graph = oxide_render::material_graph::core::examples::stone();
        assert!(!graph.parameters().is_empty());
        std::fs::write(dir.join("m.oxmat"), graph.to_ron()).unwrap();
        let known = known_parameters("m.oxmat", &dir).expect("readable");
        assert_eq!(known.iter().map(|k| k.name.clone()).collect::<Vec<_>>(), graph.parameters().into_iter().map(|p| p.name).collect::<Vec<_>>());
        assert!(known_parameters("missing.oxmat", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
