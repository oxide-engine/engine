//! The material graph on the shared node canvas (`crate::node_canvas`):
//! the graph becomes a scene (titles, pin colours by type, values of the
//! unconnected inputs, colour swatches, thumbnails) and the node search
//! lists the material nodes and functions.

use super::editor::{Drag, MaterialEditor, short_value, type_color};
use super::fields::swatch_color;
use super::layout::{self, THUMBNAIL};
use crate::i18n::{tr, tr_dyn, trf};
use crate::node_canvas::{self, Camera, Decoration, MenuItem, Overlay, Scene, SearchMenu};
use crate::ui;
use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*};
use oxide_render::material_graph::core::codegen::NodePins;
use oxide_render::material_graph::core::nodes::{self, PinDefault, PinKind};
use oxide_render::material_graph::core::{Node, PinRef, PinType};


/// The header colour of the nodes of a category.
pub fn category_color(category: &str) -> u32 {
    match category {
        "Constants" => 0x5d6d3a,
        "Parameters" => 0x2e7d5b,
        "Math" => 0x3b6ea5,
        "Vector" => 0x7a5ba5,
        "Coordinates" => 0xa5533b,
        "Texture" => 0x8a6d1f,
        "Procedural" => 0x9a5a7a,
        "Time" => 0x4f7f8a,
        "Noise" => 0x6a4f8a,
        "Surface" => 0x3f7f6a,
        "Weather" => 0x3f7396,
        "Logic" => 0x8a3f5a,
        "Functions" => 0x4f5f9a,
        _ => 0x555555,
    }
}

/// The icon of a node in the lists, for the nodes that have their own.
pub fn node_icon(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "smooth_ramp" => "smooth-ramp",
        "noise_texture" => "noise-texture",
        "voronoi_texture" => "voronoi-texture",
        "brick_texture" => "brick-texture",
        "checker_texture" => "checker-texture",
        "stripes_texture" => "stripes-texture",
        "grunge_texture" => "grunge-texture",
        "parallax_occlusion" => "parallax-occlusion",
        "weather" => "weather-partly_cloudy",
        "wind" => "fx-wind",
        "wet_surface" => "weather-rain",
        "snow_surface" => "weather-snow",
        "dust_surface" => "weather-dust",
        _ => return None,
    })
}

/// The colours of a ramp sampled along its bar, for drawing it.
pub fn ramp_samples(node: &Node) -> Vec<gpui::Hsla> {
    use oxide_render::material_graph::core::types;
    let stops = match node.props.get("stops") {
        Some(oxide_render::material_graph::core::Value::Ramp(stops)) => stops.clone(),
        _ => types::default_ramp(),
    };
    let mode = node.prop_text("interpolation").unwrap_or(types::RAMP_MODES[0]);
    (0..=48).map(|i| swatch_color(types::ramp_color(&stops, mode, i as f32 / 48.))).collect()
}

/// The title shown on the node: the name for parameters, the value for
/// scalar constants, the file for function calls.
fn node_title(node: &Node) -> String {
    let def = nodes::find(&node.kind);
    match node.kind.as_str() {
        nodes::FUNCTION_CALL => {
            let path = node.prop_text("function").unwrap_or_default();
            if path.trim().is_empty() { "Material Function".to_owned() } else { crate::project::file_name(path).trim_end_matches(".oxmatfn").to_owned() }
        }
        nodes::FUNCTION_INPUT | nodes::FUNCTION_OUTPUT => {
            let name = node.prop_text("name").unwrap_or_default();
            let what = if node.kind == nodes::FUNCTION_INPUT { "Input" } else { "Output" };
            format!("{what}: {name}")
        }
        "constant" => node.props.get("value").map(short_value).unwrap_or_else(|| "Constant".to_owned()),
        _ if def.is_some_and(|def| def.parameter.is_some()) => node.prop_text("name").unwrap_or("Parameter").to_owned(),
        _ => def.map_or_else(|| format!("? {}", node.kind), |def| tr_dyn(def.title).to_string()),
    }
}

fn header_color(node: &Node) -> u32 {
    match node.kind.as_str() {
        nodes::MATERIAL_OUTPUT => 0x8a5a2b,
        _ => nodes::find(&node.kind).map_or(0x7a2b2b, |def| category_color(def.category)),
    }
}

impl MaterialEditor {
    fn pin_type(&self, node: &Node, pins: &NodePins, pin: &str, output: bool) -> Option<PinType> {
        let reference = PinRef::new(node.id, pin);
        if output {
            return self.doc.output_type(&reference).or_else(|| match pins.outputs.iter().find(|(name, _, _)| name == pin)?.2 {
                PinKind::Fixed(ty) => Some(ty),
                _ => None,
            });
        }
        match pins.inputs.iter().find(|p| p.name == pin)?.kind {
            PinKind::Fixed(ty) => Some(ty),
            // An input with a free type takes the colour of what it receives.
            _ => self.doc.graph.source_of(node.id, pin).and_then(|source| self.doc.output_type(source)),
        }
    }

    /// The graph as a canvas scene: the geometry of `layout`, with colours,
    /// titles, values, swatches and thumbnails.
    pub(super) fn scene(&self) -> Scene {
        let mut scene = layout::scene_geometry(&self.doc.graph, &self.doc.pins);
        let empty = NodePins::default();
        for (scene_node, node) in scene.nodes.iter_mut().zip(&self.doc.graph.nodes) {
            let pins = self.doc.pins.get(&node.id).unwrap_or(&empty);
            scene_node.selected = self.doc.selection.contains(&node.id);
            scene_node.error = self.doc.node_has_error(node.id);
            scene_node.title = SharedString::from(node_title(node));
            scene_node.header = header_color(node);
            if !node.note.is_empty() {
                scene_node.note = Some(SharedString::from(node.note.clone()));
            }
            if layout::is_reroute(node) {
                let color = type_color(self.doc.output_type(&PinRef::new(node.id, "out")));
                for pin in scene_node.inputs.iter_mut().chain(scene_node.outputs.iter_mut()) {
                    pin.color = color;
                    pin.connected = true;
                }
                continue;
            }
            for (pin, def) in scene_node.inputs.iter_mut().zip(&pins.inputs) {
                let connected = self.doc.graph.source_of(node.id, &def.name).is_some();
                pin.connected = connected;
                pin.color = type_color(self.pin_type(node, pins, &def.name, false));
                pin.label = SharedString::from(tr_dyn(&def.label).to_string());
                let hint = if connected {
                    None
                } else {
                    match (node.inputs.get(&def.name), &def.default) {
                        (Some(value), _) | (None, PinDefault::Value(value)) => Some(short_value(value)),
                        (None, PinDefault::Uv0) => Some("UV0".to_owned()),
                        (None, PinDefault::WorldPosition) => Some("world pos".to_owned()),
                        (None, PinDefault::WorldNormal) => Some("normal".to_owned()),
                        (None, PinDefault::Time) => Some("time".to_owned()),
                        (None, PinDefault::Required) => Some("required".to_owned()),
                        (None, PinDefault::Optional) => None,
                    }
                };
                let required = !connected && def.default == PinDefault::Required;
                pin.hint = hint.map(|hint| (SharedString::from(hint), if required { ui::ERROR } else { 0x707070 }));
            }
            for (pin, (name, label, _)) in scene_node.outputs.iter_mut().zip(&pins.outputs) {
                pin.connected = self.doc.graph.links.iter().any(|link| link.from.node == node.id && &link.from.pin == name);
                pin.color = type_color(self.pin_type(node, pins, name, true));
                pin.label = SharedString::from(tr_dyn(label).to_string());
            }
            // The colour swatch: a click opens the picker.
            if let Some((origin, size)) = layout::swatch_rect(node) {
                let rgba = layout::color_prop(&node.kind).and_then(|prop| node.props.get(prop)).and_then(super::fields::as_rgba).unwrap_or([1.; 4]);
                // Brighter than white: the label says by how much.
                let label = super::fields::is_bright(rgba).then(|| {
                    let brightest = rgba[0].max(rgba[1]).max(rgba[2]);
                    SharedString::from(format!("×{}", super::fields::format_number(f64::from((brightest * 10.).round() / 10.))))
                });
                scene_node.decorations.push(Decoration::Swatch { origin, size, color: swatch_color(rgba), label });
            }
            // The gradient of a Smooth Ramp.
            if let Some((origin, size)) = layout::ramp_rect(node, pins) {
                scene_node.decorations.push(Decoration::Gradient { origin, size, colors: ramp_samples(node) });
            }
            // Node preview.
            if layout::shows_thumbnail(node, pins) {
                scene_node.decorations.push(Decoration::Image { side: THUMBNAIL, image: self.preview.thumbnails.get(&node.id).cloned() });
            }
        }
        for (wire, link) in scene.wires.iter_mut().zip(&self.doc.graph.links) {
            wire.color = type_color(self.doc.output_type(&link.from));
            wire.selected = self.doc.selection.contains(&link.from.node) || self.doc.selection.contains(&link.to.node);
        }
        for (scene_comment, comment) in scene.comments.iter_mut().zip(&self.doc.graph.comments) {
            scene_comment.title = SharedString::from(comment.title.clone());
            scene_comment.color = comment.color;
            scene_comment.selected = self.doc.selection.contains(&comment.id);
        }
        scene
    }

    pub(super) fn render_canvas(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scene = self.scene();
        let camera = Camera { pan: self.pan, zoom: self.zoom, bounds: self.canvas.clone() };
        let overlay = Overlay {
            wire: match &self.drag {
                Some(Drag::Wire { from, output, mouse }) => node_canvas::pulled_wire(&scene, from.node.0, &from.pin, *output, *mouse),
                _ => None,
            },
            rubber: match &self.drag {
                Some(Drag::Select { start, current, .. }) => Some((*start, *current)),
                _ => None,
            },
        };
        let mut layer = div().absolute().top_0().left_0().size_full().child(node_canvas::render(&scene, &camera, &overlay));

        // ----- the node search
        if self.menu.is_some() {
            layer = layer.child(self.render_menu(camera.view_size(), cx));
        }
        if self.doc.graph.nodes.len() <= 1 && self.menu.is_none() {
            layer = layer.child(node_canvas::empty_hint(tr("Right-click to add nodes · drag from a pin to connect · wheel to zoom · right-drag to pan")));
        }
        layer.into_any_element()
    }

    fn render_menu(&mut self, view: [f32; 2], cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.menu.as_ref() else { return div().into_any_element() };
        let entries = self.menu_entries(&menu.query, menu.wire.as_ref(), cx);
        let header: Option<SharedString> = menu.wire.as_ref().map(|(pin, output)| {
            if *output {
                let ty = self.doc.output_type(pin).map_or("value", PinType::label);
                trf("Nodes that accept {type}", &[("type", &tr_dyn(ty))]).into()
            } else {
                trf("Nodes that can feed '{pin}'", &[("pin", &pin.pin)]).into()
            }
        });
        let items: Vec<MenuItem> = entries
            .iter()
            .map(|entry| MenuItem {
                title: entry.title().into(),
                category: entry.category().to_owned().into(),
                color: category_color(entry.category()),
                description: entry.description().into(),
                icon: entry.icon(),
                shortcut: entry.shortcut().map(SharedString::from),
            })
            .collect();
        let search = SearchMenu {
            id: "mat-menu",
            at: menu.at,
            view,
            header,
            input: &menu.search,
            items: &items,
            searching: !menu.query.is_empty(),
            selected: menu.selected,
        };
        node_canvas::search_menu(
            search,
            cx,
            move |this: &mut Self, index, window, cx| {
                let Some(menu) = this.menu.as_ref() else { return };
                let entries = this.menu_entries(&menu.query, menu.wire.as_ref(), cx);
                if let Some(entry) = entries.get(index).cloned() {
                    this.pick_menu_entry(entry, window, cx);
                }
            },
            |this: &mut Self, window, cx| this.close_menu(window, cx),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::{MaterialGraph, Value};

    #[test]
    fn titles_show_what_matters() {
        let mut graph = MaterialGraph::new_material();
        let parameter = graph.add_node("color_parameter", [0., 0.]);
        graph.set_prop(parameter, "name", Value::Text("Tint".into()));
        let constant = graph.add_node("constant", [0., 0.]);
        graph.set_prop(constant, "value", Value::Float(0.25));
        let call = graph.add_node(nodes::FUNCTION_CALL, [0., 0.]);
        graph.set_prop(call, "function", Value::Text("materials/functions/rim_glow.oxmatfn".into()));
        let unknown = graph.add_node("made_up", [0., 0.]);
        assert_eq!(node_title(graph.node(parameter).unwrap()), "Tint");
        assert_eq!(node_title(graph.node(constant).unwrap()), "0.25");
        assert_eq!(node_title(graph.node(call).unwrap()), "rim_glow");
        assert_eq!(node_title(graph.node(unknown).unwrap()), "? made_up");
        assert_eq!(header_color(graph.node(parameter).unwrap()), category_color("Parameters"));
        for category in nodes::CATEGORIES {
            assert_ne!(category_color(category), 0, "{category}");
        }
    }
}
