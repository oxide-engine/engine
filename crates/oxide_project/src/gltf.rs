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

/// Ruolo di ogni immagine dedotto dai materiali che la usano.
///
/// Se un'immagine serve a più ruoli vince quello più esigente: una normal map
/// usata anche come colore resta normal map, un colore con alpha resta con alpha.
pub fn image_roles(doc: &Value) -> BTreeMap<usize, TextureRole> {
    let mut roles = BTreeMap::new();
    let textures = doc["textures"].as_array().cloned().unwrap_or_default();
    let image_of = |info: &Value| -> Option<usize> {
        let texture = info["index"].as_u64()? as usize;
        textures.get(texture)?["source"].as_u64().map(|i| i as usize)
    };
    let mut assign = |image: Option<usize>, role: TextureRole| {
        if let Some(image) = image {
            let entry = roles.entry(image).or_insert(role);
            *entry = stronger(*entry, role);
        }
    };
    for material in doc["materials"].as_array().into_iter().flatten() {
        let blends = matches!(material["alphaMode"].as_str(), Some("MASK" | "BLEND"));
        let pbr = &material["pbrMetallicRoughness"];
        let color = if blends { TextureRole::ColorAlpha } else { TextureRole::Color };
        assign(image_of(&pbr["baseColorTexture"]), color);
        assign(image_of(&material["emissiveTexture"]), TextureRole::Color);
        assign(image_of(&pbr["metallicRoughnessTexture"]), TextureRole::Linear);
        assign(image_of(&material["occlusionTexture"]), TextureRole::Linear);
        assign(image_of(&material["normalTexture"]), TextureRole::Normal);
    }
    roles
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
