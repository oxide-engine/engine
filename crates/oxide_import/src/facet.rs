//! Passo di import di Facet: dalle primitive di un glTF ai blob `.facet` e
//! `.facet_pages` (geometria virtualizzata, vedi `oxide_render::facet`).
//!
//! Si attiva per file con `[gltf] virtual_geometry = true` nel registro degli asset. Ogni
//! primitiva triangolare diventa una mesh Facet con chiave `MeshN/PrimitiveM`,
//! la stessa etichetta che Bevy dà alla primitiva caricata dal glTF.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_render::facet::core::{dag, encode, format::FacetFile, hierarchy};
use rayon::prelude::*;
use serde_json::Value;

/// Cambia quando cambia il formato o il builder: invalida i blob.
pub const FACET_PIPELINE_VERSION: u32 = 6;

/// Numeri di una conversione.
#[derive(Clone, Debug, Default)]
pub struct FacetStats {
    pub primitives: usize,
    pub triangles: u64,
    pub clusters: usize,
    pub pages: usize,
    pub meta_bytes: u64,
    pub streaming_bytes: u64,
    pub time: Duration,
    /// Primitive saltate (non triangolari, senza posizioni...), con il motivo.
    pub skipped: Vec<String>,
}

/// Opzioni di conversione (dal progetto e dal registro degli asset).
#[derive(Clone, Copy, Debug)]
pub struct ConvertOptions {
    /// Griglia delle posizioni: passo `2^-precision` m.
    pub precision: i32,
    /// Le primitive con materiali `BLEND` entrano anche loro (il runtime le
    /// disegna come alpha mask).
    pub blend_as_mask: bool,
    /// `COLOR_0` ignorato.
    pub ignore_vertex_colors: bool,
}

impl ConvertOptions {
    pub fn new(precision: i32) -> Self {
        Self { precision, blend_as_mask: false, ignore_vertex_colors: false }
    }
}

/// Converte tutte le primitive del documento. `buffer(uri)` restituisce i
/// byte di un buffer esterno.
pub fn convert(
    doc: &Value,
    buffer: &dyn Fn(&str) -> anyhow::Result<Vec<u8>>,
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
            Some(uri) if !uri.starts_with("data:") => buffer(uri),
            Some(_) => bail!("buffers embedded in data URIs are not supported"),
            None => bail!("buffers without a URI (GLB) are not supported"),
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

    // Le primitive si convertono in parallelo; ognuna usa anche rayon dentro.
    let mut encoded: Vec<encode::Encoded> = jobs
        .par_iter()
        .map(|(name, source)| {
            let dag = dag::build(source);
            let hierarchy = hierarchy::build(&dag);
            let precision = encode::effective_precision(source, precision);
            encode::encode(name, source, &dag, &hierarchy, precision)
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

/// Lettura degli accessor glTF (solo ciò che serve a Facet).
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
        // Facet draws opaque and alpha-masked materials (the raster discards the
        // pixels below the threshold); transparency stays a normal mesh.
        if let Some(material) = primitive["material"].as_u64() {
            let alpha = self.doc["materials"][material as usize]["alphaMode"].as_str().unwrap_or("OPAQUE");
            if alpha == "BLEND" && !self.options.blend_as_mask {
                bail!("transparent material (alphaMode BLEND; see `alpha_blend_as_mask`)");
            }
        }
        let attributes = &primitive["attributes"];
        // Colori per vertice: solo se non sono tutti bianchi (allora non servono).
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
        let mut mesh = dag::SourceMesh { positions, normals, uvs, colors, indices };
        // Triangoli degeneri (due indici uguali): non coprono nulla e
        // confonderebbero adiacenze e semplificazione.
        let mut kept = Vec::with_capacity(mesh.indices.len());
        for t in mesh.indices.chunks_exact(3) {
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                kept.extend_from_slice(t);
            }
        }
        mesh.indices = kept;
        mesh.validate()?;
        // Senza normali (il fogliame di Fab): lisce, pesate per area. Bevy le
        // farebbe piatte duplicando i vertici, ma ogni lato diventerebbe una
        // cucitura e la semplificazione del DAG si bloccherebbe.
        if mesh.normals.is_empty() {
            mesh.normals = dag::smooth_normals(&mesh.positions, &mesh.indices);
        }
        Ok(mesh)
    }

    /// Byte di un accessor: (dati, stride, quanti, tipo di componente, normalizzato).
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

    /// Un glTF minimo con la sfera di prova in un buffer esterno.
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
    fn converte_un_gltf() {
        let (doc, bin) = sample();
        let (file, stats) = convert(&doc, &|uri| {
            assert_eq!(uri, "sphere.bin");
            Ok(bin.clone())
        }, ConvertOptions::new(14))
        .unwrap();
        assert_eq!(file.meshes.len(), 1);
        assert_eq!(file.meshes[0].name, "Mesh0/Primitive0");
        assert_eq!(stats.triangles, 6 * 16 * 16 * 2);
        assert_eq!(stats.skipped.len(), 1, "the line primitive must be skipped");
        let bytes = file.write_meta();
        let (meshes, streaming) = FacetFile::read_meta(&bytes).unwrap();
        assert_eq!(meshes, file.meshes);
        assert_eq!(streaming, file.streaming.len() as u64);
    }
}
