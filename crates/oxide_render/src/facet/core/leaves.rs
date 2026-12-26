//! The full detail of a mesh, read back from its pages: the clusters of the leaves are
//! the triangles of the model as it was imported. The brush of the vertex colours works
//! on these vertices.

use std::borrow::Cow;
use std::collections::HashMap;

use super::format::{MeshData, NONE, decode_triangle, decode_vertex, page_cluster};

/// The vertices of the leaves, one for each place of the grid: the copies that a hard
/// edge or a seam of the UVs makes are one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Leaves {
    /// On the grid of the mesh ([`MeshData::position_precision`]).
    pub places: Vec<[i32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// Linear, white where the mesh has none.
    pub colors: Vec<[f32; 4]>,
    pub triangles: Vec<[u32; 3]>,
}

/// Reads the leaves of `mesh`; `page` gives the words of a page.
pub fn read<'a, E>(mesh: &MeshData, mut page: impl FnMut(u32) -> Result<Cow<'a, [u32]>, E>) -> Result<Leaves, E> {
    let mut out = Leaves::default();
    let mut found = HashMap::new();
    let cells = (mesh.position_precision as f32).exp2();
    for (index, entry) in mesh.pages.iter().enumerate() {
        let words = page(index as u32)?;
        for cluster in (0..entry.clusters).map(|c| page_cluster(&words, c)).filter(|cluster| cluster.generating_group == NONE) {
            let vertices: Vec<u32> = (0..cluster.vertex_count())
                .map(|v| {
                    let vertex = decode_vertex(&words, &cluster, v, mesh.position_precision);
                    // Exact: the positions are whole steps of the grid.
                    let place = vertex.position.map(|v| (v * cells).round() as i32);
                    let i = *found.entry(place).or_insert_with(|| {
                        out.places.push(place);
                        out.normals.push([0.0; 3]);
                        out.colors.push(vertex.color);
                        out.places.len() as u32 - 1
                    });
                    (0..3).for_each(|axis| out.normals[i as usize][axis] += vertex.normal[axis]);
                    i
                })
                .collect();
            out.triangles.extend((0..cluster.triangle_count()).map(|t| decode_triangle(&words, &cluster, t).map(|corner| vertices[corner as usize])));
        }
    }
    for normal in &mut out.normals {
        let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
        if length > 1e-6 {
            *normal = normal.map(|v| v / length);
        }
    }
    Ok(out)
}
