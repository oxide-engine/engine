//! Assets of the distributed game.
//!
//! Packaging does not know the asset format: it asks an
//! [`AssetPackager`] to write into the distribution folder what the runtime
//! will read. Today there is only [`CopyDirPackager`], which copies `assets/`
//! as it is (it is where Bevy's `AssetPlugin` looks, next to the executable).
//!
//! # Phase 2 hook
//!
//! Reference: `docs/asset-pipeline.md` (Phase 2 branch), §1, §6 and §7.
//! Phase 2 has an asset database with GUIDs and dependencies (`oxide_project`)
//! and a folder of processed assets with `manifest.json`. Its packager
//! will implement this trait like so:
//!
//! 1. `Project::discover(ctx.game_dir)`: the game crate lives in `Source/`
//!    inside the project, so it walks up to the `.oxideprj` file;
//! 2. roots from `[package].roots`, closure with `AssetDatabase::closure`;
//! 3. scan and import up to date, so the manifest covers the whole closure;
//! 4. writes into `ctx.dist_dir` the single archive `<game>.oxpak` (header
//!    `OXPK`, blobs aligned to 4 KiB, TOC at the end = the `Manifest` with
//!    ranges in place of the blobs), using `ctx.product` for the name;
//! 5. returns an [`AssetReport`] with the number of entries and bytes written.
//!
//! The archive stays separate from the executable (§7): the exe is signed once
//! and the data is patched alone, with extra archives for patches and DLC.
//!
//! `oxide package` in `oxide_cli` passes it in [`super::PackageOptions::assets`]
//! in place of [`CopyDirPackager`], with no other change to packaging.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use super::config::ProductInfo;

/// Where to write and where to start from.
pub struct AssetContext<'a> {
    /// Game folder (the one with its `Cargo.toml`).
    pub game_dir: &'a Path,
    /// Distribution folder, the one that holds the executable.
    pub dist_dir: &'a Path,
    /// Name, version and executable of the product, for example to name
    /// the archive `<executable>.oxpak`.
    pub product: &'a ProductInfo,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AssetReport {
    /// Short description of what was written, for the report.
    pub summary: String,
    pub files: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

/// "Give me the assets to include and write them to the output."
pub trait AssetPackager {
    /// Name for messages, for example `"copy of assets/"`.
    fn name(&self) -> String;

    /// Writes the assets into `ctx.dist_dir`. The caller guarantees that the
    /// folder exists and holds no assets from a previous packaging run.
    fn package(&self, ctx: &AssetContext<'_>) -> anyhow::Result<AssetReport>;
}

/// Copies an asset folder next to the executable, without transforming it.
pub struct CopyDirPackager {
    /// Relative to the game folder.
    pub source: PathBuf,
    /// Name of the folder in the distribution. Bevy looks for `assets`.
    pub dest: String,
}

impl Default for CopyDirPackager {
    fn default() -> Self {
        Self { source: "assets".into(), dest: "assets".into() }
    }
}

impl AssetPackager for CopyDirPackager {
    fn name(&self) -> String {
        format!("copy of {}/", self.source.display())
    }

    fn package(&self, ctx: &AssetContext<'_>) -> anyhow::Result<AssetReport> {
        let source = ctx.game_dir.join(&self.source);
        let mut report = AssetReport::default();
        if !source.is_dir() {
            report.summary = format!("no {} folder: no assets", self.source.display());
            return Ok(report);
        }
        let dest = ctx.dist_dir.join(&self.dest);
        copy_tree(&source, &dest, &mut report)?;
        report.summary = format!("{} files from {}/", report.files, self.source.display());
        Ok(report)
    }
}

fn copy_tree(from: &Path, to: &Path, report: &mut AssetReport) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .with_context(|| format!("cannot read {}", from.display()))?
        .collect::<Result<_, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        // Development files that must not end up in the game.
        let lossy = name.to_string_lossy();
        if lossy.starts_with('.') || lossy.ends_with(".meta") {
            report.warnings.push(format!("excluded {}", path.display()));
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&path, &to.join(&name), report)?;
        } else if kind.is_file() {
            report.bytes += std::fs::copy(&path, to.join(&name))
                .with_context(|| format!("cannot copy {}", path.display()))?;
            report.files += 1;
        } else {
            report.warnings.push(format!("ignored (not a file): {}", path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn product() -> ProductInfo {
        ProductInfo::resolve(&Default::default(), Path::new("."), "game", "0.1.0")
    }

    #[test]
    fn recursive_copy_and_exclusions() {
        let root = std::env::temp_dir().join(format!("oxide-assets-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("game");
        let dist = root.join("dist");
        std::fs::create_dir_all(game.join("assets/models")).unwrap();
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(game.join("assets/a.txt"), "text").unwrap();
        std::fs::write(game.join("assets/models/b.glb"), [1u8, 2, 3]).unwrap();
        std::fs::write(game.join("assets/.gitkeep"), "").unwrap();
        std::fs::write(game.join("assets/a.txt.meta"), "").unwrap();

        let product = product();
        let ctx = AssetContext { game_dir: &game, dist_dir: &dist, product: &product };
        let report = CopyDirPackager::default().package(&ctx).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(report.bytes, 7);
        assert_eq!(report.warnings.len(), 2);
        assert!(dist.join("assets/models/b.glb").is_file());
        assert!(!dist.join("assets/.gitkeep").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn no_folder_no_error() {
        let dir = std::env::temp_dir();
        let product = product();
        let ctx = AssetContext { game_dir: Path::new("Z:/does/not/exist"), dist_dir: &dir, product: &product };
        let report = CopyDirPackager::default().package(&ctx).unwrap();
        assert_eq!(report.files, 0);
    }
}
