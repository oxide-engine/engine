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

use crate::collision::CollisionSettings;
use crate::{AssetGuid, AssetKind, ContentPath};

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

    /// The entry of a file that is new to the project. Models start with
    /// automatic collision; those already in a registry keep what they have.
    pub fn new_file(guid: AssetGuid, kind: Option<AssetKind>) -> Self {
        Self { gltf: (kind == Some(AssetKind::Gltf)).then(GltfSettings::for_new_model), ..Self::new(guid) }
    }

    /// Empty settings are dropped, so a line stays as small as a new one.
    fn normalize(&mut self) {
        if self.texture.as_ref().is_some_and(TextureSettings::is_empty) {
            self.texture = None;
        }
        if let Some(gltf) = &mut self.gltf
            && gltf.collision.as_ref().is_some_and(CollisionSettings::is_empty)
        {
            gltf.collision = None;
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

    /// A file that comes from elsewhere (a template, another project) keeps the settings it had
    /// there, and its GUID unless something here has it already. What this registry says of
    /// that path stays.
    pub fn adopt(&mut self, path: &str, theirs: &AssetMeta) {
        if self.assets.contains_key(path) {
            return;
        }
        let guid = if self.by_guid(theirs.guid).is_some() { AssetGuid::new() } else { theirs.guid };
        self.assets.insert(path.to_owned(), AssetMeta { guid, ..theirs.clone() });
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

    /// Like [`update`](Self::update), for a file the scan has not seen yet:
    /// a missing entry is created with a new GUID, which the scan keeps. The
    /// import dialog uses it to give a file its settings before the first import.
    pub fn preset(content: &Path, path: &str, change: impl FnOnce(&mut AssetMeta)) -> anyhow::Result<AssetMeta> {
        let mut registry = Self::load(content)?;
        let kind = AssetKind::from_path(path);
        let meta = registry.assets.entry(path.to_owned()).or_insert_with(|| AssetMeta::new_file(AssetGuid::new(), kind));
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

    /// Several assets moved at once (a folder renamed or moved): one write.
    pub fn rename_many(content: &Path, moves: &[(String, String)]) -> anyhow::Result<()> {
        let mut registry = Self::load(content)?;
        let mut changed = false;
        for (from, to) in moves {
            if let Some(meta) = registry.assets.remove(from) {
                registry.assets.insert(to.clone(), meta);
                changed = true;
            }
        }
        if changed {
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
    /// Largest side in pixels; takes precedence over `[import] max_texture_size`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
    /// Keeps on the GPU only the tiles that are seen. Without it, the size decides
    /// (`[import] virtual_texture_size`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_texture: Option<bool>,
}

impl TextureSettings {
    pub fn is_empty(&self) -> bool {
        self.role.is_none() && self.max_size.is_none() && self.virtual_texture.is_none()
    }
}

/// Import settings of a glTF.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GltfSettings {
    /// `false` turns off the merging of point lights for this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_point_lights: Option<bool>,
    /// Point light budget; takes precedence over `[import] max_point_lights`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_point_lights: Option<u32>,
    /// `true` converts the primitives to virtualized geometry (Facet): the import
    /// writes the `.facet` and `.facet_pages` blobs next to the glTF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_geometry: Option<bool>,
    /// With `virtual_geometry`: primitives with `BLEND` materials enter
    /// Facet as an alpha mask at 0.5 (Facet does not draw transparency). It is
    /// for foliage exported from Fab, which is a cutout marked `BLEND`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_blend_as_mask: Option<bool>,
    /// With `virtual_geometry`: Facet ignores `COLOR_0`. It is for Fab foliage,
    /// where the vertex colours are data for the usual shader (wind,
    /// masks) and not a tint. It applies to the primitives drawn by Facet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_vertex_colors: Option<bool>,
    /// With `virtual_geometry`: the primitives are subdivided before they
    /// become clusters, until no edge is longer than this many metres, so that
    /// the Displacement of a graph material has vertices to move (as virtual geometry
    /// Tessellation does, but once, at import).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet_tessellation: Option<f32>,
    /// With `virtual_geometry`: triangle budget of the fallback mesh built for
    /// ray tracing, distance fields and GI cards (`None`: automatic, 1/16 of
    /// the source triangles clamped to 128..65,536).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet_fallback_triangles: Option<u32>,
    /// Where the origin of the model goes; `file` (the default) leaves it
    /// where the file has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot: Option<Pivot>,
    /// Moves the pivot further, in metres in the model's own axes (X
    /// forward, Y right, Z up): what Edit Pivot in the level writes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot_offset: Option<[f32; 3]>,
    /// Size of the model compared with the file (`None`: 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
    /// The axis that is up in the file, for files that declare a wrong one
    /// (`None`: what the file says; glTF is always Y up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axes: Option<ModelAxes>,
    /// Turns the model around the vertical, in steps of 90 degrees (seen from
    /// above, clockwise), for models whose front is not where it should be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    /// `false` leaves the animations out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animations: Option<bool>,
    /// `false` keeps only the names of the materials (the slots), without
    /// their colours and textures: for models that get materials of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materials: Option<bool>,
    /// Where the normals come from (`None`: the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normals: Option<VectorSource>,
    /// With computed normals: edges sharper than this many degrees stay hard
    /// (`None`: 60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_angle: Option<f32>,
    /// Where the tangents of normal maps come from (`None`: the file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tangents: Option<VectorSource>,
    /// What the model collides with (docs/physics.md).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collision: Option<CollisionSettings>,
}

/// Edges sharper than this stay hard when the normals are computed.
pub const DEFAULT_SMOOTHING_ANGLE: f32 = 60.0;

impl GltfSettings {
    /// The settings of a model that is new to a project: it collides.
    pub fn for_new_model() -> Self {
        Self { collision: Some(CollisionSettings::for_new_model()), ..Self::default() }
    }

    pub fn is_empty(&self) -> bool {
        self.merge_point_lights.is_none()
            && self.max_point_lights.is_none()
            && self.virtual_geometry.is_none()
            && self.alpha_blend_as_mask.is_none()
            && self.ignore_vertex_colors.is_none()
            && self.facet_tessellation.is_none()
            && self.facet_fallback_triangles.is_none()
            && self.pivot.is_none()
            && self.pivot_offset.is_none()
            && self.scale.is_none()
            && self.axes.is_none()
            && self.turn.is_none()
            && self.animations.is_none()
            && self.materials.is_none()
            && self.normals.is_none()
            && self.smoothing_angle.is_none()
            && self.tangents.is_none()
            && self.collision.as_ref().is_none_or(CollisionSettings::is_empty)
    }

    /// The settings that change the converted file, for its cache key.
    /// Collision is not among them: it has a file of its own.
    pub fn convert_key(&self) -> String {
        format!(
            "{:?}{:?} {} {:?} {:?} levels={}",
            self.pivot.unwrap_or_default(),
            self.pivot_offset.unwrap_or_default(),
            self.geometry_key(),
            self.animations,
            self.materials,
            self.virtual_geometry != Some(true),
        )
    }

    /// The settings that change the vertices, empty when they stay as they
    /// are in the file.
    pub fn geometry_key(&self) -> String {
        let mut key = String::new();
        let mut add = |name: &str, value: Option<String>| {
            if let Some(value) = value {
                key.push_str(&format!("{name}={value};"));
            }
        };
        add("scale", self.scale.map(|v| v.to_string()));
        add("axes", self.axes.map(|v| v.key().to_owned()));
        add("turn", self.turn.map(|v| v.to_string()));
        add("normals", self.normals.map(|v| v.key().to_owned()));
        add("smoothing", self.smoothing_angle.map(|v| v.to_string()));
        add("tangents", self.tangents.map(|v| v.key().to_owned()));
        key
    }
}

/// The axis that is up in the file of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAxes {
    YUp,
    ZUp,
}

impl ModelAxes {
    pub const ALL: [Self; 2] = [Self::YUp, Self::ZUp];

    /// The name in the registry and the control API.
    pub fn key(self) -> &'static str {
        match self {
            Self::YUp => "y_up",
            Self::ZUp => "z_up",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|axes| axes.key() == key)
    }
}

/// Where the normals or the tangents of a model come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorSource {
    /// Those of the file, computed only where it has none.
    #[default]
    File,
    /// Computed again from the triangles.
    Compute,
}

impl VectorSource {
    pub const ALL: [Self; 2] = [Self::File, Self::Compute];

    /// The name in the registry and the control API.
    pub fn key(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Compute => "compute",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.key() == key)
    }
}

/// Where the origin (pivot) of an imported model goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pivot {
    /// Where the file has it.
    #[default]
    File,
    /// The centre of the model's bounds.
    Center,
    /// The centre of the bottom of the bounds: the model stands on its origin.
    BottomCenter,
}

impl Pivot {
    pub const ALL: [Pivot; 3] = [Pivot::File, Pivot::Center, Pivot::BottomCenter];

    pub fn key(self) -> &'static str {
        match self {
            Pivot::File => "file",
            Pivot::Center => "center",
            Pivot::BottomCenter => "bottom_center",
        }
    }

    pub fn from_key(key: &str) -> Option<Pivot> {
        Pivot::ALL.into_iter().find(|pivot| pivot.key() == key)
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

/// How a texture is sampled: decides BCn format, colour space and alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureRole {
    /// sRGB colour without useful alpha: BC7 sRGB, opaque alpha.
    Color,
    /// sRGB colour with alpha (mask or blend): BC7 sRGB, straight alpha.
    ColorAlpha,
    /// Tangent-space normal map: BC5 (X, Y), Z reconstructed in the shader.
    Normal,
    /// Linear data (roughness/metallic/occlusion): linear BC7.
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

    /// English name for the interface.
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
            meta.texture = Some(TextureSettings { role: Some(TextureRole::Normal), ..Default::default() });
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
    fn preset_creates_the_entry_and_keeps_its_guid() {
        let content = temp_content("preset");
        let meta = AssetRegistry::preset(&content, "models/rock.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).virtual_geometry = Some(true);
        })
        .unwrap();
        let again = AssetRegistry::preset(&content, "models/rock.glb", |meta| {
            meta.gltf.get_or_insert_with(GltfSettings::default).pivot = Some(Pivot::Center);
        })
        .unwrap();
        assert_eq!(again.guid, meta.guid);
        let gltf = again.gltf.unwrap();
        assert_eq!((gltf.virtual_geometry, gltf.pivot), (Some(true), Some(Pivot::Center)));
        // Nothing to set: the entry is there anyway, without settings.
        assert!(AssetRegistry::preset(&content, "sounds/hit.wav", |_| {}).unwrap().gltf.is_none());
        assert_eq!(AssetRegistry::load(&content).unwrap().assets.len(), 2);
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
        registry.assets.insert("a.png".into(), AssetMeta { guid, texture: Some(TextureSettings { max_size: Some(256), ..Default::default() }), gltf: None, splat: None });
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
