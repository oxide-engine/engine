//! Asset del gioco distribuito.
//!
//! Il packaging non conosce il formato degli asset: chiede a un
//! [`AssetPackager`] di scrivere nella cartella di distribuzione ciò che il
//! runtime leggerà. Oggi c'è solo [`CopyDirPackager`], che copia `assets/`
//! così com'è (è dove `AssetPlugin` di Bevy cerca, accanto all'eseguibile).
//!
//! # Aggancio della Fase 2
//!
//! Riferimento: `docs/asset-pipeline.md` (branch della Fase 2), §1, §6 e §7.
//! La Fase 2 ha un asset database con GUID e dipendenze (`oxide_project`) e
//! una cartella di processati con `manifest.json`. Il suo packager
//! implementerà questo trait così:
//!
//! 1. `Project::discover(ctx.game_dir)`: il crate del gioco sta in `Source/`
//!    dentro il progetto, quindi si risale fino al file `.oxideprj`;
//! 2. radici da `[package].roots`, chiusura con `AssetDatabase::closure`;
//! 3. scan e import aggiornati, così il manifest copre tutta la chiusura;
//! 4. scrive in `ctx.dist_dir` l'archivio unico `<gioco>.oxpak` (header
//!    `OXPK`, blob allineati a 4 KiB, TOC in coda = il `Manifest` con
//!    intervalli al posto dei blob), usando `ctx.product` per il nome;
//! 5. restituisce un [`AssetReport`] con numero di voci e byte scritti.
//!
//! L'archivio resta separato dall'eseguibile (§7): si firma l'exe una volta
//! e si patchano i dati da soli, con archivi aggiuntivi per patch e DLC.
//!
//! `oxide package` in `oxide_cli` lo passa in [`super::PackageOptions::assets`]
//! al posto di [`CopyDirPackager`], senza altre modifiche al packaging.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use super::config::ProductInfo;

/// Dove scrivere e da dove partire.
pub struct AssetContext<'a> {
    /// Cartella del gioco (quella del suo `Cargo.toml`).
    pub game_dir: &'a Path,
    /// Cartella di distribuzione, quella che contiene l'eseguibile.
    pub dist_dir: &'a Path,
    /// Nome, versione ed eseguibile del prodotto, per esempio per chiamare
    /// l'archivio `<eseguibile>.oxpak`.
    pub product: &'a ProductInfo,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct AssetReport {
    /// Descrizione breve di cosa è stato scritto, per il resoconto.
    pub summary: String,
    pub files: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

/// "Dammi gli asset da includere e scrivili nell'output."
pub trait AssetPackager {
    /// Nome per i messaggi, per esempio `"copia di assets/"`.
    fn name(&self) -> String;

    /// Scrive gli asset in `ctx.dist_dir`. Chi lo chiama garantisce che la
    /// cartella esista e non contenga asset di un packaging precedente.
    fn package(&self, ctx: &AssetContext<'_>) -> anyhow::Result<AssetReport>;
}

/// Copia una cartella di asset accanto all'eseguibile, senza trasformarla.
pub struct CopyDirPackager {
    /// Relativa alla cartella del gioco.
    pub source: PathBuf,
    /// Nome della cartella nella distribuzione. Bevy cerca `assets`.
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
        // File di sviluppo che non devono finire nel gioco.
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
    fn copia_ricorsiva_ed_esclusioni() {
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
    fn senza_cartella_nessun_errore() {
        let dir = std::env::temp_dir();
        let product = product();
        let ctx = AssetContext { game_dir: Path::new("Z:/does/not/exist"), dist_dir: &dir, product: &product };
        let report = CopyDirPackager::default().package(&ctx).unwrap();
        assert_eq!(report.files, 0);
    }
}
