//! The asset registry: one text file for the whole project,
//! `Content/.oxassets`, with the identity (GUID) and the import settings of
//! every asset in `Content`.
//!
//! It replaces the per-file sidecars. The format is JSON Lines, one asset per
//! line, sorted by path:
//!
//! ```text
//! {"path":"levels/club.scn.ron","guid":"1f119314-9aed-4c47-94da-e9d7841dcadb"}
//! {"path":"textures/wood_n.png","guid":"…","texture":{"role":"normal"}}
//! ```
//!
//! One line per asset keeps git merges trivial: the repository marks the file
//! `merge=union`, so two branches that add assets merge without conflicts.
//! Loading tolerates what a union merge can leave behind (the same path twice,
//! the same GUID twice); the next scan writes the file back clean.
//!
//! The registry is the truth that goes in git. Everything derived (hashes,
//! dependencies, search text) lives in the local index (`crate::db`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::{AssetGuid, ContentPath};

/// The registry file, relative to the Content folder. The leading dot keeps
/// it out of the asset scan.
pub const REGISTRY_FILE: &str = ".oxassets";

/// What the registry knows about one asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetMeta {
    pub guid: AssetGuid,
    /// Texture overrides. Without them the role comes from the glTF
    /// materials that use the texture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TextureSettings>,
    /// glTF overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gltf: Option<GltfSettings>,
    /// Gaussian splat overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splat: Option<SplatSettings>,
}

impl AssetMeta {
    pub fn new(guid: AssetGuid) -> Self {
        Self { guid, texture: None, gltf: None, splat: None }
    }

    /// Empty settings are dropped, so a line stays as small as a new one.
    fn normalize(&mut self) {
        if self.texture.as_ref().is_some_and(TextureSettings::is_empty) {
            self.texture = None;
        }
        if self.gltf.as_ref().is_some_and(GltfSettings::is_empty) {
            self.gltf = None;
        }
        if self.splat.as_ref().is_some_and(SplatSettings::is_empty) {
            self.splat = None;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Line {
    path: ContentPath,
    #[serde(flatten)]
    meta: AssetMeta,
}

/// The registry of a Content folder, by path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AssetRegistry {
    pub assets: BTreeMap<ContentPath, AssetMeta>,
}

impl AssetRegistry {
    pub fn path(content: &Path) -> PathBuf {
        content.join(REGISTRY_FILE)
    }

    /// Reads the registry of `content`. A missing file is an empty registry.
    pub fn load(content: &Path) -> anyhow::Result<Self> {
        let file = Self::path(content);
        match std::fs::read_to_string(&file) {
            Ok(text) => Self::parse(&text).with_context(|| format!("invalid asset registry: {}", file.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("reading {}", file.display())),
        }
    }

    /// Parses the text of a registry. With the same path twice the first line
    /// wins; with the same GUID on two paths the second path gets a new GUID
    /// (both are left by a union merge).
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let mut registry = Self::default();
        let mut guids = HashSet::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Line { path, mut meta } = serde_json::from_str(line).with_context(|| format!("line {}", number + 1))?;
            if registry.assets.contains_key(&path) {
                continue;
            }
            if !guids.insert(meta.guid) {
                meta.guid = AssetGuid::new();
                guids.insert(meta.guid);
            }
            registry.assets.insert(path, meta);
        }
        Ok(registry)
    }

    pub fn to_text(&self) -> String {
        let mut text = String::new();
        for (path, meta) in &self.assets {
            let mut meta = meta.clone();
            meta.normalize();
            text.push_str(&serde_json::to_string(&Line { path: path.clone(), meta }).expect("registry lines serialize"));
            text.push('\n');
        }
        text
    }

    /// Writes the registry, only if its text changed (the file is in git:
    /// no needless rewrites).
    pub fn save(&self, content: &Path) -> anyhow::Result<()> {
        let file = Self::path(content);
        let text = self.to_text();
        if std::fs::read_to_string(&file).is_ok_and(|old| old == text) {
            return Ok(());
        }
        std::fs::write(&file, text).with_context(|| format!("writing {}", file.display()))
    }

    pub fn get(&self, path: &str) -> Option<&AssetMeta> {
        self.assets.get(path)
    }

    pub fn by_guid(&self, guid: AssetGuid) -> Option<(&ContentPath, &AssetMeta)> {
        self.assets.iter().find(|(_, meta)| meta.guid == guid)
    }

    /// Reads the registry of `content`, changes the entry of `path` (which
    /// must exist: the scan creates it) and writes it back.
    pub fn update(content: &Path, path: &str, change: impl FnOnce(&mut AssetMeta)) -> anyhow::Result<AssetMeta> {
        let mut registry = Self::load(content)?;
        let meta = registry.assets.get_mut(path).with_context(|| format!("{path} is not in the asset registry yet"))?;
        change(meta);
        meta.normalize();
        let meta = meta.clone();
        registry.save(content)?;
        Ok(meta)
    }

    /// A renamed or moved asset keeps its GUID and settings.
    pub fn rename(content: &Path, from: &str, to: &str) -> anyhow::Result<()> {
        let mut registry = Self::load(content)?;
        if let Some(meta) = registry.assets.remove(from) {
            registry.assets.insert(to.to_owned(), meta);
            registry.save(content)?;
        }
        Ok(())
    }

    /// A copy gets the settings of the original and a GUID of its own.
    pub fn duplicate(content: &Path, from: &str, to: &str) -> anyhow::Result<()> {
        let mut registry = Self::load(content)?;
        if let Some(meta) = registry.assets.get(from) {
            let copy = AssetMeta { guid: AssetGuid::new(), ..meta.clone() };
            registry.assets.insert(to.to_owned(), copy);
            registry.save(content)?;
        }
        Ok(())
    }

    pub fn remove(content: &Path, paths: &[&str]) -> anyhow::Result<()> {
        let mut registry = Self::load(content)?;
        let before = registry.assets.len();
        for path in paths {
            registry.assets.remove(*path);
        }
        if registry.assets.len() != before {
            registry.save(content)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextureSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TextureRole>,
    /// Lato massimo in pixel; prevale su `[import] max_texture_size`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
}

impl TextureSettings {
    pub fn is_empty(&self) -> bool {
        self.role.is_none() && self.max_size.is_none()
    }
}

/// Impostazioni d'import di un glTF.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GltfSettings {
    /// `false` disattiva l'accorpamento delle luci puntiformi per questo file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_point_lights: Option<bool>,
    /// Budget di luci puntiformi; prevale su `[import] max_point_lights`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_point_lights: Option<u32>,
    /// `true` converte le primitive in geometria virtualizzata (Facet): l'import
    /// scrive accanto al glTF i blob `.facet` e `.facet_pages`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_geometry: Option<bool>,
    /// Con `virtual_geometry`: le primitive con materiali `BLEND` entrano in
    /// Facet come alpha mask a 0,5 (Facet non disegna trasparenze). Serve al
    /// fogliame esportato da Fab, che è un ritaglio marcato `BLEND`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_blend_as_mask: Option<bool>,
    /// Con `virtual_geometry`: Facet ignora `COLOR_0`. Serve al fogliame Fab,
    /// dove i colori per vertice sono dati dello shader di Unreal (vento,
    /// maschere) e non una tinta. Vale per le primitive disegnate da Facet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_vertex_colors: Option<bool>,
}

impl GltfSettings {
    pub fn is_empty(&self) -> bool {
        self.merge_point_lights.is_none()
            && self.max_point_lights.is_none()
            && self.virtual_geometry.is_none()
            && self.alpha_blend_as_mask.is_none()
            && self.ignore_vertex_colors.is_none()
    }
}

/// Import settings of a Gaussian splat (`.ply`, `.spz`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SplatSettings {
    /// Axes of the source. Default: `y_down` for `.ply` (3DGS training output,
    /// COLMAP axes), `y_up` for `.spz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axes: Option<SplatAxes>,
    /// Bands of spherical harmonics kept (0–3): fewer is smaller and cheaper,
    /// the colour no longer changes with the view. Default: all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sh_degree: Option<u32>,
}

impl SplatSettings {
    pub fn is_empty(&self) -> bool {
        self.axes.is_none() && self.max_sh_degree.is_none()
    }
}

/// Up axis of a splat source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplatAxes {
    /// +Y up, +Z front, as in glTF.
    YUp,
    /// +Y down, +Z forward (COLMAP): turned 180° around X on import.
    YDown,
}

impl SplatAxes {
    pub const ALL: [Self; 2] = [Self::YUp, Self::YDown];

    /// The name in the registry and the control API.
    pub fn key(self) -> &'static str {
        match self {
            Self::YUp => "y_up",
            Self::YDown => "y_down",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|axes| axes.key() == key)
    }
}

/// Come viene campionata una texture: decide formato BCn, spazio colore e alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureRole {
    /// Colore sRGB senza alpha utile: BC7 sRGB, alpha opaca.
    Color,
    /// Colore sRGB con alpha (maschera o blend): BC7 sRGB, alpha straight.
    ColorAlpha,
    /// Normal map in spazio tangente: BC5 (X, Y), Z ricostruita nello shader.
    Normal,
    /// Dati lineari (roughness/metallic/occlusion): BC7 lineare.
    Linear,
}

impl TextureRole {
    pub const ALL: [TextureRole; 4] = [Self::Color, Self::ColorAlpha, Self::Normal, Self::Linear];

    /// Name in the registry and on the command line.
    pub fn key(self) -> &'static str {
        match self {
            Self::Color => "color",
            Self::ColorAlpha => "color_alpha",
            Self::Normal => "normal",
            Self::Linear => "linear",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.key() == key)
    }

    /// Nome inglese per l'interfaccia.
    pub fn label(self) -> &'static str {
        match self {
            Self::Color => "Color (BC7 sRGB)",
            Self::ColorAlpha => "Color + Alpha (BC7 sRGB)",
            Self::Normal => "Normal Map (BC5)",
            Self::Linear => "Linear Data (BC7)",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_content(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide_registry_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn update_drops_empty_settings_and_round_trips() {
        let content = temp_content("update");
        let mut registry = AssetRegistry::default();
        registry.assets.insert("a.png".into(), AssetMeta::new(AssetGuid::new()));
        registry.save(&content).unwrap();
        let meta = AssetRegistry::update(&content, "a.png", |meta| {
            meta.texture = Some(TextureSettings { role: Some(TextureRole::Normal), max_size: None });
        })
        .unwrap();
        assert_eq!(meta.texture.unwrap().role, Some(TextureRole::Normal));
        assert_eq!(AssetRegistry::load(&content).unwrap().get("a.png").unwrap().texture.as_ref().unwrap().role, Some(TextureRole::Normal));
        let meta = AssetRegistry::update(&content, "a.png", |meta| meta.texture = Some(TextureSettings::default())).unwrap();
        assert!(meta.texture.is_none());
        let text = std::fs::read_to_string(AssetRegistry::path(&content)).unwrap();
        assert!(!text.contains("texture"), "{text}");
        assert_eq!(text.lines().count(), 1);
        for role in TextureRole::ALL {
            assert_eq!(TextureRole::from_key(role.key()), Some(role));
        }
        std::fs::remove_dir_all(&content).unwrap();
    }

    #[test]
    fn union_merge_leftovers_are_resolved() {
        let a = AssetGuid::new();
        let b = AssetGuid::new();
        // Both branches added `x.png` (two GUIDs); one renamed `y.png` to `z.png` (one GUID, two paths).
        let text = format!(
            "{{\"path\":\"x.png\",\"guid\":\"{a}\"}}\n{{\"path\":\"x.png\",\"guid\":\"{}\"}}\n{{\"path\":\"y.png\",\"guid\":\"{b}\"}}\n{{\"path\":\"z.png\",\"guid\":\"{b}\"}}\n",
            AssetGuid::new()
        );
        let registry = AssetRegistry::parse(&text).unwrap();
        assert_eq!(registry.assets.len(), 3);
        assert_eq!(registry.get("x.png").unwrap().guid, a);
        assert_eq!(registry.get("y.png").unwrap().guid, b);
        assert_ne!(registry.get("z.png").unwrap().guid, b);
        // Sorted, one line each.
        let text = registry.to_text();
        let lines: Vec<&str> = text.lines().map(|line| line.split('"').nth(3).unwrap()).collect();
        assert_eq!(lines, ["x.png", "y.png", "z.png"]);
    }

    #[test]
    fn rename_keeps_and_duplicate_renews_the_guid() {
        let content = temp_content("rename");
        let guid = AssetGuid::new();
        let mut registry = AssetRegistry::default();
        registry.assets.insert("a.png".into(), AssetMeta { guid, texture: Some(TextureSettings { role: None, max_size: Some(256) }), gltf: None, splat: None });
        registry.save(&content).unwrap();
        AssetRegistry::rename(&content, "a.png", "b.png").unwrap();
        AssetRegistry::duplicate(&content, "b.png", "c.png").unwrap();
        let registry = AssetRegistry::load(&content).unwrap();
        assert!(registry.get("a.png").is_none());
        assert_eq!(registry.get("b.png").unwrap().guid, guid);
        let copy = registry.get("c.png").unwrap();
        assert_ne!(copy.guid, guid);
        assert_eq!(copy.texture.as_ref().unwrap().max_size, Some(256));
        AssetRegistry::remove(&content, &["b.png"]).unwrap();
        assert_eq!(AssetRegistry::load(&content).unwrap().assets.len(), 1);
        std::fs::remove_dir_all(&content).unwrap();
    }
}
