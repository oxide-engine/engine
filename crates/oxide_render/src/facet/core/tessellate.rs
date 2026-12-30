//! Subdivision for Displacement: the long edges of a triangle mesh are split
//! until none is longer than a given length, so that a height read in the
//! vertex shader has vertices to move.
//!
//! The split works on edges, not triangles: an edge is cut at its midpoint once,
//! and every triangle that shares it is cut there too, so the mesh stays closed
//! (no T-junctions, no cracks). Each round splits every edge that is too long,
//! longest first, then rebuilds the triangles from the cut edges of each one
//! (one cut: two triangles, two cuts: three, three cuts: four). Rounds go on
//! until no edge is too long or the triangle budget is spent; with the budget
//! spent, the longest edges have been split first, so the mesh stays even.
//!
//! The vertices of a UV seam are distinct but sit at the same place: their
//! edges have the same length and the same midpoint, so they are cut together
//! and the seam stays closed. Without Bevy: the import (Facet) and the game
//! (meshes without Facet) both use it.

use glam::Vec3;
use std::collections::HashMap;

/// How an attribute is carried to a new vertex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// The average of the two ends (UVs, colors).
    Linear,
    /// The average, normalized (normals).
    Direction,
    /// A tangent with its sign in `w`: the average of `xyz`, normalized; `w` from the first end.
    Tangent,
}

/// An attribute per vertex, its components one after the other.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub components: usize,
    pub blend: Blend,
    pub values: Vec<f32>,
}

impl Channel {
    pub fn new(components: usize, blend: Blend, values: Vec<f32>) -> Self {
        Self { components, blend, values }
    }

    fn midpoint(&mut self, a: u32, b: u32) {
        let n = self.components;
        let (a, b) = (a as usize * n, b as usize * n);
        let mut mid: Vec<f32> = (0..n).map(|k| (self.values[a + k] + self.values[b + k]) * 0.5).collect();
        let normalized = match self.blend {
            Blend::Linear => 0,
            Blend::Direction => n,
            Blend::Tangent => n.min(3),
        };
        if normalized > 0 {
            let length = mid[..normalized].iter().map(|v| v * v).sum::<f32>().sqrt();
            if length > 1e-12 {
                mid[..normalized].iter_mut().for_each(|v| *v /= length);
            } else {
                mid[..normalized].copy_from_slice(&self.values[a..a + normalized]);
            }
        }
        if self.blend == Blend::Tangent && n == 4 {
            mid[3] = self.values[a + 3];
        }
        self.values.extend_from_slice(&mid);
    }
}

/// A triangle list with its attributes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TriangleMesh {
    pub positions: Vec<[f32; 3]>,
    pub channels: Vec<Channel>,
    pub indices: Vec<u32>,
}

/// What a subdivision did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tessellated {
    pub triangles_before: usize,
    pub triangles_after: usize,
    /// The longest edge left (the budget may have stopped earlier than `max_edge`).
    pub longest_edge: f32,
}

/// Splits the edges of `mesh` longer than `max_edge` until none is left, or
/// until the mesh would have more than `max_triangles` triangles.
pub fn tessellate(mesh: &mut TriangleMesh, max_edge: f32, max_triangles: usize) -> Tessellated {
    tessellate_by(mesh, |_, _| max_edge, max_triangles)
}

/// As [`tessellate`], with a length for each edge: `longest` gets its ends. Two triangles ask
/// the same of the edge they share, so the mesh stays closed where the length changes.
pub fn tessellate_by(mesh: &mut TriangleMesh, longest: impl Fn(Vec3, Vec3) -> f32, max_triangles: usize) -> Tessellated {
    let triangles_before = mesh.indices.len() / 3;
    let mut result = Tessellated { triangles_before, triangles_after: triangles_before, longest_edge: longest_edge(mesh) };
    if mesh.indices.len() % 3 != 0 || mesh.indices.iter().any(|&i| i as usize >= mesh.positions.len()) {
        return result;
    }
    // How many times too long an edge is, squared: 0 for one that may be as long as it likes.
    let excess = |mesh: &TriangleMesh, a: u32, b: u32| {
        let [from, to] = [a, b].map(|i| Vec3::from_array(mesh.positions[i as usize]));
        let longest = longest(from, to);
        if longest > 0.0 { from.distance_squared(to) / (longest * longest) } else { 0.0 }
    };
    // Each round at least halves the long edges: a few dozen rounds cover any size.
    for _ in 0..48 {
        let triangles = mesh.indices.len() / 3;
        if triangles >= max_triangles {
            break;
        }
        // The edges too long, each with how many triangles it cuts.
        let mut long: HashMap<(u32, u32), (f32, usize)> = HashMap::new();
        for t in mesh.indices.chunks_exact(3) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let excess = excess(mesh, a, b);
                if excess > 1.0 {
                    long.entry(key(a, b)).or_insert((excess, 0)).1 += 1;
                }
            }
        }
        if long.is_empty() {
            break;
        }
        // Longest first, as long as the budget allows (every cut adds one
        // triangle per triangle that shares the edge).
        let mut order: Vec<((u32, u32), (f32, usize))> = long.into_iter().collect();
        order.sort_by(|x, y| y.1.0.total_cmp(&x.1.0).then(x.0.cmp(&y.0)));
        let mut budget = max_triangles - triangles;
        let mut cut: HashMap<(u32, u32), u32> = HashMap::with_capacity(order.len());
        for (edge, (_, shared)) in order {
            if shared > budget {
                break;
            }
            budget -= shared;
            let middle = mesh.positions.len() as u32;
            let [a, b] = [edge.0, edge.1].map(|i| Vec3::from_array(mesh.positions[i as usize]));
            mesh.positions.push(((a + b) * 0.5).to_array());
            for channel in &mut mesh.channels {
                channel.midpoint(edge.0, edge.1);
            }
            cut.insert(edge, middle);
        }
        if cut.is_empty() {
            break;
        }
        let mut indices = Vec::with_capacity(mesh.indices.len() * 2);
        for t in mesh.indices.chunks_exact(3) {
            split(mesh, [t[0], t[1], t[2]], &cut, &mut indices);
        }
        mesh.indices = indices;
    }
    result.triangles_after = mesh.indices.len() / 3;
    result.longest_edge = longest_edge(mesh);
    result
}

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b { (a, b) } else { (b, a) }
}

fn squared_length(mesh: &TriangleMesh, a: u32, b: u32) -> f32 {
    Vec3::from_array(mesh.positions[a as usize]).distance_squared(Vec3::from_array(mesh.positions[b as usize]))
}

fn longest_edge(mesh: &TriangleMesh) -> f32 {
    let mut longest = 0.0f32;
    for t in mesh.indices.chunks_exact(3) {
        if t.iter().any(|&i| i as usize >= mesh.positions.len()) {
            continue;
        }
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            longest = longest.max(squared_length(mesh, a, b));
        }
    }
    longest.sqrt()
}

/// Rebuilds triangle `t` from its cut edges, keeping its winding.
fn split(mesh: &TriangleMesh, t: [u32; 3], cut: &HashMap<(u32, u32), u32>, out: &mut Vec<u32>) {
    let mid = |i: usize| cut.get(&key(t[i], t[(i + 1) % 3])).copied();
    let cuts = [mid(0), mid(1), mid(2)];
    match cuts.iter().filter(|c| c.is_some()).count() {
        0 => out.extend_from_slice(&t),
        1 => {
            // Rotate so that the cut edge is the first (a → b), c opposite.
            let i = cuts.iter().position(Option::is_some).unwrap_or(0);
            let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            let m = cuts[i].unwrap_or(a);
            out.extend_from_slice(&[a, m, c, m, b, c]);
        }
        2 => {
            // Rotate so that the uncut edge is the last (c → a): ab and bc are cut.
            let free = cuts.iter().position(Option::is_none).unwrap_or(2);
            let i = (free + 1) % 3;
            let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            let (m1, m2) = (cuts[i].unwrap_or(a), cuts[(i + 1) % 3].unwrap_or(b));
            out.extend_from_slice(&[m1, b, m2]);
            // The quad a, m1, m2, c along its shorter diagonal.
            if squared_length(mesh, a, m2) <= squared_length(mesh, m1, c) {
                out.extend_from_slice(&[a, m1, m2, a, m2, c]);
            } else {
                out.extend_from_slice(&[a, m1, c, m1, m2, c]);
            }
        }
        _ => {
            let (a, b, c) = (t[0], t[1], t[2]);
            let (ab, bc, ca) = (cuts[0].unwrap_or(a), cuts[1].unwrap_or(b), cuts[2].unwrap_or(c));
            out.extend_from_slice(&[a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
        }
    }
}

/// [`SourceMesh::detail_floor`](super::dag::SourceMesh::detail_floor) of a
/// tessellated mesh: a simplified level counts as off by half its edge, about
/// what a displaced surface loses when sampled that coarsely.
pub const DETAIL_FLOOR: f32 = 0.5;

/// [`tessellate`] on the source of a Facet mesh: positions, normals, UVs, colors.
/// It also sets the [`DETAIL_FLOOR`], so the levels of detail keep the density.
pub fn tessellate_source(source: &mut super::dag::SourceMesh, max_edge: f32, max_triangles: usize) -> Tessellated {
    let flat3 = |v: &[[f32; 3]]| v.iter().flatten().copied().collect::<Vec<f32>>();
    let mut channels = Vec::new();
    if !source.normals.is_empty() {
        channels.push(Channel::new(3, Blend::Direction, flat3(&source.normals)));
    }
    if !source.uvs.is_empty() {
        channels.push(Channel::new(2, Blend::Linear, source.uvs.iter().flatten().copied().collect()));
    }
    if !source.colors.is_empty() {
        channels.push(Channel::new(4, Blend::Linear, source.colors.iter().flatten().copied().collect()));
    }
    let mut mesh = TriangleMesh { positions: std::mem::take(&mut source.positions), channels, indices: std::mem::take(&mut source.indices) };
    let result = tessellate(&mut mesh, max_edge, max_triangles);
    source.detail_floor = DETAIL_FLOOR;
    source.positions = mesh.positions;
    source.indices = mesh.indices;
    let mut channels = mesh.channels.into_iter();
    if !source.normals.is_empty() {
        source.normals = channels.next().map(|c| c.values.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect()).unwrap_or_default();
    }
    if !source.uvs.is_empty() {
        source.uvs = channels.next().map(|c| c.values.chunks_exact(2).map(|v| [v[0], v[1]]).collect()).unwrap_or_default();
    }
    if !source.colors.is_empty() {
        source.colors = channels.next().map(|c| c.values.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect()).unwrap_or_default();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A 1 × 1 quad of two triangles, with UVs.
    fn quad() -> TriangleMesh {
        TriangleMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            channels: vec![
                Channel::new(2, Blend::Linear, vec![0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0]),
                Channel::new(3, Blend::Direction, [0.0, 0.0, 1.0].repeat(4)),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    fn area(mesh: &TriangleMesh) -> f32 {
        mesh.indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(mesh.positions[i as usize]));
                (b - a).cross(c - a).length() * 0.5
            })
            .sum()
    }

    /// Every edge has two triangles, or one on the border, in opposite
    /// directions: no T-junction (a crack would leave an edge used once inside).
    fn border_edges(mesh: &TriangleMesh) -> usize {
        let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
        for t in mesh.indices.chunks_exact(3) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *directed.entry((a, b)).or_default() += 1;
            }
        }
        directed.keys().filter(|(a, b)| !directed.contains_key(&(*b, *a))).count()
    }

    #[test]
    fn every_edge_ends_up_short_and_the_surface_stays_the_same() {
        let mut mesh = quad();
        let result = tessellate(&mut mesh, 0.1, 1_000_000);
        assert!(result.longest_edge <= 0.1 + 1e-6, "{result:?}");
        assert!(result.triangles_after > 200, "{result:?}");
        assert!((area(&mesh) - 1.0).abs() < 1e-4);
        // All the triangles face up, as the original ones (winding kept).
        for t in mesh.indices.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from_array(mesh.positions[i as usize]));
            assert!((b - a).cross(c - a).z > 0.0);
        }
        // The border of the quad only: the inside is closed.
        let perimeter_edges = border_edges(&mesh);
        let expected = 4 * 2usize.pow((1.0f32 / result.longest_edge).log2().ceil() as u32);
        assert!(perimeter_edges <= expected * 2, "{perimeter_edges} border edges");
        // UVs and normals follow the positions.
        let uv = &mesh.channels[0].values;
        for (i, p) in mesh.positions.iter().enumerate() {
            assert!((uv[i * 2] - p[0]).abs() < 1e-5 && (uv[i * 2 + 1] - p[1]).abs() < 1e-5);
        }
        assert!(mesh.channels[1].values.chunks_exact(3).all(|n| (n[2] - 1.0).abs() < 1e-5));
    }

    #[test]
    fn no_cracks_between_triangles_of_different_sizes() {
        // A large triangle next to a strip of small ones: the shared edge is cut
        // on both sides.
        let mut mesh = TriangleMesh {
            positions: vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0], [4.0, 4.0, 0.0]],
            channels: Vec::new(),
            indices: vec![0, 1, 2, 1, 3, 2],
        };
        tessellate(&mut mesh, 0.7, 1_000_000);
        // Only the square's perimeter may have edges used in one direction.
        let perimeter: Vec<(u32, u32)> = {
            let mut directed: HashMap<(u32, u32), usize> = HashMap::new();
            for t in mesh.indices.chunks_exact(3) {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    *directed.entry((a, b)).or_default() += 1;
                }
            }
            directed.keys().filter(|(a, b)| !directed.contains_key(&(*b, *a))).copied().collect()
        };
        assert_eq!(perimeter.len(), border_edges(&mesh));
        for (a, b) in perimeter {
            let [p, q] = [a, b].map(|i| Vec3::from_array(mesh.positions[i as usize]));
            let on_border = |v: Vec3| v.x.abs() < 1e-5 || v.y.abs() < 1e-5 || (v.x - 4.0).abs() < 1e-5 || (v.y - 4.0).abs() < 1e-5;
            assert!(on_border(p) && on_border(q) && (p.x == q.x || p.y == q.y), "open edge inside: {p} {q}");
        }
    }

    #[test]
    fn the_budget_stops_the_subdivision() {
        let mut mesh = quad();
        let result = tessellate(&mut mesh, 0.001, 5_000);
        assert!(result.triangles_after <= 5_000 && result.triangles_after > 1_000, "{result:?}");
        assert!(result.longest_edge > 0.001);
        assert!((area(&mesh) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn short_edges_and_no_length_leave_the_mesh_alone() {
        let mut mesh = quad();
        assert_eq!(tessellate(&mut mesh, 2.0, 1_000).triangles_after, 2);
        assert_eq!(tessellate(&mut mesh, 0.0, 1_000).triangles_after, 2);
        assert_eq!(mesh, quad());
    }

    #[test]
    fn facet_sources_keep_their_attributes() {
        let mut source = crate::facet::core::dag::SourceMesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: Vec::new(),
            indices: vec![0, 1, 2],
            detail_floor: 0.0,
            solid: false,
        };
        let result = tessellate_source(&mut source, 0.25, 100_000);
        assert!(result.triangles_after >= 16);
        assert_eq!(source.normals.len(), source.positions.len());
        assert_eq!(source.uvs.len(), source.positions.len());
        assert!(source.colors.is_empty());
        assert_eq!(source.detail_floor, DETAIL_FLOOR);
        source.validate().expect("still a valid mesh");
    }

    #[test]
    fn a_tessellated_flat_plane_keeps_its_levels_of_detail() {
        use crate::facet::core::dag;
        // A flat plane simplifies for free: without the floor every level
        // would have no error and the coarsest would be drawn up close.
        let plane = || dag::SourceMesh {
            positions: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: Vec::new(),
            indices: vec![0, 1, 2, 0, 2, 3],
            detail_floor: 0.0,
            solid: false,
        };
        let mut floored = plane();
        tessellate_source(&mut floored, 0.05, 1_000_000);
        let mut free = floored.clone();
        free.detail_floor = 0.0;
        let errors = |mesh: &dag::SourceMesh| dag::build(&mut mesh.clone()).groups.iter().map(|g| g.error).collect::<Vec<f32>>();
        // Rounding aside: the plane is two metres wide.
        let free = errors(&free);
        assert!(free.iter().all(|&e| e < 5e-4), "a flat plane has no simplification error: {free:?}");
        let floored = errors(&floored);
        assert!(!floored.is_empty());
        // At least half the finest edge, and growing with the coarser levels.
        assert!(floored.iter().all(|&e| e >= 0.5 * 0.05 * DETAIL_FLOOR));
        let coarsest = floored.iter().copied().fold(0.0, f32::max);
        assert!(coarsest > 4.0 * 0.05 * DETAIL_FLOOR, "coarsest level error {coarsest}");
    }
}
