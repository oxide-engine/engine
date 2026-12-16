//! Packaging configuration: `oxide-package.toml` in the game folder.
//!
//! It is provisional: when Phase 2 fixes the project file (`.oxideprj`), these fields move
//! into its `[package]` section and this file goes away. For this reason the
//! Rust structure is the real contract; the TOML is just a way of filling it.
//!
//! ```toml
//! [product]
//! name = "Oxide Sandbox"
//! publisher = "OxideEngine"
//! description = "OxideEngine test game"
//! icon = "packaging/icon.ico"
//!
//! [build]
//! binary = "sandbox"
//! assets = "assets"
//! ```

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

pub const CONFIG_FILE: &str = "oxide-package.toml";

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageConfig {
    #[serde(default)]
    pub product: ProductConfig,
    #[serde(default)]
    pub build: BuildConfig,
}

/// What ends up in the executable metadata and in file names.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductConfig {
    /// Product name. Default: the cargo package name.
    pub name: Option<String>,
    /// Name of the distributed `.exe`, without extension. Default: the
    /// product name without spaces.
    pub executable: Option<String>,
    /// Version `x.y.z`. Default: the one of the cargo package.
    pub version: Option<String>,
    /// Publisher, in the `CompanyName` field.
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub copyright: Option<String>,
    /// Path of an `.ico`, relative to the game folder.
    pub icon: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildConfig {
    /// Cargo binary target. Default: the only binary of the package.
    pub binary: Option<String>,
    /// Cargo features to enable in the distribution build.
    #[serde(default)]
    pub features: Vec<String>,
    /// Asset folder, relative to the game folder. Default: `assets`.
    pub assets: Option<PathBuf>,
}

impl PackageConfig {
    /// Reads `oxide-package.toml` if present; otherwise all defaults.
    pub fn load_or_default(game_dir: &Path) -> anyhow::Result<Self> {
        let path = game_dir.join(CONFIG_FILE);
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
    }
}

/// The final metadata, with defaults already resolved.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProductInfo {
    pub name: String,
    pub executable: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub copyright: String,
    pub icon: Option<PathBuf>,
}

impl ProductInfo {
    pub fn resolve(config: &ProductConfig, game_dir: &Path, cargo_name: &str, cargo_version: &str) -> Self {
        let name = config.name.clone().unwrap_or_else(|| cargo_name.to_owned());
        let executable = config.executable.clone().unwrap_or_else(|| executable_name(&name));
        let publisher = config.publisher.clone().unwrap_or_default();
        let copyright = config.copyright.clone().unwrap_or_else(|| {
            if publisher.is_empty() { String::new() } else { format!("© {publisher}") }
        });
        Self {
            description: config.description.clone().unwrap_or_else(|| name.clone()),
            version: config.version.clone().unwrap_or_else(|| cargo_version.to_owned()),
            icon: config.icon.as_ref().map(|p| game_dir.join(p)),
            name,
            executable,
            publisher,
            copyright,
        }
    }

    /// The four numeric parts of `VERSIONINFO`. The semver pre-release
    /// (`-beta.1`) has no place there and stays only in the strings.
    pub fn version_parts(&self) -> [u16; 4] {
        let core = self.version.split(['-', '+']).next().unwrap_or("");
        let mut parts = [0u16; 4];
        for (slot, piece) in parts.iter_mut().zip(core.split('.')) {
            *slot = piece.parse().unwrap_or(0);
        }
        parts
    }

    /// Name of the folder and of the zip: `Oxide Sandbox` 0.1.0 → `OxideSandbox-0.1.0-win64`.
    pub fn bundle_name(&self) -> String {
        format!("{}-{}-win64", executable_name(&self.name), self.version)
    }
}

/// A safe file name: letters, digits, `-` and `_`.
fn executable_name(name: &str) -> String {
    let out: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if out.is_empty() { "game".to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_from_cargo_package() {
        let info = ProductInfo::resolve(&ProductConfig::default(), Path::new("g"), "sandbox", "0.1.0");
        assert_eq!(info.name, "sandbox");
        assert_eq!(info.executable, "sandbox");
        assert_eq!(info.bundle_name(), "sandbox-0.1.0-win64");
        assert_eq!(info.version_parts(), [0, 1, 0, 0]);
    }

    #[test]
    fn full_config() {
        let config: PackageConfig = toml::from_str(
            r#"
            [product]
            name = "Oxide Sandbox"
            version = "1.2.3-beta.1"
            publisher = "Oxide"
            icon = "icon.ico"
            [build]
            features = ["x"]
            "#,
        )
        .unwrap();
        let info = ProductInfo::resolve(&config.product, Path::new("g"), "sandbox", "0.1.0");
        assert_eq!(info.executable, "OxideSandbox");
        assert_eq!(info.version_parts(), [1, 2, 3, 0]);
        assert_eq!(info.copyright, "© Oxide");
        assert_eq!(info.icon.unwrap(), Path::new("g").join("icon.ico"));
        assert_eq!(config.build.features, ["x"]);
    }

    #[test]
    fn unknown_fields_rejected() {
        assert!(toml::from_str::<PackageConfig>("[product]\nnome = \"x\"").is_err());
    }
}
