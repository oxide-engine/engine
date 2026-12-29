//! Minimal reading of the glTF JSON: only what the database needs (dependencies)
//! and the import (role of every image). No geometry here.

use std::collections::BTreeMap;

use anyhow::{Context, bail};
use serde_json::Value;

use crate::TextureRole;

/// The JSON document of a `.gltf` or a `.glb`.
pub fn parse_document(bytes: &[u8]) -> anyhow::Result<Value> {
    let json = if bytes.starts_with(b"glTF") {
        glb_json_chunk(bytes)?
    } else {
        bytes
    };
    serde_json::from_slice(json).context("invalid glTF JSON")
}

fn glb_json_chunk(bytes: &[u8]) -> anyhow::Result<&[u8]> {
    // 12-byte header, then the first chunk must be JSON.
    let u32_at = |offset: usize| -> anyhow::Result<u32> {
        let raw = bytes.get(offset..offset + 4).context("truncated GLB")?;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()))
    };
    let len = u32_at(12)? as usize;
    if u32_at(16)? != 0x4E4F_534A {
        bail!("the first GLB chunk is not JSON");
    }
    bytes.get(20..20 + len).context("truncated GLB")
}

/// External reference of a glTF, as written in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalRef {
    Buffer { index: usize, uri: String },
    Image { index: usize, uri: String },
}

impl ExternalRef {
    pub fn uri(&self) -> &str {
        match self {
            Self::Buffer { uri, .. } | Self::Image { uri, .. } => uri,
        }
    }
}

/// External buffers and images (`data:` URIs are embedded and do not count).
pub fn external_refs(doc: &Value) -> Vec<ExternalRef> {
    let mut refs = Vec::new();
    let uris = |key: &str| -> Vec<(usize, String)> {
        doc[key]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, item)| Some((i, item["uri"].as_str()?.to_owned())))
                    .filter(|(_, uri)| !uri.starts_with("data:"))
                    .collect()
            })
            .unwrap_or_default()
    };
    for (index, uri) in uris("buffers") {
        refs.push(ExternalRef::Buffer { index, uri });
    }
    for (index, uri) in uris("images") {
        refs.push(ExternalRef::Image { index, uri });
    }
    refs
}

/// Resolves a relative URI against the glTF's path (both relative to `Content`).
pub fn resolve_uri(gltf_path: &str, uri: &str) -> String {
    let decoded = percent_decode(uri);
    let dir = gltf_path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let mut parts: Vec<&str> = if dir.is_empty() { Vec::new() } else { dir.split('/').collect() };
    for part in decoded.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// An animation inside a glTF (for the database: the Content Browser and
/// the Asset Editor list the clips without opening the file).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnimationInfo {
    /// Name in the file, or `Animation<index>` if it has none.
    pub name: String,
    /// Seconds (the maximum time of its samplers).
    pub duration: f32,
    /// Animated channels (node × property).
    pub channels: u32,
}

/// The animations of the document, in order.
pub fn animations(doc: &Value) -> Vec<AnimationInfo> {
    let accessors = doc["accessors"].as_array();
    doc["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, anim)| {
            let duration = anim["samplers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let input = s["input"].as_u64()? as usize;
                    accessors?.get(input)?["max"].as_array()?.first()?.as_f64()
                })
                .fold(0.0f64, f64::max);
            AnimationInfo {
                name: anim["name"].as_str().map_or_else(|| format!("Animation{i}"), str::to_owned),
                duration: duration as f32,
                channels: anim["channels"].as_array().map_or(0, |c| c.len() as u32),
            }
        })
        .collect()
}

/// Number of bones of the first skin (0 if the model cannot be animated).
pub fn joint_count(doc: &Value) -> u32 {
    doc["skins"].as_array().and_then(|s| s.first()).and_then(|s| s["joints"].as_array()).map_or(0, |j| j.len() as u32)
}

/// The box around the first scene of a model, in the axes of the file: the corner with the
/// smallest coordinates and the opposite one. `None` when it has no meshes.
pub fn bounds(doc: &Value) -> Option<([f32; 3], [f32; 3])> {
    let mut low = [f32::INFINITY; 3];
    let mut high = [f32::NEG_INFINITY; 3];
    each_placed_mesh(doc, |mesh, place| {
        for primitive in doc["meshes"][mesh]["primitives"].as_array().into_iter().flatten() {
            let Some(accessor) = primitive["attributes"]["POSITION"].as_u64().map(|index| &doc["accessors"][index as usize]) else { continue };
            let (Some(min), Some(max)) = (numbers::<3>(&accessor["min"]), numbers::<3>(&accessor["max"])) else { continue };
            for corner in 0..8 {
                let point: [f32; 3] = std::array::from_fn(|axis| if corner >> axis & 1 == 0 { min[axis] } else { max[axis] });
                for axis in 0..3 {
                    let at = (0..3).map(|i| place[i][axis] * point[i]).sum::<f32>() + place[3][axis];
                    low[axis] = low[axis].min(at);
                    high[axis] = high[axis].max(at);
                }
            }
        }
    });
    (low[0] <= high[0]).then_some((low, high))
}

/// The largest scale that every mesh of the scene has in it, for a model of scale one. 0 for a
/// mesh that is not in the scene.
pub fn mesh_scales(doc: &Value) -> Vec<f32> {
    let mut scales = vec![0.0f32; doc["meshes"].as_array().map_or(0, Vec::len)];
    each_placed_mesh(doc, |mesh, place| {
        let sides = place[..3].iter().map(|axis| axis[..3].iter().map(|x| x * x).sum::<f32>().sqrt());
        if let Some(scale) = scales.get_mut(mesh) {
            *scale = sides.fold(*scale, f32::max);
        }
    });
    scales
}

type Matrix = [[f32; 4]; 4];

fn numbers<const N: usize>(value: &Value) -> Option<[f32; N]> {
    let list = value.as_array()?;
    let mut out = [0.0; N];
    for (out, value) in out.iter_mut().zip(list) {
        *out = value.as_f64()? as f32;
    }
    (list.len() == N).then_some(out)
}

/// Every mesh of the scene, as many times as it is in it, and where.
fn each_placed_mesh(doc: &Value, mut visit: impl FnMut(usize, &Matrix)) {
    fn times(a: &Matrix, b: &Matrix) -> Matrix {
        std::array::from_fn(|column| std::array::from_fn(|row| (0..4).map(|i| a[i][row] * b[column][i]).sum()))
    }
    fn matrix(node: &Value) -> Matrix {
        if let Some(m) = numbers::<16>(&node["matrix"]) {
            return std::array::from_fn(|column| std::array::from_fn(|row| m[column * 4 + row]));
        }
        let [tx, ty, tz] = numbers(&node["translation"]).unwrap_or([0.0; 3]);
        let [x, y, z, w] = numbers(&node["rotation"]).unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let [sx, sy, sz] = numbers(&node["scale"]).unwrap_or([1.0; 3]);
        [
            [(1.0 - 2.0 * (y * y + z * z)) * sx, 2.0 * (x * y + z * w) * sx, 2.0 * (x * z - y * w) * sx, 0.0],
            [2.0 * (x * y - z * w) * sy, (1.0 - 2.0 * (x * x + z * z)) * sy, 2.0 * (y * z + x * w) * sy, 0.0],
            [2.0 * (x * z + y * w) * sz, 2.0 * (y * z - x * w) * sz, (1.0 - 2.0 * (x * x + y * y)) * sz, 0.0],
            [tx, ty, tz, 1.0],
        ]
    }
    let scene = doc["scene"].as_u64().unwrap_or(0) as usize;
    let identity: Matrix = std::array::from_fn(|column| std::array::from_fn(|row| f32::from(u8::from(column == row))));
    let children = |node: &Value| -> Vec<usize> { node.as_array().into_iter().flatten().filter_map(|index| Some(index.as_u64()? as usize)).collect() };
    let mut stack: Vec<(usize, Matrix, u32)> = children(&doc["scenes"][scene]["nodes"]).into_iter().map(|node| (node, identity, 0)).collect();
    while let Some((index, above, depth)) = stack.pop() {
        let node = &doc["nodes"][index];
        let place = times(&above, &matrix(node));
        if let Some(mesh) = node["mesh"].as_u64() {
            visit(mesh as usize, &place);
        }
        // A file whose nodes hang from each other in a circle does not hang us.
        if depth < 256 {
            stack.extend(children(&node["children"]).into_iter().map(|child| (child, place, depth + 1)));
        }
    }
}

/// Role of every image, from the materials that use it.
///
/// When an image serves several roles the most demanding one wins: a normal map
/// also used as a colour stays a normal map, a colour with alpha keeps its alpha.
/// Textures of material extensions (clearcoat, sheen, specular, transmission…)
/// count too: a normal map by name, a colour when the name says so, data otherwise.
pub fn image_roles(doc: &Value) -> BTreeMap<usize, TextureRole> {
    let mut roles = BTreeMap::new();
    let textures = doc["textures"].as_array().cloned().unwrap_or_default();
    let mut materials = doc["materials"].as_array().cloned().unwrap_or_default();
    for material in &mut materials {
        let blends = matches!(material["alphaMode"].as_str(), Some("MASK" | "BLEND"));
        visit_texture_infos(material, &mut |slot, info| {
            let role = slot_role(slot, blends);
            let Some(texture) = info["index"].as_u64().and_then(|t| textures.get(t as usize)) else { return };
            for image in texture_images(texture) {
                let entry = roles.entry(image).or_insert(role);
                *entry = stronger(*entry, role);
            }
        });
    }
    roles
}

/// Removes the textures no material uses, then the images no remaining texture
/// uses, and renumbers the references. Loaders read every texture of a glTF, so
/// an image the import did not convert (a height map nobody samples, say) would
/// otherwise be looked for at load time. Returns how many images were removed.
pub fn prune_unused_textures(doc: &mut Value) -> usize {
    let texture_count = doc["textures"].as_array().map_or(0, Vec::len);
    let image_count = doc["images"].as_array().map_or(0, Vec::len);
    if texture_count == 0 && image_count == 0 {
        return 0;
    }

    // Textures: the ones a material points at, in their order.
    let mut used_textures = vec![false; texture_count];
    if let Some(materials) = doc.get_mut("materials").and_then(Value::as_array_mut) {
        for material in materials.iter_mut() {
            visit_texture_infos(material, &mut |_, info| {
                if let Some(t) = info["index"].as_u64().map(|t| t as usize).filter(|t| *t < texture_count) {
                    used_textures[t] = true;
                }
            });
        }
    }
    let texture_map = renumber(&used_textures);
    if let Some(materials) = doc.get_mut("materials").and_then(Value::as_array_mut) {
        for material in materials.iter_mut() {
            visit_texture_infos(material, &mut |_, info| {
                if let Some(new) = info["index"].as_u64().and_then(|t| texture_map.get(t as usize).copied().flatten()) {
                    info["index"] = Value::from(new);
                }
            });
        }
    }
    if let Some(textures) = doc.get_mut("textures").and_then(Value::as_array_mut) {
        let mut i = 0;
        textures.retain(|_| {
            i += 1;
            used_textures[i - 1]
        });
    }

    // Images: the ones a remaining texture uses.
    let mut used_images = vec![false; image_count];
    for texture in doc["textures"].as_array().into_iter().flatten() {
        for image in texture_images(texture) {
            if image < image_count {
                used_images[image] = true;
            }
        }
    }
    let image_map = renumber(&used_images);
    if let Some(textures) = doc.get_mut("textures").and_then(Value::as_array_mut) {
        for texture in textures.iter_mut() {
            for_each_image_source(texture, &mut |source| {
                if let Some(new) = source.as_u64().and_then(|i| image_map.get(i as usize).copied().flatten()) {
                    *source = Value::from(new);
                }
            });
        }
    }
    let removed = used_images.iter().filter(|used| !**used).count();
    if removed > 0
        && let Some(images) = doc.get_mut("images").and_then(Value::as_array_mut)
    {
        let mut i = 0;
        images.retain(|_| {
            i += 1;
            used_images[i - 1]
        });
    }
    removed
}

/// New index of every kept element (`None` for the removed ones).
fn renumber(used: &[bool]) -> Vec<Option<usize>> {
    let mut next = 0;
    used.iter()
        .map(|&keep| {
            keep.then(|| {
                next += 1;
                next - 1
            })
        })
        .collect()
}

/// Calls `f` with the slot name and the `textureInfo` object of every texture a
/// material references: the core slots and any `{"index": …}` object inside its
/// extensions.
fn visit_texture_infos(material: &mut Value, f: &mut dyn FnMut(&str, &mut Value)) {
    for slot in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
        if let Some(info) = material.get_mut(slot).filter(|i| i.get("index").is_some()) {
            f(slot, info);
        }
    }
    if let Some(pbr) = material.get_mut("pbrMetallicRoughness") {
        for slot in ["baseColorTexture", "metallicRoughnessTexture"] {
            if let Some(info) = pbr.get_mut(slot).filter(|i| i.get("index").is_some()) {
                f(slot, info);
            }
        }
    }
    fn walk(value: &mut Value, f: &mut dyn FnMut(&str, &mut Value)) {
        let Some(object) = value.as_object_mut() else { return };
        for (key, child) in object.iter_mut() {
            if child.get("index").is_some_and(Value::is_u64) {
                f(key, child);
            } else if child.is_object() {
                walk(child, f);
            }
        }
    }
    if let Some(extensions) = material.get_mut("extensions") {
        walk(extensions, f);
    }
}

/// Role of a texture slot. `blends`: the material is MASK or BLEND, so its base
/// colour keeps the alpha.
fn slot_role(slot: &str, blends: bool) -> TextureRole {
    match slot {
        "baseColorTexture" | "diffuseTexture" if blends => TextureRole::ColorAlpha,
        "baseColorTexture" | "diffuseTexture" | "emissiveTexture" => TextureRole::Color,
        slot if slot.contains("Normal") || slot == "normalTexture" => TextureRole::Normal,
        slot if slot.contains("ColorTexture") || slot == "specularGlossinessTexture" => TextureRole::Color,
        _ => TextureRole::Linear,
    }
}

/// The images a texture reads: `source` and the `source` of its extensions
/// (`KHR_texture_basisu`, `EXT_texture_webp`…).
fn texture_images(texture: &Value) -> Vec<usize> {
    let mut texture = texture.clone();
    let mut images = Vec::new();
    for_each_image_source(&mut texture, &mut |source| images.extend(source.as_u64().map(|i| i as usize)));
    images
}

fn for_each_image_source(texture: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    if let Some(source) = texture.get_mut("source") {
        f(source);
    }
    if let Some(extensions) = texture.get_mut("extensions").and_then(Value::as_object_mut) {
        for extension in extensions.values_mut() {
            if let Some(source) = extension.get_mut("source") {
                f(source);
            }
        }
    }
}

/// The more demanding role of two. Precedence: Normal > ColorAlpha > Color > Linear.
pub fn stronger(a: TextureRole, b: TextureRole) -> TextureRole {
    let rank = |role: TextureRole| match role {
        TextureRole::Normal => 3,
        TextureRole::ColorAlpha => 2,
        TextureRole::Color => 1,
        TextureRole::Linear => 0,
    };
    if rank(b) > rank(a) { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_relativo() {
        assert_eq!(resolve_uri("a/b/scene.gltf", "textures/x.png"), "a/b/textures/x.png");
        assert_eq!(resolve_uri("a/b/scene.gltf", "./textures/x%20y.png"), "a/b/textures/x y.png");
        assert_eq!(resolve_uri("a/b/scene.gltf", "../c.bin"), "a/c.bin");
        assert_eq!(resolve_uri("scene.gltf", "c.bin"), "c.bin");
    }

    #[test]
    fn ruoli_dai_materiali() {
        let doc: Value = serde_json::from_str(
            r#"{
              "images": [{"uri":"a.png"},{"uri":"n.png"},{"uri":"mr.png"},{"uri":"leaf.png"}],
              "textures": [{"source":0},{"source":1},{"source":2},{"source":3}],
              "materials": [
                {"pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":2}},
                 "normalTexture":{"index":1}},
                {"alphaMode":"MASK","pbrMetallicRoughness":{"baseColorTexture":{"index":3}}},
                {"pbrMetallicRoughness":{"baseColorTexture":{"index":1}}}
              ]
            }"#,
        )
        .unwrap();
        let roles = image_roles(&doc);
        assert_eq!(roles[&0], TextureRole::Color);
        assert_eq!(roles[&1], TextureRole::Normal);
        assert_eq!(roles[&2], TextureRole::Linear);
        assert_eq!(roles[&3], TextureRole::ColorAlpha);
        assert_eq!(external_refs(&doc).len(), 4);
    }

    #[test]
    fn roles_of_extension_textures() {
        let doc: Value = serde_json::from_str(
            r#"{
              "images": [{"uri":"cc.png"},{"uri":"ccn.png"},{"uri":"sheen.png"}],
              "textures": [{"source":0},{"source":1},{"extensions":{"EXT_texture_webp":{"source":2}}}],
              "materials": [{"extensions":{
                "KHR_materials_clearcoat":{"clearcoatTexture":{"index":0},"clearcoatNormalTexture":{"index":1}},
                "KHR_materials_sheen":{"sheenColorTexture":{"index":2}}
              }}]
            }"#,
        )
        .unwrap();
        let roles = image_roles(&doc);
        assert_eq!(roles[&0], TextureRole::Linear);
        assert_eq!(roles[&1], TextureRole::Normal);
        assert_eq!(roles[&2], TextureRole::Color);
    }

    #[test]
    fn unused_textures_and_images_are_pruned() {
        // Image 1 (a height map) has a texture no material uses; image 3 has none.
        let mut doc: Value = serde_json::from_str(
            r#"{
              "images": [{"uri":"n.png"},{"uri":"h.png"},{"uri":"b.png"},{"uri":"x.png"},{"uri":"cc.png"}],
              "textures": [{"source":0},{"source":1},{"source":2},{"source":4}],
              "materials": [
                {"normalTexture":{"index":0},"pbrMetallicRoughness":{"baseColorTexture":{"index":2}}},
                {"extensions":{"KHR_materials_clearcoat":{"clearcoatTexture":{"index":3}}}}
              ]
            }"#,
        )
        .unwrap();
        assert_eq!(prune_unused_textures(&mut doc), 2);
        let uris: Vec<&str> = doc["images"].as_array().unwrap().iter().map(|i| i["uri"].as_str().unwrap()).collect();
        assert_eq!(uris, ["n.png", "b.png", "cc.png"]);
        assert_eq!(doc["textures"], serde_json::json!([{"source":0},{"source":1},{"source":2}]));
        assert_eq!(doc["materials"][0]["normalTexture"]["index"], 0);
        assert_eq!(doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"], 1);
        assert_eq!(doc["materials"][1]["extensions"]["KHR_materials_clearcoat"]["clearcoatTexture"]["index"], 2);
        let roles = image_roles(&doc);
        assert_eq!(roles.keys().copied().collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn pruning_a_document_without_textures_changes_nothing() {
        let mut doc: Value = serde_json::from_str(r#"{"asset": {"version": "2.0"}}"#).unwrap();
        assert_eq!(prune_unused_textures(&mut doc), 0);
        assert_eq!(doc, serde_json::json!({"asset": {"version": "2.0"}}));
    }

    #[test]
    fn animazioni_con_durata() {
        let doc: Value = serde_json::from_str(
            r#"{
              "accessors": [{"max":[1.5]},{"max":[0.5]},{"max":[2.0]}],
              "animations": [
                {"name":"Walk","samplers":[{"input":0},{"input":1}],"channels":[{},{}]},
                {"samplers":[{"input":2}],"channels":[{}]}
              ],
              "skins": [{"joints":[0,1,2]}]
            }"#,
        )
        .unwrap();
        let list = animations(&doc);
        assert_eq!(list[0], AnimationInfo { name: "Walk".into(), duration: 1.5, channels: 2 });
        assert_eq!(list[1].name, "Animation1");
        assert_eq!(joint_count(&doc), 3);
    }

    #[test]
    fn the_box_of_a_model_follows_its_nodes() {
        let doc = serde_json::json!({
            "scenes": [{"nodes": [0]}],
            "nodes": [
                {"children": [1], "translation": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.70710677, 0.70710677]},
                {"mesh": 0, "translation": [1.0, 0.0, 0.0], "scale": [2.0, 2.0, 2.0]}
            ],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}, {"attributes": {}}]}],
            "accessors": [{"min": [0.0, -1.0, 0.0], "max": [1.0, 1.0, 3.0]}]
        });
        // From 1 to 3 m along what is now Y, two to each side.
        let (low, high) = bounds(&doc).unwrap();
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        assert!(close(low, [8.0, 1.0, 0.0]) && close(high, [12.0, 3.0, 6.0]), "{low:?} {high:?}");
        assert_eq!(bounds(&serde_json::json!({"scenes": [{"nodes": []}]})), None);
    }
}
