//! Manifest dei processati: dal percorso logico al blob che lo contiene.
//!
//! È l'unica cosa che il runtime legge del database. In sviluppo i blob sono
//! file in `.oxide/imported/`; nel pacchetto sono intervalli dentro l'archivio.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::{AssetGuid, ContentPath};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const MANIFEST_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    /// Chiave: percorso logico con cui il gioco chiede l'asset. Per i glTF è
    /// quello della sorgente; le texture referenziate cambiano estensione in
    /// `.ktx2` perché il glTF processato punta lì.
    pub entries: BTreeMap<ContentPath, ManifestEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Sorgente da cui deriva.
    pub source: AssetGuid,
    /// Nome del blob nella cartella dei processati (hash del contenuto più estensione).
    pub blob: String,
    pub size: u64,
}

impl Manifest {
    pub fn new() -> Self {
        Self { version: MANIFEST_VERSION, entries: BTreeMap::new() }
    }

    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("lettura di {}", path.display()))?;
        Self::from_slice(&bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> anyhow::Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes).context("manifest non valido")?;
        anyhow::ensure!(
            manifest.version == MANIFEST_VERSION,
            "versione del manifest {} non supportata (attesa {MANIFEST_VERSION})",
            manifest.version
        );
        Ok(manifest)
    }

    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn get(&self, path: &str) -> Option<&ManifestEntry> {
        self.entries.get(path)
    }
}
