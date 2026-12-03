//! Il disegno del canvas: griglia e fili (tracciati), commenti, nodi e pin
//! (elementi posizionati a mano: GPUI non ha trasformazioni, quindi ogni
//! misura è moltiplicata per lo zoom), il filo in corso, il rettangolo di
//! selezione e la ricerca dei nodi.

use super::editor::{Drag, MaterialEditor, MenuEntry, short_value, type_color};
use super::fields::swatch_color;
use super::layout::{self, COMMENT_HANDLE, COMMENT_TITLE, HEADER, PADDING, PIN_RADIUS, REROUTE, ROW, THUMBNAIL};
use crate::i18n::{tr, tr_dyn, trf};
use crate::ui;
use gpui::{AnyElement, Bounds, Context, PathBuilder, Pixels, Point, SharedString, Window, canvas, div, fill, point, prelude::*, px, rgb, size};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use oxide_render::material_graph::core::codegen::NodePins;
use oxide_render::material_graph::core::nodes::{self, PinDefault, PinKind};
use oxide_render::material_graph::core::{Node, PinRef, PinType};

/// Sotto questo zoom i testi dei nodi non si leggono più: non si disegnano.
const TEXT_ZOOM: f32 = 0.42;
const SELECTED: u32 = 0xf2a33a;
const NODE_BG: u32 = 0x2b2b2b;

/// Il colore dell'intestazione dei nodi di una categoria.
pub fn category_color(category: &str) -> u32 {
    match category {
        "Constants" => 0x5d6d3a,
        "Parameters" => 0x2e7d5b,
        "Math" => 0x3b6ea5,
        "Vector" => 0x7a5ba5,
        "Coordinates" => 0xa5533b,
        "Texture" => 0x8a6d1f,
        "Time" => 0x4f7f8a,
        "Noise" => 0x6a4f8a,
        "Surface" => 0x3f7f6a,
        "Logic" => 0x8a3f5a,
        "Functions" => 0x4f5f9a,
        _ => 0x555555,
    }
}

/// Il titolo mostrato sul nodo: il nome per i parametri, il valore per le
/// costanti scalari, il file per le chiamate a funzione.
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
            // Un ingresso dal tipo libero prende il colore di ciò che riceve.
            _ => self.doc.graph.source_of(node.id, pin).and_then(|source| self.doc.output_type(source)),
        }
    }

    pub(super) fn render_canvas(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let zoom = self.zoom;
        let pan = self.pan;
        let view = self.canvas.get().size;
        let (view_w, view_h) = (f32::from(view.width).max(1.), f32::from(view.height).max(1.));
        let show_text = zoom >= TEXT_ZOOM;
        let empty = NodePins::default();
        let visible = |pos: layout::Point, extent: layout::Point| {
            let (x, y) = (pos[0] * zoom + pan[0], pos[1] * zoom + pan[1]);
            x < view_w + 40. && y < view_h + 40. && x + extent[0] * zoom > -40. && y + extent[1] * zoom > -40.
        };

        // ----- fili (sotto i nodi)
        let mut curves: Vec<([Point<Pixels>; 4], u32, bool)> = Vec::new();
        for (index, link) in self.doc.graph.links.iter().enumerate() {
            if let Some(curve) = layout::link_points(&self.doc.graph, &self.doc.pins, index) {
                let color = type_color(self.doc.output_type(&link.from));
                let selected = self.doc.selection.contains(&link.from.node) || self.doc.selection.contains(&link.to.node);
                curves.push((curve.map(|p| self.to_screen(p)), color, selected));
            }
        }
        let bounds_cell = self.canvas.clone();
        let background = canvas(
            move |bounds, _, _| bounds_cell.set(bounds),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let origin = bounds.origin;
                let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                // Griglia: linee sottili ogni 20 unità, più marcate ogni 100.
                for (spacing, color) in [(20. * zoom, 0x202020u32), (100. * zoom, 0x282828)] {
                    if spacing < 9. {
                        continue;
                    }
                    let mut x = pan[0].rem_euclid(spacing);
                    while x < width {
                        window.paint_quad(fill(Bounds::new(point(origin.x + px(x), origin.y), size(px(1.), bounds.size.height)), rgb(color)));
                        x += spacing;
                    }
                    let mut y = pan[1].rem_euclid(spacing);
                    while y < height {
                        window.paint_quad(fill(Bounds::new(point(origin.x, origin.y + px(y)), size(bounds.size.width, px(1.))), rgb(color)));
                        y += spacing;
                    }
                }
                for (curve, color, selected) in &curves {
                    let mut builder = PathBuilder::stroke(px(if *selected { 3. } else { 2. } * zoom.clamp(0.6, 1.4)));
                    let at = |p: Point<Pixels>| point(origin.x + p.x, origin.y + p.y);
                    builder.move_to(at(curve[0]));
                    builder.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, rgb(*color));
                    }
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut layer = div().absolute().top_0().left_0().size_full().child(background);

        // ----- commenti
        for comment in &self.doc.graph.comments {
            if !visible(comment.pos, comment.size) {
                continue;
            }
            let at = self.to_screen(comment.pos);
            let selected = self.doc.selection.contains(&comment.id);
            let color = swatch_color([comment.color[0], comment.color[1], comment.color[2], 1.]);
            let mut tint = color;
            tint.a = 0.16;
            let mut bar = color;
            bar.a = 0.7;
            layer = layer.child(
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(px(comment.size[0] * zoom))
                    .h(px(comment.size[1] * zoom))
                    .rounded(px(6. * zoom))
                    .bg(tint)
                    .border_1()
                    .border_color(if selected { rgb(SELECTED).into() } else { bar })
                    .child(
                        div()
                            .h(px(COMMENT_TITLE * zoom))
                            .px(px(8. * zoom))
                            .flex()
                            .items_center()
                            .rounded_t(px(5. * zoom))
                            .bg(bar)
                            .text_size(px(13. * zoom))
                            .text_color(rgb(0xffffff))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .when(show_text, |title| title.child(SharedString::from(comment.title.clone()))),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .bottom_0()
                            .w(px(COMMENT_HANDLE * zoom))
                            .h(px(COMMENT_HANDLE * zoom))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10. * zoom))
                            .text_color(bar)
                            .when(show_text, |handle| handle.child("◢")),
                    ),
            );
        }

        // ----- nodi
        let mut pins_layer: Vec<AnyElement> = Vec::new();
        for node in &self.doc.graph.nodes {
            let pins = self.doc.pins.get(&node.id).unwrap_or(&empty);
            let extent = layout::node_size(node, pins);
            if !visible(node.pos, extent) {
                continue;
            }
            let at = self.to_screen(node.pos);
            let selected = self.doc.selection.contains(&node.id);
            let has_error = self.doc.node_has_error(node.id);
            let border = if selected {
                SELECTED
            } else if has_error {
                ui::ERROR
            } else {
                0x101010
            };
            if layout::is_reroute(node) {
                let color = type_color(self.doc.output_type(&PinRef::new(node.id, "out")));
                layer = layer.child(
                    div()
                        .absolute()
                        .left(at.x + px(REROUTE * zoom * 0.2))
                        .top(at.y + px(REROUTE * zoom * 0.2))
                        .w(px(REROUTE * zoom * 0.6))
                        .h(px(REROUTE * zoom * 0.6))
                        .rounded_full()
                        .bg(rgb(color))
                        .border_2()
                        .border_color(rgb(if selected { SELECTED } else { 0x101010 })),
                );
                continue;
            }
            let mut element = div()
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(extent[0] * zoom))
                .h(px(extent[1] * zoom))
                .rounded(px(5. * zoom))
                .bg(rgb(NODE_BG))
                .border_1()
                .border_color(rgb(border))
                .when(selected, |node| node.border_2())
                .child(
                    div()
                        .h(px(HEADER * zoom))
                        .px(px(8. * zoom))
                        .flex()
                        .items_center()
                        .gap(px(4. * zoom))
                        .rounded_t(px(4. * zoom))
                        .bg(rgb(header_color(node)))
                        .text_size(px(12. * zoom))
                        .text_color(rgb(0xffffff))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(show_text, |header| {
                            header
                                .child(div().flex_1().overflow_hidden().child(SharedString::from(node_title(node))))
                                .when(has_error, |header| header.child(div().text_color(rgb(0xffd0c8)).child("✕")))
                                .when(node.preview, |header| header.child(div().text_color(rgb(0xd0e8ff)).child("◉")))
                        }),
                );
            // Etichette dei pin.
            if show_text {
                for (index, pin) in pins.inputs.iter().enumerate() {
                    let connected = self.doc.graph.source_of(node.id, &pin.name).is_some();
                    let hint = if connected {
                        None
                    } else {
                        match (node.inputs.get(&pin.name), &pin.default) {
                            (Some(value), _) | (None, PinDefault::Value(value)) => Some(short_value(value)),
                            (None, PinDefault::Uv0) => Some("UV0".to_owned()),
                            (None, PinDefault::WorldPosition) => Some("world pos".to_owned()),
                            (None, PinDefault::WorldNormal) => Some("normal".to_owned()),
                            (None, PinDefault::Time) => Some("time".to_owned()),
                            (None, PinDefault::Required) => Some("required".to_owned()),
                            (None, PinDefault::Optional) => None,
                        }
                    };
                    let required = !connected && pin.default == PinDefault::Required;
                    element = element.child(
                        div()
                            .absolute()
                            .left(px(11. * zoom))
                            .top(px((HEADER + index as f32 * ROW) * zoom))
                            .h(px(ROW * zoom))
                            .max_w(px(extent[0] * zoom * 0.72))
                            .flex()
                            .items_center()
                            .gap(px(5. * zoom))
                            .text_size(px(11. * zoom))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(SharedString::from(tr_dyn(&pin.label).to_string()))
                            .children(hint.map(|hint| div().text_color(rgb(if required { ui::ERROR } else { 0x707070 })).child(hint))),
                    );
                }
                for (index, (_, label, _)) in pins.outputs.iter().enumerate() {
                    element = element.child(
                        div()
                            .absolute()
                            .right(px(11. * zoom))
                            .top(px((HEADER + index as f32 * ROW) * zoom))
                            .h(px(ROW * zoom))
                            .flex()
                            .items_center()
                            .text_size(px(11. * zoom))
                            .whitespace_nowrap()
                            .child(SharedString::from(tr_dyn(label).to_string())),
                    );
                }
            }
            // Il campione di colore: un click apre il picker.
            if let Some((origin, size)) = layout::swatch_rect(node) {
                let rgba = layout::color_prop(&node.kind).and_then(|prop| node.props.get(prop)).and_then(super::fields::as_rgba).unwrap_or([1.; 4]);
                element = element.child(
                    div()
                        .absolute()
                        .left(px(origin[0] * zoom))
                        .top(px(origin[1] * zoom))
                        .w(px(size[0] * zoom))
                        .h(px(size[1] * zoom))
                        .rounded(px(3. * zoom))
                        .border_1()
                        .border_color(rgb(0x151515))
                        .cursor_pointer()
                        .bg(swatch_color(rgba))
                        .when(show_text && super::fields::is_bright(rgba), |swatch| {
                            // Più luminoso del bianco: quanto lo dice l'etichetta.
                            let brightest = rgba[0].max(rgba[1]).max(rgba[2]);
                            swatch.child(
                                div()
                                    .absolute()
                                    .right(px(3. * zoom))
                                    .bottom(px(3. * zoom))
                                    .px(px(4. * zoom))
                                    .rounded(px(2. * zoom))
                                    .bg(ui::with_alpha(0x000000, 0.65))
                                    .text_size(px(10. * zoom))
                                    .text_color(rgb(0xffffff))
                                    .child(format!("×{}", super::fields::format_number(f64::from((brightest * 10.).round() / 10.)))),
                            )
                        }),
                );
            }
            // Anteprima del nodo.
            if node.preview {
                let side = THUMBNAIL * zoom;
                let picture: AnyElement = match self.preview.thumbnails.get(&node.id) {
                    Some(image) => gpui::img(gpui::ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
                    None => div().size(px(side)).bg(rgb(0x161616)).into_any_element(),
                };
                element = element.child(
                    div()
                        .absolute()
                        .left(px((extent[0] - THUMBNAIL) * 0.5 * zoom))
                        .bottom(px(PADDING * zoom))
                        .size(px(side))
                        .rounded(px(3. * zoom))
                        .overflow_hidden()
                        .child(picture),
                );
            }
            layer = layer.child(element);
            // La nota dell'autore, sopra il nodo.
            if show_text && !node.note.is_empty() {
                layer = layer.child(
                    div()
                        .absolute()
                        .left(at.x)
                        .top(at.y - px(17. * zoom))
                        .text_size(px(11. * zoom))
                        .text_color(rgb(0xb8b090))
                        .whitespace_nowrap()
                        .child(SharedString::from(node.note.clone())),
                );
            }
            // I pin: cerchi a cavallo del bordo, pieni se collegati.
            let radius = (PIN_RADIUS * zoom).max(2.5);
            let all = pins.inputs.iter().map(|pin| (pin.name.as_str(), false)).chain(pins.outputs.iter().map(|(name, _, _)| (name.as_str(), true)));
            for (name, output) in all {
                let Some(position) = layout::pin_position(node, pins, name, output) else { continue };
                let center = self.to_screen(position);
                let connected = if output {
                    self.doc.graph.links.iter().any(|link| link.from.node == node.id && link.from.pin == name)
                } else {
                    self.doc.graph.source_of(node.id, name).is_some()
                };
                let color = type_color(self.pin_type(node, pins, name, output));
                pins_layer.push(
                    div()
                        .absolute()
                        .left(center.x - px(radius))
                        .top(center.y - px(radius))
                        .size(px(radius * 2.))
                        .rounded_full()
                        .border_2()
                        .border_color(rgb(color))
                        .bg(rgb(if connected { color } else { 0x161616 }))
                        .into_any_element(),
                );
            }
        }
        layer = layer.children(pins_layer);

        // ----- sopra i nodi: il filo in corso e il rettangolo di selezione
        let wire: Option<([Point<Pixels>; 4], u32)> = match &self.drag {
            Some(Drag::Wire { from, output, mouse }) => self.doc.graph.node(from.node).and_then(|node| {
                let pins = self.doc.pins.get(&node.id).unwrap_or(&empty);
                let start = layout::pin_position(node, pins, &from.pin, *output)?;
                let curve = if *output { layout::link_curve(start, *mouse) } else { layout::link_curve(*mouse, start) };
                Some((curve.map(|p| self.to_screen(p)), type_color(self.pin_type(node, pins, &from.pin, *output))))
            }),
            _ => None,
        };
        let rubber: Option<(Point<Pixels>, Point<Pixels>)> = match &self.drag {
            Some(Drag::Select { start, current, .. }) => Some((self.to_screen(*start), self.to_screen(*current))),
            _ => None,
        };
        if wire.is_some() || rubber.is_some() {
            layer = layer.child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        let origin = bounds.origin;
                        let at = |p: Point<Pixels>| point(origin.x + p.x, origin.y + p.y);
                        if let Some((curve, color)) = &wire {
                            let mut builder = PathBuilder::stroke(px(2.5));
                            builder.move_to(at(curve[0]));
                            builder.cubic_bezier_to(at(curve[3]), at(curve[1]), at(curve[2]));
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, rgb(*color));
                            }
                        }
                        if let Some((a, b)) = rubber {
                            let (a, b) = (at(a), at(b));
                            let rect = Bounds::from_corners(point(a.x.min(b.x), a.y.min(b.y)), point(a.x.max(b.x), a.y.max(b.y)));
                            window.paint_quad(gpui::quad(rect, px(0.), ui::with_alpha(ui::ACCENT, 0.12), px(1.), rgb(ui::ACCENT), gpui::BorderStyle::default()));
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }

        // ----- la ricerca dei nodi
        if self.menu.is_some() {
            layer = layer.child(self.render_menu(view_w, view_h, cx));
        }
        if self.doc.graph.nodes.len() <= 1 && self.menu.is_none() {
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(16.))
                    .bottom(px(12.))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(tr("Right-click to add nodes · drag from a pin to connect · wheel to zoom · right-drag to pan")),
            );
        }
        layer.into_any_element()
    }

    fn render_menu(&mut self, view_w: f32, view_h: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(menu) = self.menu.as_ref() else { return div().into_any_element() };
        const WIDTH: f32 = 300.;
        const HEIGHT: f32 = 340.;
        let entries = self.menu_entries(&menu.query, menu.wire.as_ref(), cx);
        let selected = menu.selected.min(entries.len().saturating_sub(1));
        let left = f32::from(menu.at.x).min(view_w - WIDTH - 8.).max(4.);
        let top = f32::from(menu.at.y).min(view_h - HEIGHT - 8.).max(4.);
        let header: Option<SharedString> = menu.wire.as_ref().map(|(pin, output)| {
            if *output {
                let ty = self.doc.output_type(pin).map_or("value", PinType::label);
                trf("Nodes that accept {type}", &[("type", &tr_dyn(ty))]).into()
            } else {
                trf("Nodes that can feed '{pin}'", &[("pin", &pin.pin)]).into()
            }
        });
        let mut list = div().id("mat-menu-list").flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll();
        let mut category = String::new();
        let searching = !menu.query.is_empty();
        for (index, entry) in entries.iter().enumerate().take(120) {
            // Senza ricerca le voci sono raggruppate per categoria.
            if !searching && entry.category() != category {
                category = entry.category().to_owned();
                list = list.child(div().px_2().pt_1().text_xs().text_color(rgb(0x6f6f6f)).child(tr_dyn(&category)));
            }
            let picked = entry.clone();
            list = list.child(
                div()
                    .id(("mat-menu-entry", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .text_xs()
                    .cursor_pointer()
                    .when(index == selected, |row| row.bg(rgb(ui::SELECTED)).text_color(rgb(0xffffff)))
                    .when(index != selected, |row| row.hover(|row| row.bg(rgb(ui::ROW_HOVER))))
                    .child(div().w(px(8.)).h(px(8.)).flex_none().rounded_full().bg(rgb(category_color(entry.category()))))
                    .child(div().flex_none().child(tr_dyn(&entry.title())))
                    .when(searching, |row| row.child(div().flex_1().overflow_hidden().whitespace_nowrap().text_color(rgb(0x7a7a7a)).child(tr_dyn(entry.category()))))
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_menu_entry(picked.clone(), window, cx))),
            );
        }
        if entries.is_empty() {
            list = list.child(div().p_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("No nodes match.")));
        }
        let description = entries.get(selected).map(MenuEntry::description);
        div()
            .id("mat-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(5.))
            .shadow_lg()
            // I click dentro il menu non arrivano al canvas.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_menu(window, cx)))
            .children(header.map(|text| div().px_2().pt_1().text_xs().text_color(rgb(ui::ACCENT)).child(text)))
            .child(div().p_2().child(Input::new(&menu.search).xsmall()))
            .child(list)
            .children(description.map(|text| {
                div().px_2().py_1().border_t_1().border_color(rgb(0x3a3a3a)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr_dyn(&text))
            }))
            .into_any_element()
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
