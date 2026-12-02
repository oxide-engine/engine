//! Sidecar `.oxmeta`: un piccolo TOML accanto a ogni sorgente.
//!
//! Contiene il GUID e le eventuali impostazioni scelte a mano. Va in git
//! insieme alla sorgente. L'estensione non è `.meta` per non collidere con i
//! `.meta` RON che l'`AssetServer` di Bevy cerca accanto agli asset.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::AssetGuid;

pub const META_EXTENSION: &str = "oxmeta";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetMeta {
    pub guid: AssetGuid,
    /// Sovrascritture per le texture. Senza, il ruolo si deduce dai materiali
    /// glTF che la usano.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<TextureSettings>,
    /// Sovrascritture per i glTF.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gltf: Option<GltfSettings>,
}

impl AssetMeta {
    pub fn new(guid: AssetGuid) -> Self {
        Self { guid, texture: None, gltf: None }
    }

    pub fn sidecar_path(source: &Path) -> PathBuf {
        let mut name = source.as_os_str().to_owned();
        name.push(".");
        name.push(META_EXTENSION);
        PathBuf::from(name)
    }

    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("lettura di {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("sidecar non valido: {}", path.display()))
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        let text = toml::to_string(self)?;
        std::fs::write(path, text).with_context(|| format!("scrittura di {}", path.display()))
    }

    /// Legge il sidecar di `source`, lo modifica e lo riscrive. Il sidecar
    /// deve esistere: lo crea la scansione.
    pub fn update(source: &Path, change: impl FnOnce(&mut AssetMeta)) -> anyhow::Result<AssetMeta> {
        let path = Self::sidecar_path(source);
        let mut meta = Self::read(&path)?;
        change(&mut meta);
        // Impostazioni vuote: il sidecar resta minimo, come appena creato.
        if meta.texture.as_ref().is_some_and(TextureSettings::is_empty) {
            meta.texture = None;
        }
        if meta.gltf.as_ref().is_some_and(GltfSettings::is_empty) {
            meta.gltf = None;
        }
        meta.write(&path)?;
        Ok(meta)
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

    /// Nome nei sidecar e nella riga di comando.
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

    #[test]
    fn update_drops_empty_settings() {
        let dir = std::env::temp_dir().join(format!("oxide_meta_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.png");
        AssetMeta::new(AssetGuid::new()).write(&AssetMeta::sidecar_path(&source)).unwrap();
        let meta = AssetMeta::update(&source, |meta| {
            meta.texture = Some(TextureSettings { role: Some(TextureRole::Normal), max_size: None });
        })
        .unwrap();
        assert_eq!(meta.texture.unwrap().role, Some(TextureRole::Normal));
        let meta = AssetMeta::update(&source, |meta| meta.texture = Some(TextureSettings::default())).unwrap();
        assert!(meta.texture.is_none());
        let text = std::fs::read_to_string(AssetMeta::sidecar_path(&source)).unwrap();
        assert!(!text.contains("texture"));
        for role in TextureRole::ALL {
            assert_eq!(TextureRole::from_key(role.key()), Some(role));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
