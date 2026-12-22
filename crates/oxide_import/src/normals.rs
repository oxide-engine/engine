//! Normals computed again from the triangles, for models whose own are wrong
//! or missing: smooth across edges flatter than an angle, hard across the
//! others, weighted by the area and by the angle of each corner.
//!
//! It works on a converted model (engine axes, indexed triangles). A vertex on
//! a hard edge becomes several, with every other attribute copied. The normals
//! of the morph targets are computed the same way, from the moved vertices.

use std::collections::HashMap;

use anyhow::{Context, bail};
use oxide_axes::glam::Vec3;
use serde_json::{Value, json};

use crate::axes::{Document, array, index};

/// Computes the normals of every triangle mesh. Tangents follow the normals:
/// the old ones go, and the game makes new ones where a normal map needs them.
pub(crate) fn compute(document: &mut Document, angle: f32) -> anyhow::Result<()> {
    let limit = angle.clamp(0.0, 180.0).to_radians().cos() - 1e-4;
    for mesh in 0..array(&document.doc["meshes"]).len() {
        let mut parts = Vec::new();
        for primitive in array(&document.doc["meshes"][mesh]["primitives"]) {
            let positions = index(&primitive["attributes"]["POSITION"]);
            let triangles = primitive["mode"].as_u64().unwrap_or(4) == 4 && primitive.pointer(crate::assembly::PARTS).is_none();
            let (Some(positions), Some(indices), true) = (positions, index(&primitive["indices"]), triangles) else {
                parts.push(None);
                continue;
            };
            let targets: Vec<Option<usize>> = array(&primitive["targets"]).iter().map(|target| index(&target["POSITION"])).collect();
            let vectors = |accessor: usize| -> anyhow::Result<Vec<Vec3>> { Ok(document.read(accessor, 3)?.chunks_exact(3).map(Vec3::from_slice).collect()) };
            let positions = vectors(positions)?;
            let indices = document.read_indices(indices)?;
            if indices.iter().any(|index| *index as usize >= positions.len()) {
                bail!("a triangle out of range");
            }
            let morphs = targets.iter().map(|target| target.map(&vectors).transpose()).collect::<anyhow::Result<Vec<_>>>()?;
            parts.push(Some(Part { positions, indices, morphs }));
        }
        // The corners that share a place, across the materials of the mesh.
        let mut around: HashMap<[u32; 3], Vec<(usize, usize)>> = HashMap::new();
        for (at, part) in parts.iter().enumerate() {
            let Some(part) = part else { continue };
            for (corner, vertex) in part.indices.iter().enumerate() {
                around.entry(key(part.positions[*vertex as usize])).or_default().push((at, corner));
            }
        }
        for at in 0..parts.len() {
            let Some(part) = &parts[at] else { continue };
            // The new vertices: the old one and its normal.
            let mut known: HashMap<(u32, [i32; 3]), u32> = HashMap::new();
            let (mut from, mut normals, mut morphed) = (Vec::new(), Vec::new(), vec![Vec::new(); part.morphs.len()]);
            let mut indices = Vec::with_capacity(part.indices.len());
            for (corner, vertex) in part.indices.iter().enumerate() {
                let face = part.face(corner / 3, None);
                let near: Vec<(usize, usize)> = around[&key(part.positions[*vertex as usize])]
                    .iter()
                    .copied()
                    .filter(|(other, corner)| {
                        let other = parts[*other].as_ref().unwrap().face(corner / 3, None);
                        face.normalize_or_zero().dot(other.normalize_or_zero()) >= limit
                    })
                    .collect();
                let sum = |morph: Option<usize>| -> Vec3 {
                    let total: Vec3 = near.iter().map(|(other, corner)| parts[*other].as_ref().unwrap().weighted(*corner, morph)).sum();
                    total.try_normalize().or(part.face(corner / 3, morph).try_normalize()).unwrap_or(Vec3::Z)
                };
                let normal = sum(None);
                let rounded = (normal * 16384.0).round().as_ivec3().to_array();
                let new = *known.entry((*vertex, rounded)).or_insert_with(|| {
                    from.push(*vertex as usize);
                    normals.push(normal);
                    for (at, list) in morphed.iter_mut().enumerate() {
                        list.push(sum(Some(at)) - normal);
                    }
                    from.len() as u32 - 1
                });
                indices.push(new);
            }
            write(document, mesh, at, &from, &normals, &morphed, &indices)?;
        }
    }
    Ok(())
}

struct Part {
    positions: Vec<Vec3>,
    indices: Vec<u32>,
    morphs: Vec<Option<Vec<Vec3>>>,
}

impl Part {
    fn corner(&self, corner: usize, morph: Option<usize>) -> Vec3 {
        let vertex = self.indices[corner] as usize;
        let moved = morph.and_then(|morph| self.morphs[morph].as_ref()).and_then(|deltas| deltas.get(vertex)).copied().unwrap_or(Vec3::ZERO);
        self.positions[vertex] + moved
    }

    /// The normal of a triangle, as long as twice its area.
    fn face(&self, triangle: usize, morph: Option<usize>) -> Vec3 {
        let [a, b, c] = [0, 1, 2].map(|i| self.corner(triangle * 3 + i, morph));
        (b - a).cross(c - a)
    }

    /// What a corner gives to the normal of its place.
    fn weighted(&self, corner: usize, morph: Option<usize>) -> Vec3 {
        let triangle = corner / 3;
        let first = corner % 3;
        let here = self.corner(corner, morph);
        let (next, last) = (self.corner(triangle * 3 + (first + 1) % 3, morph), self.corner(triangle * 3 + (first + 2) % 3, morph));
        let angle = (next - here).angle_between(last - here);
        if angle.is_finite() { self.face(triangle, morph) * angle } else { Vec3::ZERO }
    }
}

fn key(p: Vec3) -> [u32; 3] {
    p.to_array().map(|v| (v + 0.0).to_bits())
}

/// Replaces a primitive with its new vertices.
fn write(document: &mut Document, mesh: usize, at: usize, from: &[usize], normals: &[Vec3], morphed: &[Vec<Vec3>], indices: &[u32]) -> anyhow::Result<()> {
    let mut primitive = document.doc["meshes"][mesh]["primitives"][at].take();
    let attributes = primitive["attributes"].as_object_mut().context("a primitive without attributes")?;
    attributes.remove("TANGENT");
    attributes.remove("NORMAL");
    for (name, accessor) in attributes.iter_mut() {
        let new = document.gather(index(accessor).context("an attribute without data")?, from, name == "POSITION")?;
        *accessor = json!(new);
    }
    let vectors = |document: &mut Document, values: &[Vec3]| {
        let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_array()).flat_map(f32::to_le_bytes).collect();
        document.add(json!({ "componentType": 5126, "count": values.len(), "type": "VEC3" }), &bytes)
    };
    primitive["attributes"]["NORMAL"] = json!(vectors(document, normals));
    if let Some(targets) = primitive.get_mut("targets").and_then(Value::as_array_mut) {
        for (target, normals) in targets.iter_mut().zip(morphed) {
            let target = target.as_object_mut().context("a morph target without attributes")?;
            target.remove("TANGENT");
            target.remove("NORMAL");
            for (name, accessor) in target.iter_mut() {
                let new = document.gather(index(accessor).context("a morph target without data")?, from, name == "POSITION")?;
                *accessor = json!(new);
            }
            target.insert("NORMAL".into(), json!(vectors(document, normals)));
        }
    }
    let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
    primitive["indices"] = json!(document.add(json!({ "componentType": 5125, "count": indices.len(), "type": "SCALAR" }), &bytes));
    document.doc["meshes"][mesh]["primitives"][at] = primitive;
    Ok(())
}

/// Drops the tangents of every mesh: the game makes them again.
pub(crate) fn drop_tangents(doc: &mut Value) {
    for mesh in doc.get_mut("meshes").and_then(Value::as_array_mut).into_iter().flatten() {
        for primitive in mesh.get_mut("primitives").and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(attributes) = primitive.get_mut("attributes").and_then(Value::as_object_mut) {
                attributes.remove("TANGENT");
            }
            for target in primitive.get_mut("targets").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(target) = target.as_object_mut() {
                    target.remove("TANGENT");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two squares that share an edge and fold by `angle` degrees, with a
    /// morph target that opens the fold flat.
    fn fold(angle: f32) -> (Value, Vec<u8>) {
        let (sin, cos) = angle.to_radians().sin_cos();
        let points = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [1.0 + cos, 0.0, sin], [1.0 + cos, 1.0, sin]];
        let deltas = [[0.0; 3], [0.0; 3], [0.0; 3], [0.0; 3], [1.0 - cos, 0.0, -sin], [1.0 - cos, 0.0, -sin]];
        let mut bin: Vec<u8> = points.iter().chain(&deltas).flatten().flat_map(|v| v.to_le_bytes()).collect();
        bin.extend([0u16, 1, 2, 0, 2, 3, 1, 4, 5, 1, 5, 2].iter().flat_map(|i| i.to_le_bytes()));
        bin.extend([1u8, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);
        let doc = json!({
            "asset": { "version": "2.0" },
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 3 }, "targets": [{ "POSITION": 1 }], "indices": 2 }] }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 6, "type": "VEC3" },
                { "bufferView": 0, "byteOffset": 72, "componentType": 5126, "count": 6, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 12, "type": "SCALAR" },
                { "bufferView": 2, "componentType": 5121, "normalized": true, "count": 6, "type": "VEC2" }
            ],
            "bufferViews": [{ "buffer": 0, "byteLength": 144 }, { "buffer": 0, "byteOffset": 144, "byteLength": 24 }, { "buffer": 0, "byteOffset": 168, "byteLength": 12 }],
            "buffers": [{ "byteLength": 180 }]
        });
        (doc, bin)
    }

    fn run(angle: f32) -> (Vec<Vec3>, Vec<Vec3>, Vec<f32>) {
        let (mut doc, bin) = fold(angle);
        let mut document = Document::open(&mut doc, &bin);
        compute(&mut document, 60.0).unwrap();
        let bin = document.pack().unwrap();
        gltf::Gltf::from_slice(&crate::axes::write_glb(&doc, &bin).unwrap()).unwrap();
        let primitive = doc["meshes"][0]["primitives"][0].clone();
        let document = Document::open(&mut doc, &bin);
        let vectors = |link: &Value| document.read(index(link).unwrap(), 3).unwrap().chunks_exact(3).map(Vec3::from_slice).collect::<Vec<_>>();
        (vectors(&primitive["attributes"]["NORMAL"]), vectors(&primitive["targets"][0]["NORMAL"]), document.read(index(&primitive["attributes"]["TEXCOORD_0"]).unwrap(), 2).unwrap())
    }

    #[test]
    fn flat_edges_are_smooth_and_sharp_ones_hard() {
        let (smooth, morphed, _) = run(40.0);
        assert_eq!(smooth.len(), 6, "no vertex is split");
        let edge = smooth.iter().filter(|n| n.angle_between(Vec3::Z).to_degrees() > 5.0 && n.angle_between(Vec3::Z).to_degrees() < 35.0).count();
        assert_eq!(edge, 2, "{smooth:?}");
        // The morph target flattens the fold: base and difference look up.
        for (normal, delta) in smooth.iter().zip(&morphed) {
            assert!((*normal + *delta).abs_diff_eq(Vec3::Z, 1e-4), "{normal} {delta}");
        }
        let (hard, _, uv) = run(90.0);
        assert_eq!(hard.len(), 8, "the two vertices of the edge are split");
        assert!(hard.iter().all(|n| n.abs_diff_eq(Vec3::Z, 1e-4) || n.abs_diff_eq(Vec3::NEG_X, 1e-4)), "{hard:?}");
        assert_eq!(uv.len(), 16, "the other attributes follow");
    }
}
