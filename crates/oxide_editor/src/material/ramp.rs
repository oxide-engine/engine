//! The colour ramp of a Smooth Ramp in Details, as Blender's: the gradient,
//! a marker per stop under it, and the selected stop's position and colour.
//! A click on the gradient adds a stop there, a marker drags along it, the
//! buttons add a stop after the selected one or delete it. Every change is a
//! value: the shader does not change, the preview follows at once.

use super::editor::{Drag, MaterialEditor, Target};
use super::fields::{self, NumberOptions};
use crate::i18n::tr;
use crate::ui;
use gpui::{AnyElement, Context, MouseButton, MouseDownEvent, SharedString, Window, canvas, div, prelude::*, px, relative, rgb};
use oxide_render::material_graph::core::types::{self, RampStop};
use oxide_render::material_graph::core::{MaterialGraph, Node, NodeId, Value};

/// The stops as stored (not sorted: the selection keeps its index while a
/// stop is dragged past another).
pub fn stops_of(node: &Node) -> Vec<RampStop> {
    match node.props.get("stops") {
        Some(Value::Ramp(stops)) if !stops.is_empty() => stops.clone(),
        _ => types::default_ramp(),
    }
}

/// Changes the stops of a Smooth Ramp in the graph.
pub fn edit_stops(graph: &mut MaterialGraph, node: NodeId, change: impl FnOnce(&mut Vec<RampStop>)) {
    let Some(current) = graph.node(node) else { return };
    let mut stops = stops_of(current);
    change(&mut stops);
    graph.set_prop(node, "stops", Value::Ramp(stops));
}

/// A new stop at `position`, with the colour the ramp has there. Returns its index.
pub fn add_stop(graph: &mut MaterialGraph, node: NodeId, position: f32) -> Option<usize> {
    let current = graph.node(node)?;
    let mode = current.prop_text("interpolation").unwrap_or(types::RAMP_MODES[0]).to_owned();
    let position = position.clamp(0., 1.);
    let color = types::ramp_color(&stops_of(current), &mode, position);
    let mut index = 0;
    edit_stops(graph, node, |stops| {
        stops.push(RampStop::new(position, color));
        index = stops.len() - 1;
    });
    Some(index)
}

impl MaterialEditor {
    /// The selected stop of a ramp node (the first when none is).
    pub(super) fn ramp_stop(&self, node: &Node) -> usize {
        let count = stops_of(node).len();
        self.ramp_selected.filter(|(id, index)| *id == node.id && *index < count).map_or(0, |(_, index)| index)
    }

    /// The position along the gradient bar (0..1) of a point of the window.
    pub(super) fn ramp_fraction(&self, x: gpui::Pixels) -> f32 {
        let bounds = self.ramp_bar.get();
        let width = f32::from(bounds.size.width).max(1.);
        (f32::from(x - bounds.origin.x) / width).clamp(0., 1.)
    }

    pub(super) fn ramp_editor(&mut self, node: &Node, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = node.id;
        let stops = stops_of(node);
        let selected = self.ramp_stop(node);
        let stop = stops[selected];
        let bar_bounds = self.ramp_bar.clone();
        let gradient = div()
            .id("mat-ramp-bar")
            .relative()
            .w_full()
            .h(px(22.))
            .cursor(gpui::CursorStyle::Crosshair)
            .child(crate::node_canvas::gradient_bar(&super::canvas::ramp_samples(node)).size_full().rounded(px(3.)).border_1().border_color(rgb(0x151515)))
            .child(canvas(move |bounds, _, _| bar_bounds.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
            .tooltip(ui::tooltip(tr("Click to add a stop with the colour of that point")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let position = this.ramp_fraction(event.position.x);
                    this.doc.checkpoint("Add Stop");
                    let mut added = None;
                    this.doc.edit_live(|graph| added = add_stop(graph, id, position));
                    if let Some(index) = added {
                        this.ramp_selected = Some((id, index));
                        // Held down, the new stop follows the mouse.
                        this.drag = Some(Drag::RampStop { node: id, index });
                    }
                    cx.notify();
                }),
            );
        let mut markers = div().relative().w_full().h(px(14.));
        for (index, stop) in stops.iter().enumerate() {
            let chosen = index == selected;
            markers = markers.child(
                div()
                    .id(("mat-ramp-stop", index))
                    .absolute()
                    .top_0()
                    .left(relative(stop.position.clamp(0., 1.)))
                    .ml(px(-6.))
                    .w(px(12.))
                    .h(px(14.))
                    .rounded(px(2.))
                    .border_2()
                    .border_color(rgb(if chosen { 0xffffff } else { 0x5a5a5a }))
                    .bg(fields::swatch_color(stop.color))
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.ramp_selected = Some((id, index));
                            this.doc.checkpoint("Move Stop");
                            this.drag = Some(Drag::RampStop { node: id, index });
                            cx.notify();
                        }),
                    ),
            );
        }
        let position = fields::number_field(
            self,
            &format!("ramp-pos|{id}|{selected}"),
            f64::from(stop.position),
            None,
            NumberOptions { min: Some(0.), max: Some(1.), step: Some(0.005), ..Default::default() },
            Target::RampPosition { node: id, index: selected },
            window,
            cx,
        );
        let swatch = fields::color_swatch(SharedString::from(format!("mat-ramp-color|{id}|{selected}")), fields::swatch_color(stop.color))
            .w(px(26.))
            .h(px(22.))
            .tooltip(ui::tooltip(tr("Colour of the selected stop")))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                let at = event.position();
                this.open_picker(Target::RampColor { node: id, index: selected }, &Value::Color(stop.color), at, window, cx);
            }));
        let count = stops.len();
        let add = ui::icon_button(
            SharedString::from(format!("mat-ramp-add|{id}")),
            "create",
            None,
            false,
            cx.listener(move |this, _, _, cx| {
                let Some(node) = this.doc.graph.node(id) else { return };
                let mut sorted = stops_of(node);
                let from = sorted[selected.min(sorted.len() - 1)].position;
                sorted.sort_by(|a, b| a.position.total_cmp(&b.position));
                // Halfway to the next stop (or to the end).
                let next = sorted.iter().map(|s| s.position).find(|p| *p > from).unwrap_or(1.);
                let position = if next > from { (from + next) * 0.5 } else { (from * 0.5).max(0.) };
                let mut added = None;
                this.doc.edit("Add Stop", |graph| added = add_stop(graph, id, position));
                this.ramp_selected = added.map(|index| (id, index));
                cx.notify();
            }),
        )
        .tooltip(ui::tooltip(tr("Add a stop after the selected one")));
        let remove = ui::icon_button(
            SharedString::from(format!("mat-ramp-remove|{id}")),
            "trash",
            None,
            false,
            cx.listener(move |this, _, _, cx| {
                if count <= 1 {
                    return;
                }
                this.doc.edit("Delete Stop", |graph| {
                    edit_stops(graph, id, |stops| {
                        stops.remove(selected.min(stops.len() - 1));
                    })
                });
                this.ramp_selected = Some((id, selected.saturating_sub(1)));
                cx.notify();
            }),
        )
        .tooltip(ui::tooltip(tr("Delete the selected stop")))
        .when(count <= 1, |button| button.opacity(0.4));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap_1()
            .child(gradient)
            .child(markers)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(swatch)
                    .child(div().flex_1().min_w(px(0.)).child(position))
                    .child(add)
                    .child(remove),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_are_added_with_the_colour_of_the_ramp_and_edited_in_place() {
        let mut graph = MaterialGraph::new_material();
        let ramp = graph.add_node("smooth_ramp", [0., 0.]);
        assert_eq!(stops_of(graph.node(ramp).unwrap()).len(), 2);
        graph.set_prop(ramp, "interpolation", Value::Text("Linear".into()));
        let index = add_stop(&mut graph, ramp, 0.25).unwrap();
        let stops = stops_of(graph.node(ramp).unwrap());
        assert_eq!(index, 2);
        assert_eq!(stops[2].position, 0.25);
        assert!((stops[2].color[0] - 0.25).abs() < 1e-5, "{:?}", stops[2].color);
        edit_stops(&mut graph, ramp, |stops| stops[2].position = 0.9);
        assert_eq!(stops_of(graph.node(ramp).unwrap())[2].position, 0.9);
    }
}
