//! Configurazione del packaging: `oxide-package.toml` nella cartella del gioco.
//!
//! È provvisoria: quando la Fase 2 fissa il file di progetto (`.oxideprj`), questi campi passano
//! nella sua sezione `[package]` e questo file sparisce. Per questo la
//! struttura Rust è il vero contratto; il TOML è solo un modo di riempirla.
//!
//! ```toml
//! [product]
//! name = "Oxide Sandbox"
//! publisher = "OxideEngine"
//! description = "Gioco di prova di OxideEngine"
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

/// Ciò che finisce nei metadati dell'eseguibile e nei nomi dei file.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductConfig {
    /// Nome del prodotto. Default: il nome del pacchetto cargo.
    pub name: Option<String>,
    /// Nome del `.exe` distribuito, senza estensione. Default: il nome del
    /// prodotto senza spazi.
    pub executable: Option<String>,
    /// Versione `x.y.z`. Default: quella del pacchetto cargo.
    pub version: Option<String>,
    /// Editore, nel campo `CompanyName`.
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub copyright: Option<String>,
    /// Percorso di un `.ico`, relativo alla cartella del gioco.
    pub icon: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildConfig {
    /// Target binario cargo. Default: l'unico binario del pacchetto.
    pub binary: Option<String>,
    /// Feature cargo da attivare nella build di distribuzione.
    #[serde(default)]
    pub features: Vec<String>,
    /// Cartella degli asset, relativa alla cartella del gioco. Default: `assets`.
    pub assets: Option<PathBuf>,
}

impl PackageConfig {
    /// Legge `oxide-package.toml` se c'è; altrimenti tutti i default.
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

/// I metadati definitivi, con i default già risolti.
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

    /// Le quattro parti numeriche di `VERSIONINFO`. Il pre-release semver
    /// (`-beta.1`) non ha posto lì e resta solo nelle stringhe.
    pub fn version_parts(&self) -> [u16; 4] {
        let core = self.version.split(['-', '+']).next().unwrap_or("");
        let mut parts = [0u16; 4];
        for (slot, piece) in parts.iter_mut().zip(core.split('.')) {
            *slot = piece.parse().unwrap_or(0);
        }
        parts
    }

    /// Nome della cartella e dello zip: `Oxide Sandbox` 0.1.0 → `OxideSandbox-0.1.0-win64`.
    pub fn bundle_name(&self) -> String {
        format!("{}-{}-win64", executable_name(&self.name), self.version)
    }
}

/// Un nome di file prudente: lettere, cifre, `-` e `_`.
fn executable_name(name: &str) -> String {
    let out: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if out.is_empty() { "game".to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_dal_pacchetto_cargo() {
        let info = ProductInfo::resolve(&ProductConfig::default(), Path::new("g"), "sandbox", "0.1.0");
        assert_eq!(info.name, "sandbox");
        assert_eq!(info.executable, "sandbox");
        assert_eq!(info.bundle_name(), "sandbox-0.1.0-win64");
        assert_eq!(info.version_parts(), [0, 1, 0, 0]);
    }

    #[test]
    fn config_completa() {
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
    fn campi_sconosciuti_rifiutati() {
        assert!(toml::from_str::<PackageConfig>("[product]\nnome = \"x\"").is_err());
    }
}
