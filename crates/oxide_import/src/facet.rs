//! Facet import step: from the primitives of a glTF to the `.facet` and
//! `.facet_pages` blobs (virtualized geometry, see `oxide_render::facet`).
//!
//! It is enabled per file with `[gltf] virtual_geometry = true` in the asset registry. Each
//! triangle primitive becomes a Facet mesh keyed `MeshN/PrimitiveM`,
//! the same label Bevy gives to the primitive loaded from the glTF.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_render::facet::core::{dag, encode, format::FacetFile, hierarchy};
use rayon::prelude::*;
use serde_json::Value;

/// Changes whenever the format or the builder changes: it invalidates the blobs.
pub const FACET_PIPELINE_VERSION: u32 = 37;

/// Numbers of a conversion.
#[derive(Clone, Debug, Default)]
pub struct FacetStats {
    pub primitives: usize,
    pub triangles: u64,
    pub clusters: usize,
    pub pages: usize,
    pub meta_bytes: u64,
    pub streaming_bytes: u64,
    pub time: Duration,
    /// Skipped primitives (not triangles, no positions...), with the reason.
    pub skipped: Vec<String>,
}

/// Conversion options (from the project and the asset registry).
#[derive(Clone, Copy, Debug)]
pub struct ConvertOptions {
    /// Position grid: step of `2^-precision` m.
    pub precision: i32,
    /// Primitives with `BLEND` materials are included too (the runtime
    /// draws them as an alpha mask).
    pub blend_as_mask: bool,
    /// `COLOR_0` ignored.
    pub ignore_vertex_colors: bool,
    /// Subdivision before the clusters (for Displacement): the longest edge,
    /// in metres; `None` keeps the triangles of the file.
    pub tessellation: Option<f32>,
    /// Triangle budget for the fallback mesh used by ray tracing, distance
    /// fields and GI cards; `None` uses the automatic 1/16 budget.
    pub fallback_triangles: Option<usize>,
}

/// At most this many triangles per primitive come out of the subdivision.
pub const MAX_TESSELLATED_TRIANGLES: usize = 8_000_000;

impl ConvertOptions {
    pub fn new(precision: i32) -> Self {
        Self {
            precision,
            blend_as_mask: false,
            ignore_vertex_colors: false,
            tessellation: None,
            fallback_triangles: None,
        }
    }
}

/// Converts all the primitives of the document. `buffer(Some(uri))` returns
/// the bytes of an external buffer, `buffer(None)` the binary chunk of a GLB.
pub fn convert(
    doc: &Value,
    buffer: &dyn Fn(Option<&str>) -> anyhow::Result<Vec<u8>>,
    options: ConvertOptions,
) -> anyhow::Result<(FacetFile, FacetStats)> {
    let precision = options.precision;
    let start = Instant::now();
    let buffers: Vec<Vec<u8>> = doc["buffers"]
        .as_array()
        .map(|b| b.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|b| match b["uri"].as_str() {
            Some(uri) if !uri.starts_with("data:") => buffer(Some(uri)),
            Some(_) => bail!("buffers embedded in data URIs are not supported"),
            None => buffer(None),
        })
        .collect::<anyhow::Result<_>>()?;
    let reader = Accessors { doc, buffers: &buffers, options };

    let mut jobs = Vec::new();
    let mut stats = FacetStats::default();
    for (m, mesh) in doc["meshes"].as_array().map(|a| a.as_slice()).unwrap_or_default().iter().enumerate() {
        for (p, primitive) in mesh["primitives"].as_array().map(|a| a.as_slice()).unwrap_or_default().iter().enumerate() {
            let name = format!("Mesh{m}/Primitive{p}");
            match reader.primitive(primitive) {
                Ok(source) => jobs.push((name, source)),
                Err(e) => stats.skipped.push(format!("{name}: {e:#}")),
            }
        }
    }

    // Primitives are converted in parallel; each one also uses rayon inside.
    let mut encoded: Vec<encode::Encoded> = jobs
        .par_iter_mut()
        .map(|(name, source)| {
            let dag = dag::build(source);
            let hierarchy = hierarchy::build(&dag);
            let precision = encode::effective_precision(source, precision);
            encode::encode_with_fallback(name, source, &dag, &hierarchy, precision, options.fallback_triangles)
        })
        .collect();

    let mut file = FacetFile::default();
    for (e, (_, source)) in encoded.iter_mut().zip(&jobs) {
        e.relocate(file.streaming.len() as u64);
        file.streaming.extend_from_slice(&e.streaming);
        stats.primitives += 1;
        stats.triangles += source.triangle_count() as u64;
        stats.clusters += e.locations.len();
        stats.pages += e.mesh.pages.len();
    }
    file.meshes = encoded.into_iter().map(|e| e.mesh).collect();
    stats.streaming_bytes = file.streaming.len() as u64;
    stats.time = start.elapsed();
    Ok((file, stats))
}

/// The mesh Facet builds a primitive from.
#[cfg(test)]
pub(crate) fn source_mesh(doc: &Value, buffers: Vec<Vec<u8>>, mesh: usize, primitive: usize) -> anyhow::Result<dag::SourceMesh> {
    Accessors { doc, buffers: &buffers, options: ConvertOptions::new(14) }.primitive(&doc["meshes"][mesh]["primitives"][primitive])
}

/// Reading of glTF accessors (only what Facet needs).
struct Accessors<'a> {
    doc: &'a Value,
    buffers: &'a [Vec<u8>],
    options: ConvertOptions,
}

const FLOAT: u64 = 5126;
const UNSIGNED_INT: u64 = 5125;
const UNSIGNED_SHORT: u64 = 5123;
const UNSIGNED_BYTE: u64 = 5121;

impl Accessors<'_> {
    fn primitive(&self, primitive: &Value) -> anyhow::Result<dag::SourceMesh> {
        let mode = primitive["mode"].as_u64().unwrap_or(4);
        if mode != 4 {
            bail!("mode {mode} is not triangles");
        }
        // Clusters do not move: a face that changes expression stays a mesh.
        if primitive["targets"].as_array().is_some_and(|targets| !targets.is_empty()) {
            bail!("it has morph targets");
        }
        // Facet draws opaque and alpha-masked materials (the raster discards the
        // pixels below the threshold); transparency stays a normal mesh.
        if let Some(material) = primitive["material"].as_u64() {
            let alpha = self.doc["materials"][material as usize]["alphaMode"].as_str().unwrap_or("OPAQUE");
            if alpha == "BLEND" && !self.options.blend_as_mask {
                bail!("transparent material (alphaMode BLEND; see `alpha_blend_as_mask`)");
            }
        }
        let attributes = &primitive["attributes"];
        // Per-vertex colors: only if they are not all white (then they are not needed).
        let colors: Vec<[f32; 4]> = match attributes["COLOR_0"].as_u64().filter(|_| !self.options.ignore_vertex_colors) {
            Some(color) if self.doc["accessors"][color as usize]["type"].as_str() == Some("VEC3") => {
                self.floats::<3>(color as usize)?.into_iter().map(|[r, g, b]| [r, g, b, 1.0]).collect()
            }
            Some(color) => self.floats::<4>(color as usize)?,
            None => Vec::new(),
        };
        let colors = if colors.iter().all(|c| c.iter().all(|&v| v >= 0.999)) { Vec::new() } else { colors };
        let position = attributes["POSITION"].as_u64().context("no POSITION")?;
        let positions: Vec<[f32; 3]> = self.floats::<3>(position as usize)?;
        let normals = match attributes["NORMAL"].as_u64() {
            Some(a) => self.floats::<3>(a as usize)?,
            None => Vec::new(),
        };
        let uvs = match attributes["TEXCOORD_0"].as_u64() {
            Some(a) => self.floats::<2>(a as usize)?,
            None => Vec::new(),
        };
        let indices = match primitive["indices"].as_u64() {
            Some(a) => self.indices(a as usize)?,
            None => (0..positions.len() as u32).collect(),
        };
        // Leaves, needles and blades are seen from both sides; what has a body is not.
        let solid = !primitive["material"].as_u64().is_some_and(|material| self.doc["materials"][material as usize]["doubleSided"].as_bool().unwrap_or(false));
        let mut mesh = dag::SourceMesh { positions, normals, uvs, colors, indices, detail_floor: 0.0, solid };
        if let Some(parts) = primitive.pointer(crate::assembly::PARTS).and_then(Value::as_array) {
            for part in parts {
                self.place(part, &mut mesh).context("assembly")?;
            }
        }
        // Degenerate triangles (two equal indices): they cover nothing and
        // would confuse adjacency and simplification.
        let mut kept = Vec::with_capacity(mesh.indices.len());
        for t in mesh.indices.chunks_exact(3) {
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                kept.extend_from_slice(t);
            }
        }
        mesh.indices = kept;
        mesh.validate()?;
        // Without normals (bought foliage): smooth, area-weighted. Bevy would
        // make them flat by duplicating the vertices, but every edge would become a
        // seam and the DAG simplification would get stuck.
        if mesh.normals.is_empty() {
            mesh.normals = dag::smooth_normals(&mesh.positions, &mesh.indices);
        }
        // Dense enough for Displacement: the long edges are cut in half until
        // they are short (the mesh stays closed).
        // The model's Tessellation, else the one Blender's displacement asks for.
        let from_material = || primitive["material"].as_u64().and_then(|m| crate::displacement::tessellation_edge(self.doc, m as usize));
        if let Some(edge) = self.options.tessellation.filter(|edge| *edge > 0.0).or_else(from_material) {
            oxide_render::facet::core::tessellate::tessellate_source(&mut mesh, edge, MAX_TESSELLATED_TRIANGLES);
        }
        Ok(mesh)
    }

    /// Adds every copy of a part of an assembly to `mesh` (see [`crate::assembly`]).
    fn place(&self, part: &Value, mesh: &mut dag::SourceMesh) -> anyhow::Result<()> {
        let accessor = |owner: &Value, name: &str| owner[name].as_u64().map(|a| a as usize).with_context(|| format!("no {name}"));
        let (attributes, instances) = (&part["attributes"], &part["instances"]);
        let optional = |owner: &Value, name: &str| owner[name].as_u64().map(|a| self.floats::<4>(a as usize)).transpose();
        let piece = crate::assembly::Piece {
            positions: self.floats(accessor(attributes, "POSITION")?)?,
            normals: self.floats(accessor(attributes, "NORMAL")?)?,
            uvs: self.floats(accessor(attributes, "TEXCOORD_0")?)?,
            colors: optional(attributes, "COLOR_0")?,
            indices: self.indices(accessor(part, "indices")?)?,
        };
        let places = crate::assembly::Places {
            translation: self.floats(accessor(instances, "TRANSLATION")?)?,
            axes: [self.floats(accessor(instances, "X")?)?, self.floats(accessor(instances, "Y")?)?, self.floats(accessor(instances, "Z")?)?],
            lean: instances["LEAN"].as_u64().map(|a| self.floats(a as usize)).transpose()?,
            colors: optional(instances, "COLOR")?,
        };
        crate::assembly::place(&piece, &places, mesh)
    }

    /// Bytes of an accessor: (data, stride, count, component type, normalized).
    fn raw(&self, accessor: usize, components: usize) -> anyhow::Result<(&[u8], usize, usize, u64, bool)> {
        let a = &self.doc["accessors"][accessor];
        if !a["sparse"].is_null() {
            bail!("sparse accessors are not supported");
        }
        let count = a["count"].as_u64().context("accessor without count")? as usize;
        let component = a["componentType"].as_u64().context("accessor without componentType")?;
        let normalized = a["normalized"].as_bool().unwrap_or(false);
        let view = &self.doc["bufferViews"][a["bufferView"].as_u64().context("accessor without bufferView")? as usize];
        let buffer = self.buffers.get(view["buffer"].as_u64().unwrap_or(0) as usize).context("missing buffer")?;
        let size = match component {
            FLOAT | UNSIGNED_INT => 4,
            UNSIGNED_SHORT => 2,
            UNSIGNED_BYTE => 1,
            other => bail!("componentType {other} is not supported"),
        };
        let element = size * components;
        let stride = view["byteStride"].as_u64().map(|s| s as usize).unwrap_or(element);
        let start = view["byteOffset"].as_u64().unwrap_or(0) as usize + a["byteOffset"].as_u64().unwrap_or(0) as usize;
        let end = if count == 0 { start } else { start + stride * (count - 1) + element };
        let data = buffer.get(start..end).context("accessor past the end of the buffer")?;
        Ok((data, stride, count, component, normalized))
    }

    fn floats<const N: usize>(&self, accessor: usize) -> anyhow::Result<Vec<[f32; N]>> {
        let (data, stride, count, component, normalized) = self.raw(accessor, N)?;
        let read = |at: usize| -> f32 {
            match component {
                FLOAT => f32::from_le_bytes(data[at..at + 4].try_into().unwrap()),
                UNSIGNED_SHORT => {
                    let v = u16::from_le_bytes(data[at..at + 2].try_into().unwrap()) as f32;
                    if normalized { v / 65535.0 } else { v }
                }
                UNSIGNED_BYTE => {
                    let v = data[at] as f32;
                    if normalized { v / 255.0 } else { v }
                }
                _ => f32::NAN,
            }
        };
        let size = match component {
            FLOAT => 4,
            UNSIGNED_SHORT => 2,
            UNSIGNED_BYTE => 1,
            other => bail!("componentType {other} is not supported for attributes"),
        };
        Ok((0..count).map(|i| std::array::from_fn(|k| read(i * stride + k * size))).collect())
    }

    fn indices(&self, accessor: usize) -> anyhow::Result<Vec<u32>> {
        let (data, stride, count, component, _) = self.raw(accessor, 1)?;
        (0..count)
            .map(|i| {
                let at = i * stride;
                Ok(match component {
                    UNSIGNED_INT => u32::from_le_bytes(data[at..at + 4].try_into().unwrap()),
                    UNSIGNED_SHORT => u16::from_le_bytes(data[at..at + 2].try_into().unwrap()) as u32,
                    UNSIGNED_BYTE => data[at] as u32,
                    other => bail!("componentType {other} is not supported for indices"),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::facet::core::{glam, testmesh};

    /// A minimal glTF with the test sphere in an external buffer.
    fn sample() -> (Value, Vec<u8>) {
        let mesh = testmesh::cube_sphere(16, glam::Vec3::ZERO, 1.0, 0.05);
        let mut bin = Vec::new();
        for p in &mesh.positions {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let normals_at = bin.len();
        for n in &mesh.normals {
            for v in n {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let uvs_at = bin.len();
        for t in &mesh.uvs {
            for v in t {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let indices_at = bin.len();
        for i in &mesh.indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let n = mesh.positions.len();
        let doc = serde_json::json!({
            "asset": {"version": "2.0"},
            "buffers": [{"uri": "sphere.bin", "byteLength": bin.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": normals_at},
                {"buffer": 0, "byteOffset": normals_at, "byteLength": uvs_at - normals_at},
                {"buffer": 0, "byteOffset": uvs_at, "byteLength": indices_at - uvs_at},
                {"buffer": 0, "byteOffset": indices_at, "byteLength": bin.len() - indices_at}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": FLOAT, "count": n, "type": "VEC3"},
                {"bufferView": 1, "componentType": FLOAT, "count": n, "type": "VEC3"},
                {"bufferView": 2, "componentType": FLOAT, "count": n, "type": "VEC2"},
                {"bufferView": 3, "componentType": UNSIGNED_INT, "count": mesh.indices.len(), "type": "SCALAR"}
            ],
            "meshes": [{"primitives": [
                {"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3},
                {"attributes": {"POSITION": 0}, "mode": 1}
            ]}]
        });
        (doc, bin)
    }

    #[test]
    fn converts_a_gltf() {
        let (doc, bin) = sample();
        let (file, stats) = convert(&doc, &|uri| {
            assert_eq!(uri, Some("sphere.bin"));
            Ok(bin.clone())
        }, ConvertOptions::new(14))
        .unwrap();
        assert_eq!(file.meshes.len(), 1);
        assert_eq!(file.meshes[0].name, "Mesh0/Primitive0");
        assert_eq!(stats.triangles, 6 * 16 * 16 * 2);

        // The same document as a GLB: the buffer without a URI is the binary chunk.
        let mut glb = doc.clone();
        glb["buffers"][0].as_object_mut().unwrap().remove("uri");
        let (file, _) = convert(&glb, &|uri| {
            assert_eq!(uri, None);
            Ok(bin.clone())
        }, ConvertOptions::new(14))
        .unwrap();
        assert_eq!(file.meshes.len(), 1);
        assert_eq!(stats.skipped.len(), 1, "the line primitive must be skipped");
        let bytes = file.write_meta();
        let (meshes, streaming) = FacetFile::read_meta(&bytes).unwrap();
        assert_eq!(meshes, file.meshes);
        assert_eq!(streaming, file.streaming.len() as u64);

        // Custom fallback triangle budget is respected.
        let mut custom = ConvertOptions::new(14);
        custom.fallback_triangles = Some(1024);
        let (file_custom, _) = convert(&glb, &|_| Ok(bin.clone()), custom).unwrap();
        let default_tris = file.meshes[0].fallback.triangle_count();
        let custom_tris = file_custom.meshes[0].fallback.triangle_count();
        assert!(custom_tris <= 1024, "custom fallback {custom_tris} > 1024");
        assert!(custom_tris > default_tris, "expected custom fallback ({custom_tris}) > default 1/16 ({default_tris})");
    }
}
