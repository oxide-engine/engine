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
}

impl AssetMeta {
    pub fn new(guid: AssetGuid) -> Self {
        Self { guid, texture: None }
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextureSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TextureRole>,
    /// Lato massimo in pixel; prevale su `[import] max_texture_size`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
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
