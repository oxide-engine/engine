//! Geometria del grafo sul canvas, in unità del grafo (pixel a zoom 1): la
//! usano sia il disegno sia il "che cosa c'è sotto il mouse", così coincidono.

use oxide_render::material_graph::core::codegen::NodePins;
use oxide_render::material_graph::core::nodes::{self, PinKind};
use oxide_render::material_graph::core::{Comment, MaterialGraph, Node, NodeId, PinType};
use crate::node_canvas::{Hit as CanvasHit, Scene, SceneComment, SceneNode, ScenePin, SceneWire, Shape};
use std::collections::BTreeMap;

pub const NODE_WIDTH: f32 = 190.;
pub const OUTPUT_WIDTH: f32 = 210.;
pub use crate::node_canvas::{COMMENT_TITLE, HEADER, PADDING, REROUTE, ROW};
/// Lato dell'anteprima dentro il nodo.
pub const THUMBNAIL: f32 = 96.;
/// Righe occupate al minimo da un nodo con il campione di colore.
const SWATCH_ROWS: f32 = 3.;

pub type Point = [f32; 2];

pub fn is_reroute(node: &Node) -> bool {
    node.kind == nodes::REROUTE
}

pub fn node_width(node: &Node) -> f32 {
    match node.kind.as_str() {
        nodes::REROUTE => REROUTE,
        nodes::MATERIAL_OUTPUT => OUTPUT_WIDTH,
        _ => NODE_WIDTH,
    }
}

/// La proprietà con il colore, per i nodi che mostrano un campione.
pub fn color_prop(kind: &str) -> Option<&'static str> {
    match kind {
        "color" | "constant3" | "constant4" => Some("value"),
        "color_parameter" => Some("default"),
        _ => None,
    }
}

/// Il campione di colore di un nodo: posizione nel nodo e dimensione.
pub fn swatch_rect(node: &Node) -> Option<(Point, Point)> {
    color_prop(&node.kind).map(|_| ([PADDING, HEADER + PADDING], [112., SWATCH_ROWS * ROW - PADDING]))
}

thread_local! {
    /// Node Preview: la preferenza vale per tutti i grafi aperti, e con le
    /// miniature i nodi sono più alti ovunque si calcoli la loro forma.
    static NODE_PREVIEWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Accende o spegne le miniature di tutti i nodi.
pub fn set_node_previews(on: bool) {
    NODE_PREVIEWS.set(on);
}

/// Il nodo mostra la miniatura della sua prima uscita. Un valore solo (una
/// costante, il tempo) sarebbe un quadrato di un colore: lì non serve.
pub fn shows_thumbnail(node: &Node, pins: &NodePins) -> bool {
    let Some((_, _, kind)) = pins.outputs.first().filter(|_| NODE_PREVIEWS.get() && !is_reroute(node)) else { return false };
    let flat = matches!(node.kind.as_str(), "time" | "sine_time" | "object_position" | "camera_position")
        || nodes::find(&node.kind).is_some_and(|def| def.inputs.is_empty() && matches!(def.category, "Constants" | "Parameters"));
    !flat || *kind == PinKind::Fixed(PinType::Texture2d)
}

/// Larghezza e altezza di un nodo.
pub fn node_size(node: &Node, pins: &NodePins) -> Point {
    if is_reroute(node) {
        return [REROUTE, REROUTE];
    }
    let rows = pins.inputs.len().max(pins.outputs.len()).max(1) as f32;
    let rows = if color_prop(&node.kind).is_some() { rows.max(SWATCH_ROWS) } else { rows };
    let thumbnail = if shows_thumbnail(node, pins) { THUMBNAIL + PADDING } else { 0. };
    [node_width(node), HEADER + rows * ROW + PADDING + thumbnail]
}

/// Dove sta un pin, nel grafo. `None` se il nodo non ha quel pin.
pub fn pin_position(node: &Node, pins: &NodePins, pin: &str, output: bool) -> Option<Point> {
    if is_reroute(node) {
        let x = if output { REROUTE } else { 0. };
        return Some([node.pos[0] + x, node.pos[1] + REROUTE / 2.]);
    }
    let index = if output { pins.outputs.iter().position(|(name, _, _)| name == pin)? } else { pins.inputs.iter().position(|p| p.name == pin)? };
    let x = if output { node_width(node) } else { 0. };
    Some([node.pos[0] + x, node.pos[1] + HEADER + index as f32 * ROW + ROW / 2.])
}

pub use crate::node_canvas::inside;
#[cfg(test)]
use crate::node_canvas::link_curve;

/// Che cosa c'è in un punto del grafo.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Pin { node: NodeId, pin: String, output: bool },
    Node(NodeId),
    /// Il campione di colore di un nodo.
    Swatch(NodeId),
    CommentTitle(NodeId),
    CommentResize(NodeId),
    /// Indice in `graph.links`.
    Link(usize),
    Empty,
}

/// The geometry of the graph as a canvas scene (no colours or text): the
/// drawing fills in the rest, hit testing uses it as it is, so the two agree.
pub fn scene_geometry(graph: &MaterialGraph, pins: &BTreeMap<NodeId, NodePins>) -> Scene {
    let empty = NodePins::default();
    let pin = |name: &str, row: usize| ScenePin { name: name.to_owned(), row, ..Default::default() };
    let nodes = graph
        .nodes
        .iter()
        .map(|node| {
            let node_pins = pins.get(&node.id).unwrap_or(&empty);
            let reroute = is_reroute(node);
            SceneNode {
                id: node.id.0,
                pos: node.pos,
                size: node_size(node, node_pins),
                shape: if reroute { Shape::Reroute } else { Shape::Box },
                inputs: if reroute { vec![pin("in", 0)] } else { node_pins.inputs.iter().enumerate().map(|(i, p)| pin(&p.name, i)).collect() },
                outputs: if reroute { vec![pin("out", 0)] } else { node_pins.outputs.iter().enumerate().map(|(i, (name, _, _))| pin(name, i)).collect() },
                hot: swatch_rect(node),
                ..Default::default()
            }
        })
        .collect();
    let wires = graph
        .links
        .iter()
        .map(|link| SceneWire { from: (link.from.node.0, link.from.pin.clone()), to: (link.to.node.0, link.to.pin.clone()), ..Default::default() })
        .collect();
    let comments = graph.comments.iter().map(|c| SceneComment { id: c.id.0, pos: c.pos, size: c.size, ..Default::default() }).collect();
    Scene { nodes, wires, comments }
}

/// Che cosa c'è sotto `p`: prima i pin, poi i nodi (quello disegnato sopra
/// vince), i fili, e in fondo i riquadri di commento.
pub fn hit_test(graph: &MaterialGraph, pins: &BTreeMap<NodeId, NodePins>, p: Point) -> Hit {
    match scene_geometry(graph, pins).hit_test(p) {
        CanvasHit::Pin { node, pin, output } => Hit::Pin { node: NodeId(node), pin, output },
        CanvasHit::Node(id) => Hit::Node(NodeId(id)),
        CanvasHit::Hot(id) => Hit::Swatch(NodeId(id)),
        CanvasHit::CommentTitle(id) => Hit::CommentTitle(NodeId(id)),
        CanvasHit::CommentResize(id) => Hit::CommentResize(NodeId(id)),
        CanvasHit::Wire(index) => Hit::Link(index),
        CanvasHit::Empty => Hit::Empty,
    }
}

/// La curva del collegamento `index`, se i suoi due pin esistono.
#[cfg(test)]
pub fn link_points(graph: &MaterialGraph, pins: &BTreeMap<NodeId, NodePins>, index: usize) -> Option<[Point; 4]> {
    let link = graph.links.get(index)?;
    let empty = NodePins::default();
    let from = graph.node(link.from.node)?;
    let to = graph.node(link.to.node)?;
    let start = pin_position(from, pins.get(&from.id).unwrap_or(&empty), &link.from.pin, true)?;
    let end = pin_position(to, pins.get(&to.id).unwrap_or(&empty), &link.to.pin, false)?;
    Some(link_curve(start, end))
}

/// I nodi dentro un riquadro di commento (il loro angolo in alto a sinistra).
pub fn nodes_in_comment(graph: &MaterialGraph, comment: &Comment) -> Vec<NodeId> {
    graph.nodes.iter().filter(|node| inside(node.pos, comment.pos, comment.size)).map(|node| node.id).collect()
}

/// Il rettangolo (origine, dimensione) che contiene i nodi dati.
pub fn bounds_of(graph: &MaterialGraph, pins: &BTreeMap<NodeId, NodePins>, ids: impl Iterator<Item = NodeId>) -> Option<(Point, Point)> {
    let empty = NodePins::default();
    let mut min = [f32::MAX; 2];
    let mut max = [f32::MIN; 2];
    let mut any = false;
    for id in ids {
        let (pos, size) = match graph.node(id) {
            Some(node) => (node.pos, node_size(node, pins.get(&id).unwrap_or(&empty))),
            None => match graph.comments.iter().find(|c| c.id == id) {
                Some(comment) => (comment.pos, comment.size),
                None => continue,
            },
        };
        any = true;
        for axis in 0..2 {
            min[axis] = min[axis].min(pos[axis]);
            max[axis] = max[axis].max(pos[axis] + size[axis]);
        }
    }
    any.then(|| (min, [max[0] - min[0], max[1] - min[1]]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::codegen::{NoFunctions, node_pins};
    use crate::node_canvas::bezier;

    fn pins_for(graph: &MaterialGraph) -> BTreeMap<NodeId, NodePins> {
        graph.nodes.iter().map(|node| (node.id, node_pins(node, &NoFunctions))).collect()
    }

    #[test]
    fn pins_nodes_and_links_are_hit_where_they_are_drawn() {
        let mut graph = MaterialGraph::new_material();
        let out = graph.output_node().unwrap().id;
        graph.node_mut(out).unwrap().pos = [400., 0.];
        let add = graph.add_node("add", [0., 0.]);
        graph.link(add, "out", out, "roughness");
        let pins = pins_for(&graph);
        let add_node = graph.node(add).unwrap();

        let a = pin_position(add_node, &pins[&add], "a", false).unwrap();
        assert_eq!(a, [0., HEADER + ROW / 2.]);
        assert_eq!(hit_test(&graph, &pins, [a[0] + 3., a[1] - 2.]), Hit::Pin { node: add, pin: "a".into(), output: false });
        let output = pin_position(add_node, &pins[&add], "out", true).unwrap();
        assert_eq!(hit_test(&graph, &pins, output), Hit::Pin { node: add, pin: "out".into(), output: true });
        assert_eq!(hit_test(&graph, &pins, [90., 10.]), Hit::Node(add));
        // A metà del filo.
        let curve = link_points(&graph, &pins, 0).unwrap();
        let middle = bezier(&curve, 0.5);
        assert_eq!(hit_test(&graph, &pins, [middle[0], middle[1] + 2.]), Hit::Link(0));
        assert_eq!(hit_test(&graph, &pins, [-300., -300.]), Hit::Empty);
        assert!(pin_position(add_node, &pins[&add], "nope", false).is_none());
    }

    #[test]
    fn comments_and_reroutes() {
        let mut graph = MaterialGraph::new_material();
        // Material Output fuori dal riquadro.
        let out = graph.output_node().unwrap().id;
        graph.node_mut(out).unwrap().pos = [600., 600.];
        let reroute = graph.add_node(nodes::REROUTE, [100., 100.]);
        let inside_node = graph.add_node("constant", [-180., -140.]);
        graph.comments.push(Comment { id: NodeId(90), title: "Group".into(), pos: [-200., -200.], size: [300., 200.], color: [0.2; 3] });
        let pins = pins_for(&graph);
        assert_eq!(hit_test(&graph, &pins, [-100., -190.]), Hit::CommentTitle(NodeId(90)));
        assert_eq!(hit_test(&graph, &pins, [95., -5.]), Hit::CommentResize(NodeId(90)));
        assert_eq!(nodes_in_comment(&graph, &graph.comments[0]), vec![inside_node]);
        assert_eq!(hit_test(&graph, &pins, [100. + REROUTE / 2., 100. + REROUTE / 2.]), Hit::Node(reroute));
        assert_eq!(hit_test(&graph, &pins, [100. + REROUTE, 111.]), Hit::Pin { node: reroute, pin: "out".into(), output: true });
        assert_eq!(hit_test(&graph, &pins, [100., 111.]), Hit::Pin { node: reroute, pin: "in".into(), output: false });
        let (origin, size) = bounds_of(&graph, &pins, [reroute, inside_node].into_iter()).unwrap();
        assert_eq!(origin, [-180., -140.]);
        assert!(size[0] > 280. && size[1] > 240.);
    }

    #[test]
    fn color_nodes_have_a_swatch_to_click() {
        let mut graph = MaterialGraph::new_material();
        for kind in ["color", "constant3", "color_parameter"] {
            let id = graph.add_node(kind, [1000., 1000.]);
            let pins = pins_for(&graph);
            let node = graph.node(id).unwrap();
            let (origin, size) = swatch_rect(node).unwrap();
            let extent = node_size(node, &pins[&id]);
            assert!(origin[0] + size[0] < extent[0] && origin[1] + size[1] < extent[1], "{kind}: the swatch fits in the node");
            assert_eq!(hit_test(&graph, &pins, [1000. + origin[0] + 20., 1000. + origin[1] + 20.]), Hit::Swatch(id));
            assert_eq!(hit_test(&graph, &pins, [1010., 1010.]), Hit::Node(id));
            graph.remove_node(id);
        }
    }

    #[test]
    fn thumbnails_make_nodes_taller() {
        let mut graph = MaterialGraph::new_material();
        let noise = graph.add_node("noise_gradient", [0., 0.]);
        let pins = pins_for(&graph);
        let plain = node_size(graph.node(noise).unwrap(), &pins[&noise]);
        set_node_previews(true);
        let tall = node_size(graph.node(noise).unwrap(), &pins[&noise]);
        assert_eq!(tall[1] - plain[1], THUMBNAIL + PADDING);
        let output = graph.output_node().unwrap();
        assert!(!shows_thumbnail(output, &pins[&output.id]), "Material Output already has the material preview");
    }
}
