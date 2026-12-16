//! Manifest of the processed assets: from the logical path to the blob that holds it.
//!
//! It is the only part of the database the runtime reads. In development the
//! blobs are files in `.oxide/imported/`; in the package they are ranges inside the archive.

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
    /// Key: the logical path the game asks the asset by. For glTF it is the
    /// source's; the referenced textures change their extension to `.ktx2`
    /// because the processed glTF points there.
    pub entries: BTreeMap<ContentPath, ManifestEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// The source it comes from.
    pub source: AssetGuid,
    /// Name of the blob in the processed folder (content hash plus extension).
    pub blob: String,
    pub size: u64,
}

impl Manifest {
    pub fn new() -> Self {
        Self { version: MANIFEST_VERSION, entries: BTreeMap::new() }
    }

    pub fn read(path: &Path) -> anyhow::Result<Self> {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Self::from_slice(&bytes)
    }

    pub fn from_slice(bytes: &[u8]) -> anyhow::Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes).context("invalid manifest")?;
        anyhow::ensure!(
            manifest.version == MANIFEST_VERSION,
            "unsupported manifest version {} (expected {MANIFEST_VERSION})",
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
