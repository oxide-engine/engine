//! Lettura minima del JSON glTF: solo ciò che serve al database (dipendenze)
//! e all'import (ruolo di ogni immagine). Niente geometria qui.

use std::collections::BTreeMap;

use anyhow::{Context, bail};
use serde_json::Value;

use crate::TextureRole;

/// Il documento JSON di un `.gltf` o di un `.glb`.
pub fn parse_document(bytes: &[u8]) -> anyhow::Result<Value> {
    let json = if bytes.starts_with(b"glTF") {
        glb_json_chunk(bytes)?
    } else {
        bytes
    };
    serde_json::from_slice(json).context("invalid glTF JSON")
}

fn glb_json_chunk(bytes: &[u8]) -> anyhow::Result<&[u8]> {
    // Header di 12 byte, poi il primo chunk deve essere JSON.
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

/// Riferimento esterno di un glTF, come scritto nel file.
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

/// Buffer e immagini esterni (gli URI `data:` sono incorporati e non contano).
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

/// Risolve un URI relativo rispetto al percorso del glTF (entrambi relativi a `Content`).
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

/// Un'animazione dentro un glTF (per il database: il Content Browser e
/// l'Asset Editor elencano le clip senza aprire il file).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AnimationInfo {
    /// Nome nel file, o `Animation<indice>` se non ne ha.
    pub name: String,
    /// Secondi (il tempo massimo dei suoi campionatori).
    pub duration: f32,
    /// Canali (nodo × proprietà) animati.
    pub channels: u32,
}

/// Le animazioni del documento, in ordine.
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

/// Numero di ossa della prima pelle (0 se il modello non è animabile).
pub fn joint_count(doc: &Value) -> u32 {
    doc["skins"].as_array().and_then(|s| s.first()).and_then(|s| s["joints"].as_array()).map_or(0, |j| j.len() as u32)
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

/// Il ruolo più esigente fra due. Precedenza: Normal > ColorAlpha > Color > Linear.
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
        assert_eq!(resolve_uri("a/b/scena.gltf", "textures/x.png"), "a/b/textures/x.png");
        assert_eq!(resolve_uri("a/b/scena.gltf", "./textures/x%20y.png"), "a/b/textures/x y.png");
        assert_eq!(resolve_uri("a/b/scena.gltf", "../c.bin"), "a/c.bin");
        assert_eq!(resolve_uri("scena.gltf", "c.bin"), "c.bin");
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
}
