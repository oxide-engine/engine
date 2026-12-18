//! Displacement from a glTF: the `OXIDE_materials_displacement` extension.
//!
//! glTF has no displacement, so the Blender add-on (OxideEngine Link) writes
//! what Blender's Material Output › Displacement says on the material:
//!
//! ```json
//! "materials": [{
//!   "name": "Bricks",
//!   "pbrMetallicRoughness": { … },
//!   "extensions": { "OXIDE_materials_displacement": {
//!     "heightTexture": { "index": 3 },
//!     "scale": 0.04,
//!     "midlevel": 0.5,
//!     "method": "displacement",
//!     "tessellationEdge": 0.01
//!   } }
//! }]
//! ```
//!
//! - `heightTexture` (required): a glTF `textureInfo`, height in the red
//!   channel (a grayscale image), read linear. Its image must be a file next
//!   to the `.gltf` (not a GLB, not a `data:` URI): the material graph reads
//!   Content textures.
//! - `scale` (metres, default 0.1): Blender's Displacement node Scale, with the
//!   object's scale applied: how far a height of 1 moves the surface.
//! - `midlevel` (0..1, default 0.5): the height that stays on the mesh.
//! - `method`: `"displacement"` (default) or `"both"` move the vertices (the
//!   engine's normals then follow the displaced surface, so "both" is the
//!   same), `"bump"` only bends the normal (Normal From Height, strength =
//!   scale).
//! - `tessellationEdge` (metres of the mesh, default 0): the subdivision the
//!   engine adds for the vertices to move, where Blender had a Subdivision
//!   Surface modifier (the add-on exports the cage and writes its mean edge
//!   ÷ 2^levels). 0: the mesh is used as it is. With Virtual Geometry the
//!   primitives of that material are subdivided at import (unless the model
//!   has its own Tessellation setting).
//!
//! The import turns every material with the extension into a material graph
//! (`<gltf path>.<material index>.oxmat`, a processed file like the `.facet`
//! ones, not in `Content`): the glTF's PBR (base color, metallic-roughness,
//! normal, occlusion, emissive, alpha mode, double sided, unlit) plus the
//! displacement. The material's `extras.oxide_material` names it, and the game
//! gives it to the meshes of that slot unless the level chose another
//! material for the slot.

use oxide_project::gltf;
use oxide_render::material_graph::core::{BlendMode, MaterialGraph, NodeId, ShadingModel, Value as GraphValue};
use serde_json::Value;

/// The name of the extension.
pub const EXTENSION: &str = "OXIDE_materials_displacement";

/// The key of a material's `extras` that names the graph made for it.
pub const MATERIAL_EXTRA: &str = "oxide_material";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Displacement,
    Bump,
    Both,
}

/// What the extension says.
#[derive(Clone, Debug, PartialEq)]
pub struct Displacement {
    /// Index into the glTF's `textures`.
    pub texture: usize,
    pub scale: f32,
    pub midlevel: f32,
    pub method: Method,
    pub tessellation_edge: f32,
}

impl Displacement {
    /// The vertices move (not only the normal).
    pub fn moves_vertices(&self) -> bool {
        self.method != Method::Bump
    }

    /// Reads the extension of a material. `Ok(None)` without it.
    pub fn read(material: &Value) -> Result<Option<Self>, String> {
        let Some(ext) = material.get("extensions").and_then(|e| e.get(EXTENSION)) else { return Ok(None) };
        let texture = ext["heightTexture"]["index"].as_u64().ok_or("heightTexture.index is missing")? as usize;
        let number = |key: &str, default: f32| match ext.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(value) => value.as_f64().map(|v| v as f32).filter(|v| v.is_finite()).ok_or(format!("{key} is not a number")),
        };
        let method = match ext["method"].as_str().unwrap_or("displacement") {
            "displacement" => Method::Displacement,
            "bump" => Method::Bump,
            "both" => Method::Both,
            other => return Err(format!("unknown method \"{other}\" (displacement, bump, both)")),
        };
        Ok(Some(Self {
            texture,
            scale: number("scale", 0.1)?,
            midlevel: number("midlevel", 0.5)?.clamp(0.0, 1.0),
            method,
            tessellation_edge: number("tessellationEdge", 0.0)?.max(0.0),
        }))
    }
}

/// The subdivision a primitive with material `material` asks for (metres), if
/// its material moves the vertices.
pub fn tessellation_edge(doc: &Value, material: usize) -> Option<f32> {
    Displacement::read(&doc["materials"][material]).ok().flatten().filter(Displacement::moves_vertices).map(|d| d.tessellation_edge).filter(|edge| *edge > 0.0)
}

/// The logical path of the graph made for material `index` of `gltf_path`.
pub fn graph_path(gltf_path: &str, index: usize) -> String {
    format!("{gltf_path}.{index}.oxmat")
}

/// Makes the graphs of the materials with the extension and names them in
/// their `extras`. Returns the graphs (logical path, RON) and the warnings.
pub fn apply(doc: &mut Value, gltf_path: &str) -> (Vec<(String, String)>, Vec<String>) {
    let mut graphs = Vec::new();
    let mut warnings = Vec::new();
    let count = doc.get("materials").and_then(Value::as_array).map_or(0, Vec::len);
    for index in 0..count {
        let material = &doc["materials"][index];
        let name = material["name"].as_str().map_or_else(|| format!("material {index}"), str::to_owned);
        let displacement = match Displacement::read(material) {
            Ok(Some(displacement)) => displacement,
            Ok(None) => continue,
            Err(why) => {
                warnings.push(format!("{gltf_path}: {name}: {EXTENSION}: {why}"));
                continue;
            }
        };
        match material_graph(doc, index, gltf_path, &displacement, &mut |w| warnings.push(format!("{gltf_path}: {name}: {w}"))) {
            Ok(graph) => {
                let path = graph_path(gltf_path, index);
                let material = &mut doc["materials"][index];
                if !material.get("extras").is_some_and(Value::is_object) {
                    material["extras"] = serde_json::json!({});
                }
                material["extras"][MATERIAL_EXTRA] = Value::String(path.clone());
                graphs.push((path, graph.to_ron()));
            }
            Err(why) => warnings.push(format!("{gltf_path}: {name}: {EXTENSION}: {why}")),
        }
    }
    (graphs, warnings)
}

/// The Content path of the image of texture `texture`.
fn texture_path(doc: &Value, gltf_path: &str, texture: usize) -> Result<String, String> {
    let image = doc["textures"][texture]["source"].as_u64().ok_or(format!("texture {texture} has no image"))?;
    let uri = doc["images"][image as usize]["uri"].as_str().ok_or(format!("image {image} is inside the file: export the images next to the .gltf"))?;
    if uri.starts_with("data:") {
        return Err(format!("image {image} is a data: URI: export the images next to the .gltf"));
    }
    Ok(gltf::resolve_uri(gltf_path, uri))
}

/// A graph being built from a glTF material: places the nodes in columns.
struct Builder<'a> {
    doc: &'a Value,
    gltf_path: &'a str,
    graph: MaterialGraph,
    row: f32,
}

impl Builder<'_> {
    fn add(&mut self, kind: &str, column: f32) -> NodeId {
        self.row += 1.0;
        self.graph.add_node(kind, [-260.0 * column, 110.0 * self.row - 600.0])
    }

    fn constant(&mut self, value: f32) -> NodeId {
        let node = self.add("constant", 2.0);
        self.graph.set_prop(node, "value", GraphValue::Float(value));
        node
    }

    /// The node of a texture slot (`texture_sample` or `normal_map`), or the
    /// reason it is left out.
    fn texture(&mut self, kind: &str, info: &Value, warn: &mut dyn FnMut(String)) -> Option<NodeId> {
        let texture = info["index"].as_u64()? as usize;
        if info["texCoord"].as_u64().unwrap_or(0) != 0 {
            warn(format!("texture {texture} uses texCoord {}: read with UV0", info["texCoord"]));
        }
        if info.get("extensions").and_then(|e| e.get("KHR_texture_transform")).is_some() {
            warn(format!("texture {texture}: KHR_texture_transform is ignored"));
        }
        match texture_path(self.doc, self.gltf_path, texture) {
            Ok(path) => {
                let node = self.add(kind, 2.0);
                self.graph.set_prop(node, "texture", GraphValue::Texture(path));
                Some(node)
            }
            Err(why) => {
                warn(why);
                None
            }
        }
    }

    /// `a × b`, or `a` alone without `b`.
    fn times(&mut self, a: (NodeId, &str), b: Option<(NodeId, &str)>) -> (NodeId, String) {
        let Some(b) = b else { return (a.0, a.1.to_owned()) };
        let product = self.add("multiply", 1.0);
        self.graph.link(a.0, a.1, product, "a");
        self.graph.link(b.0, b.1, product, "b");
        (product, "out".to_owned())
    }
}

fn factor4(value: &Value, default: [f32; 4]) -> [f32; 4] {
    let mut out = default;
    if let Some(values) = value.as_array() {
        for (slot, v) in out.iter_mut().zip(values) {
            *slot = v.as_f64().unwrap_or(0.0) as f32;
        }
    }
    out
}

/// Builds the graph of a glTF material with its displacement.
fn material_graph(doc: &Value, index: usize, gltf_path: &str, displacement: &Displacement, warn: &mut dyn FnMut(String)) -> Result<MaterialGraph, String> {
    let material = &doc["materials"][index];
    let pbr = &material["pbrMetallicRoughness"];
    let height_path = texture_path(doc, gltf_path, displacement.texture)?;
    let mut b = Builder { doc, gltf_path, graph: MaterialGraph::new_material(), row: 0.0 };
    let out = b.graph.output_node().map(|n| n.id).ok_or("no Material Output")?;

    // Base color and alpha: factor × texture.
    let factor = b.add("color", 2.0);
    b.graph.set_prop(factor, "value", GraphValue::Color(factor4(&pbr["baseColorFactor"], [1.0; 4])));
    let texture = b.texture("texture_sample", &pbr["baseColorTexture"], warn);
    let color = b.times((factor, "rgb"), texture.map(|t| (t, "rgb")));
    let alpha = b.times((factor, "a"), texture.map(|t| (t, "a")));
    b.graph.link(color.0, &color.1, out, "base_color");

    // Metallic and roughness: factors × blue and green of their texture.
    let texture = b.texture("texture_sample", &pbr["metallicRoughnessTexture"], warn);
    for (pin, key, channel) in [("metallic", "metallicFactor", "b"), ("roughness", "roughnessFactor", "g")] {
        let constant = b.constant(pbr[key].as_f64().unwrap_or(1.0) as f32);
        let value = b.times((constant, "out"), texture.map(|t| (t, channel)));
        b.graph.link(value.0, &value.1, out, pin);
    }

    // Occlusion: red of its texture.
    if let Some(texture) = b.texture("texture_sample", &material["occlusionTexture"], warn) {
        b.graph.link(texture, "r", out, "ambient_occlusion");
    }

    // Emissive: factor (× KHR_materials_emissive_strength) × texture.
    let strength = material["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"].as_f64().unwrap_or(1.0) as f32;
    let [r, g, bl, _] = factor4(&material["emissiveFactor"], [0.0, 0.0, 0.0, 1.0]);
    if r > 0.0 || g > 0.0 || bl > 0.0 {
        let constant = b.add("color", 2.0);
        b.graph.set_prop(constant, "value", GraphValue::Color([r * strength, g * strength, bl * strength, 1.0]));
        let texture = b.texture("texture_sample", &material["emissiveTexture"], warn);
        let value = b.times((constant, "rgb"), texture.map(|t| (t, "rgb")));
        b.graph.link(value.0, &value.1, out, "emissive");
    }

    // Normal map, with the glTF's scale as strength.
    let normal_map = b.texture("normal_map", &material["normalTexture"], warn);
    if let (Some(map), Some(scale)) = (normal_map, material["normalTexture"]["scale"].as_f64()) {
        let strength = b.constant(scale as f32);
        b.graph.link(strength, "out", map, "strength");
    }

    // The height: Displacement, or a bump over the normal map.
    let height = b.add("texture_sample", 2.0);
    b.graph.set_prop(height, "texture", GraphValue::Texture(height_path));
    let normal = if displacement.moves_vertices() {
        b.graph.link(height, "r", out, "displacement");
        b.graph.settings.displacement_magnitude = displacement.scale;
        b.graph.settings.displacement_center = displacement.midlevel;
        b.graph.settings.tessellation_edge = displacement.tessellation_edge;
        normal_map
    } else {
        let bump = b.add("normal_from_height", 1.0);
        b.graph.link(height, "r", bump, "height");
        let strength = b.constant(displacement.scale);
        b.graph.link(strength, "out", bump, "strength");
        Some(match normal_map {
            Some(map) => {
                let blend = b.add("blend_normals", 0.5);
                b.graph.link(map, "normal", blend, "a");
                b.graph.link(bump, "normal", blend, "b");
                blend
            }
            None => bump,
        })
    };
    if let Some(normal) = normal {
        b.graph.link(normal, "normal", out, "normal");
    }

    // Alpha mode, faces, shading.
    let mut graph = b.graph;
    match material["alphaMode"].as_str().unwrap_or("OPAQUE") {
        "MASK" => {
            graph.settings.blend = BlendMode::Masked;
            graph.settings.opacity_mask_threshold = material["alphaCutoff"].as_f64().unwrap_or(0.5) as f32;
            graph.link(alpha.0, &alpha.1, out, "opacity_mask");
        }
        "BLEND" => {
            graph.settings.blend = BlendMode::Translucent;
            graph.link(alpha.0, &alpha.1, out, "opacity");
        }
        _ => {}
    }
    graph.settings.two_sided = material["doubleSided"].as_bool().unwrap_or(false);
    if material["extensions"].get("KHR_materials_unlit").is_some() {
        graph.settings.shading = ShadingModel::Unlit;
        graph.link(color.0, &color.1, out, "emissive");
    }
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_render::material_graph::core::{CompileOptions, NoFunctions};
    fn compile(graph: &MaterialGraph) -> oxide_render::material_graph::core::Compiled {
        oxide_render::material_graph::core::compile(graph, &NoFunctions, &CompileOptions::default()).expect("compiles")
    }
    use serde_json::json;

    fn doc(extension: Value) -> Value {
        json!({
            "asset": {"version": "2.0"},
            "images": [{"uri": "bricks_color.png"}, {"uri": "textures/bricks%20height.png"}, {"uri": "data:image/png;base64,AAAA"}, {"uri": "bricks_normal.png"}],
            "textures": [{"source": 0}, {"source": 1}, {"source": 2}, {"source": 3}],
            "materials": [
                {"name": "Plain", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}},
                {"name": "Bricks", "doubleSided": true, "extras": {"from_blender": 1},
                 "normalTexture": {"index": 3, "scale": 0.5},
                 "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.6, 0.5, 1.0], "baseColorTexture": {"index": 0}, "metallicFactor": 0.0, "roughnessFactor": 0.7},
                 "extensions": {EXTENSION: extension}}
            ]
        })
    }

    #[test]
    fn the_extension_becomes_a_material_with_displacement() {
        let mut doc = doc(json!({"heightTexture": {"index": 1}, "scale": 0.04, "midlevel": 0.25, "method": "both", "tessellationEdge": 0.01}));
        let (graphs, warnings) = apply(&mut doc, "models/wall/wall.gltf");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(graphs.len(), 1);
        let (path, ron) = &graphs[0];
        assert_eq!(path, "models/wall/wall.gltf.1.oxmat");
        // The material names its graph and keeps its own extras.
        assert_eq!(doc["materials"][1]["extras"][MATERIAL_EXTRA], "models/wall/wall.gltf.1.oxmat");
        assert_eq!(doc["materials"][1]["extras"]["from_blender"], 1);
        assert!(doc["materials"][0].get("extras").is_none());

        let graph = MaterialGraph::from_ron(ron).expect("valid graph");
        assert_eq!(graph.settings.displacement_magnitude, 0.04);
        assert_eq!(graph.settings.displacement_center, 0.25);
        assert_eq!(graph.settings.tessellation_edge, 0.01);
        assert!(graph.settings.two_sided);
        // The height is read from its Content path, linear (it reaches Displacement only).
        let usage = oxide_render::material_graph::core::usage::texture_usage(&graph);
        use oxide_render::material_graph::core::usage::TextureUse;
        assert_eq!(usage.paths.get("models/wall/textures/bricks height.png"), Some(&TextureUse::Data));
        assert_eq!(usage.paths.get("models/wall/bricks_color.png"), Some(&TextureUse::Color));
        assert_eq!(usage.paths.get("models/wall/bricks_normal.png"), Some(&TextureUse::Normal));
        let compiled = compile(&graph);
        assert!(compiled.uses_displacement);
        assert_eq!(tessellation_edge(&doc, 1), Some(0.01));
        assert_eq!(tessellation_edge(&doc, 0), None);
    }

    #[test]
    fn bump_only_bends_the_normal() {
        let mut doc = doc(json!({"heightTexture": {"index": 1}, "scale": 0.02, "method": "bump", "tessellationEdge": 0.01}));
        let (graphs, warnings) = apply(&mut doc, "wall.gltf");
        assert!(warnings.is_empty(), "{warnings:?}");
        let graph = MaterialGraph::from_ron(&graphs[0].1).expect("valid graph");
        let compiled = compile(&graph);
        assert!(!compiled.uses_displacement);
        assert!(graph.nodes.iter().any(|n| n.kind == "normal_from_height"));
        assert!(graph.nodes.iter().any(|n| n.kind == "blend_normals"));
        // Bump moves nothing: no subdivision.
        assert_eq!(tessellation_edge(&doc, 1), None);
    }

    #[test]
    fn what_cannot_be_read_is_a_warning() {
        for (extension, expected) in [
            (json!({"heightTexture": {"index": 2}}), "data: URI"),
            (json!({"scale": 0.1}), "heightTexture"),
            (json!({"heightTexture": {"index": 1}, "method": "sculpt"}), "unknown method"),
        ] {
            let mut doc = doc(extension);
            let (graphs, warnings) = apply(&mut doc, "wall.gltf");
            assert!(graphs.is_empty());
            assert!(warnings.iter().any(|w| w.contains(expected)), "{warnings:?}");
            assert!(doc["materials"][1].get("extras").and_then(|e| e.get(MATERIAL_EXTRA)).is_none());
        }
    }

    /// A `.gltf` as the Blender add-on writes it, imported for real: the graph
    /// is a processed file, the glTF names it, the height is linear and
    /// Facet subdivides the primitive.
    #[test]
    fn a_blender_gltf_imports_with_displacement() {
        use oxide_project::{AssetDatabase, GltfSettings, Manifest, Project, manifest::MANIFEST_FILE};
        let root = std::env::temp_dir().join(format!("oxide_displacement_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "Displacement").unwrap();
        let folder = project.content_dir().join("models/wall");
        std::fs::create_dir_all(&folder).unwrap();
        // A 2 m plane of two triangles, Y up.
        let positions: [[f32; 3]; 4] = [[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [1.0, 0.0, 1.0], [-1.0, 0.0, 1.0]];
        let normals = [[0.0f32, 1.0, 0.0]; 4];
        let uvs: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let indices: [u16; 6] = [0, 2, 1, 0, 3, 2];
        let mut bin = Vec::new();
        for v in positions.iter().chain(&normals).flatten().chain(uvs.iter().flatten()) {
            bin.extend_from_slice(&v.to_le_bytes());
        }
        for i in indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        std::fs::write(folder.join("wall.bin"), &bin).unwrap();
        for (name, value) in [("wall_color.png", 180u8), ("wall_height.png", 128u8)] {
            image::GrayImage::from_pixel(8, 8, image::Luma([value])).save(folder.join(name)).unwrap();
        }
        let gltf = json!({
            "asset": {"version": "2.0"},
            "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"name": "Wall", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
            "buffers": [{"uri": "wall.bin", "byteLength": bin.len()}],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 48},
                {"buffer": 0, "byteOffset": 48, "byteLength": 48},
                {"buffer": 0, "byteOffset": 96, "byteLength": 32},
                {"buffer": 0, "byteOffset": 128, "byteLength": 12}
            ],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1.0, 0.0, -1.0], "max": [1.0, 0.0, 1.0]},
                {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}
            ],
            "images": [{"uri": "wall_color.png"}, {"uri": "wall_height.png"}],
            "textures": [{"source": 0}, {"source": 1}],
            "materials": [{"name": "Wall", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
                "extensions": {EXTENSION: {"heightTexture": {"index": 1}, "scale": 0.05, "midlevel": 0.5, "method": "displacement", "tessellationEdge": 0.25}}}],
            "extensionsUsed": [EXTENSION]
        });
        std::fs::write(folder.join("wall.gltf"), serde_json::to_vec_pretty(&gltf).unwrap()).unwrap();

        let (mut db, _) = AssetDatabase::scan(&project).unwrap();
        let guid = db.by_path("models/wall/wall.gltf").expect("the glTF is an asset").guid;
        db.assets.get_mut(&guid).unwrap().gltf = Some(GltfSettings { virtual_geometry: Some(true), ..Default::default() });
        db.save(&project).unwrap();
        let options = crate::import::ImportOptions { quality: crate::import::Quality::UltraFast, force: false };
        let report = crate::import::import(&project, &db, &options).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let manifest = Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap();
        let read = |path: &str| std::fs::read(project.imported_dir().join(&manifest.get(path).unwrap_or_else(|| panic!("{path} imported")).blob)).unwrap();

        // The graph: a processed file with the displacement on.
        let graph = MaterialGraph::from_ron(std::str::from_utf8(&read("models/wall/wall.gltf.0.oxmat")).unwrap()).expect("valid graph");
        assert!(compile(&graph).uses_displacement);
        assert_eq!(graph.settings.displacement_magnitude, 0.05);
        assert_eq!(graph.settings.tessellation_edge, 0.25);
        // The converted glTF names it, and its images are KTX2.
        let converted: Value = serde_json::from_slice(&read("models/wall/wall.gltf")).unwrap();
        assert_eq!(converted["materials"][0]["extras"][MATERIAL_EXTRA], "models/wall/wall.gltf.0.oxmat");
        assert!(manifest.get("models/wall/wall_height.ktx2").is_some());
        // The height is imported as data, not a color.
        let roles = gltf::image_roles(&gltf);
        assert_eq!(roles.get(&1), Some(&oxide_project::TextureRole::Linear), "{roles:?}");
        // Facet subdivided the two triangles: 2 m at 25 cm.
        assert!(report.facet_triangles >= 64, "{} triangles", report.facet_triangles);
        std::fs::remove_dir_all(&root).ok();
    }
}
