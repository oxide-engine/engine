//! Assemblies: a mesh described as a few pieces and the many places where each
//! one goes. A tree is a dozen twigs repeated thousands of times: written out leaf
//! by leaf it is hundreds of megabytes, as an assembly it is a few.
//!
//! They are an extension of a glTF primitive, `OXIDE_assembly`:
//!
//! ```json
//! "extensions": { "OXIDE_assembly": { "parts": [{
//!     "attributes": { "POSITION": 4, "NORMAL": 5, "TEXCOORD_0": 6, "COLOR_0": 7 },
//!     "indices": 8,
//!     "instances": { "TRANSLATION": 9, "X": 10, "Y": 11, "Z": 12, "LEAN": 13, "COLOR": 14 }
//! }] } }
//! ```
//!
//! `X`, `Y` and `Z` are where the axes of the piece go (turn and scale together).
//! `COLOR` multiplies the colour of the vertices, alpha (their occlusion) included.
//! `LEAN` bends the normals of a copy that way, whichever side they are on: the
//! crown of a tree takes the light as one rounded body. `COLOR_0`, `COLOR` and
//! `LEAN` are optional.
//!
//! The pieces are put together when the model becomes virtual geometry
//! ([`crate::facet`]), which then simplifies the whole tree, not each twig. The
//! primitive's own attributes hold at least one piece in its place: it is all that
//! a program that does not know the extension draws.

use anyhow::bail;
use oxide_axes::glam::{Mat3, Vec3};
use oxide_axes::y_up;
use oxide_render::facet::core::dag::SourceMesh;

/// Where the parts are in a primitive.
pub const PARTS: &str = "/extensions/OXIDE_assembly/parts";

/// More triangles than this are a mistake in the file, not a plant.
const MAX_TRIANGLES: usize = 24_000_000;

/// A piece, in the axes of the engine.
pub struct Piece {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Option<Vec<[f32; 4]>>,
    pub indices: Vec<u32>,
}

/// The places of a piece. The vectors are in the axes of the engine, and say where
/// the axes of the source (glTF) go.
pub struct Places {
    pub translation: Vec<[f32; 3]>,
    pub axes: [Vec<[f32; 3]>; 3],
    pub lean: Option<Vec<[f32; 3]>>,
    pub colors: Option<Vec<[f32; 4]>>,
}

/// Adds every copy of `piece` to `mesh`.
pub fn place(piece: &Piece, places: &Places, mesh: &mut SourceMesh) -> anyhow::Result<()> {
    let (vertices, count) = (piece.positions.len(), places.translation.len());
    let short = |length: Option<usize>, wanted: usize| length.is_some_and(|length| length != wanted);
    if short(Some(piece.normals.len()), vertices)
        || short(Some(piece.uvs.len()), vertices)
        || short(piece.colors.as_ref().map(Vec::len), vertices)
        || places.axes.iter().any(|axis| axis.len() != count)
        || short(places.lean.as_ref().map(Vec::len), count)
        || short(places.colors.as_ref().map(Vec::len), count)
    {
        bail!("the attributes of a part have different lengths");
    }
    if let Some(index) = piece.indices.iter().find(|index| **index as usize >= vertices) {
        bail!("index {index} is outside the {vertices} vertices of a part");
    }
    if (mesh.indices.len() + piece.indices.len() * count) / 3 > MAX_TRIANGLES {
        bail!("more than {MAX_TRIANGLES} triangles");
    }
    // A mesh without a colour is white.
    if mesh.colors.is_empty() && (piece.colors.is_some() || places.colors.is_some()) {
        mesh.colors = vec![[1.0; 4]; mesh.positions.len()];
    }
    // From the engine's axes of the piece back to those of the file.
    let back = Mat3::from_cols(y_up::point(Vec3::X), y_up::point(Vec3::Y), y_up::point(Vec3::Z)).transpose();
    for i in 0..count {
        let at = Vec3::from_array(places.translation[i]);
        let turn = Mat3::from_cols(places.axes[0][i].into(), places.axes[1][i].into(), places.axes[2][i].into()) * back;
        let lean = places.lean.as_ref().map_or(Vec3::ZERO, |lean| lean[i].into());
        let tone = places.colors.as_ref().map_or([1.0; 4], |colors| colors[i]);
        let base = mesh.positions.len() as u32;
        for v in 0..vertices {
            mesh.positions.push((at + turn * Vec3::from_array(piece.positions[v])).to_array());
            let normal = (turn * Vec3::from_array(piece.normals[v])).normalize_or(Vec3::Z);
            let lean = if normal.dot(lean) < 0.0 { -lean } else { lean };
            mesh.normals.push((normal + lean).normalize_or(normal).to_array());
            mesh.uvs.push(piece.uvs[v]);
            if !mesh.colors.is_empty() {
                let color = piece.colors.as_ref().map_or([1.0; 4], |colors| colors[v]);
                mesh.colors.push(std::array::from_fn(|k| color[k] * tone[k]));
            }
        }
        mesh.indices.extend(piece.indices.iter().map(|index| base + index));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// A leaf (one triangle) in its place and two more copies of it.
    fn sample() -> (Value, Vec<u8>) {
        let mut bin = Vec::new();
        let (mut views, mut accessors) = (Vec::new(), Vec::new());
        let mut add = |values: &[f32], kind: &str, size: usize| {
            views.push(json!({ "buffer": 0, "byteOffset": bin.len(), "byteLength": values.len() * 4 }));
            bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
            accessors.push(json!({ "bufferView": views.len() - 1, "componentType": 5126, "count": values.len() / size, "type": kind }));
            accessors.len() - 1
        };
        let position = add(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0], "VEC3", 3);
        let normal = add(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0], "VEC3", 3);
        let uv = add(&[0.0; 6], "VEC2", 2);
        let translation = add(&[10.0, 0.0, 0.0, 0.0, 5.0, 0.0], "VEC3", 3);
        // The first copy is as it is, the second a quarter turn around Y, twice as large.
        let x = add(&[1.0, 0.0, 0.0, 0.0, 0.0, -2.0], "VEC3", 3);
        let y = add(&[0.0, 1.0, 0.0, 0.0, 2.0, 0.0], "VEC3", 3);
        let z = add(&[0.0, 0.0, 1.0, 2.0, 0.0, 0.0], "VEC3", 3);
        let color = add(&[1.0, 1.0, 1.0, 1.0, 0.5, 1.0, 1.0, 0.25], "VEC4", 4);
        let at = bin.len();
        bin.extend([0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()));
        views.push(json!({ "buffer": 0, "byteOffset": at, "byteLength": 12 }));
        accessors.push(json!({ "bufferView": views.len() - 1, "componentType": 5125, "count": 3, "type": "SCALAR" }));
        let indices = accessors.len() - 1;
        let attributes = json!({ "POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv });
        let doc = json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": views,
            "accessors": accessors,
            "meshes": [{ "primitives": [{ "attributes": attributes, "indices": indices, "extensions": { "OXIDE_assembly": { "parts": [{
                "attributes": attributes, "indices": indices,
                "instances": { "TRANSLATION": translation, "X": x, "Y": y, "Z": z, "COLOR": color }
            }] } } }] }]
        });
        (doc, bin)
    }

    /// The copies land where glTF puts them, in the axes of the engine and with the
    /// triangles still on their side.
    #[test]
    fn copies_are_placed_in_the_axes_of_the_engine() {
        let (mut doc, bin) = sample();
        let bin = crate::axes::convert(&mut doc, Some(&bin), Default::default(), &|uri| bail!("{uri}")).unwrap();
        let mesh = crate::facet::source_mesh(&doc, vec![bin], 0, 0).unwrap();
        assert_eq!((mesh.positions.len(), mesh.indices.len(), mesh.colors.len()), (9, 9, 9));
        let near = |a: [f32; 3], b: Vec3| assert!(Vec3::from_array(a).distance(y_up::point(b)) < 1e-5, "{a:?} is not {b}");
        near(mesh.positions[4], Vec3::new(11.0, 0.0, 0.0));
        // Second copy: X goes to -Z twice as long, Y stays up.
        near(mesh.positions[7], Vec3::new(0.0, 5.0, -2.0));
        near(mesh.positions[8], Vec3::new(0.0, 9.0, 0.0));
        near(mesh.normals[6], Vec3::X);
        assert_eq!((mesh.colors[0], mesh.colors[6]), ([1.0; 4], [0.5, 1.0, 1.0, 0.25]));
        // Which way a triangle faces, compared with its normal.
        let facing = |triangle: &[u32]| {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from_array(mesh.positions[triangle[k] as usize]));
            (b - a).cross(c - a).dot(Vec3::from_array(mesh.normals[triangle[0] as usize])).signum()
        };
        let sides: Vec<f32> = mesh.indices.chunks_exact(3).map(facing).collect();
        assert!(sides.iter().all(|side| *side == sides[0]), "a copy is inside out: {sides:?}");
    }
}
