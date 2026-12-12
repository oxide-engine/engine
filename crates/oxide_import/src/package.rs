//! Adattatore fra l'asset database e il packaging della Fase 4.
//!
//! [`OxpakPackager`] implementa `oxide_build::package::AssetPackager`: porta
//! il manifest allo stato attuale (scan + import), prende la chiusura delle
//! radici di `[package] roots` e scrive accanto all'eseguibile l'archivio
//! `<eseguibile>.oxpak`, che il runtime trova da solo.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_build::package::{AssetContext, AssetPackager, AssetReport};
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::pack::{PackInput, PackStats, write_pack};
use oxide_project::{AssetDatabase, Manifest, Project};

use crate::{ImportOptions, import};

/// Estensione dell'archivio. Il runtime cerca `<eseguibile>.oxpak` accanto all'exe.
pub const PACK_EXTENSION: &str = "oxpak";

#[derive(Clone, Debug, Default)]
pub struct PackSummary {
    pub stats: PackStats,
    /// Asset del database nella chiusura delle radici.
    pub closure: usize,
    /// Asset del database rimasti fuori perché nessuna radice li usa.
    pub excluded: usize,
    pub import_time: Duration,
    pub write_time: Duration,
    pub warnings: Vec<String>,
}

/// Scan, import e scrittura dell'archivio in `out`.
pub fn pack_project(
    project: &Project,
    out: &Path,
    options: &ImportOptions,
) -> anyhow::Result<PackSummary> {
    let mut summary = PackSummary::default();
    let started = Instant::now();
    let (db, _) = AssetDatabase::scan(project)?;
    db.save(project)?;
    let report = import(project, &db, options)?;
    summary.warnings.extend(report.warnings);
    summary.import_time = started.elapsed();

    let imported = project.imported_dir();
    let manifest = Manifest::read(&imported.join(MANIFEST_FILE))?;

    let roots = &project.config.package.roots;
    // Il livello iniziale: deve esserci, ed entra sempre nel pacchetto.
    let start_level = project.config.game.start_level.clone();
    if let Some(level) = &start_level {
        if db.by_path(level).is_none() {
            bail!("the start level is not in Content: {level} (choose another one in the Content Browser)");
        }
    } else if db.assets.values().any(|record| record.kind == oxide_project::AssetKind::Scene) {
        summary.warnings.push(
            "the project has no start level: the game opens with what its code creates (Content Browser, right click on a level, Set as Start Level)".to_owned(),
        );
    }
    let closure = if roots.is_empty() {
        summary.warnings.push(
            "[package] roots is empty: the package contains every imported asset".to_owned(),
        );
        db.assets.keys().copied().collect()
    } else {
        let mut guids = Vec::new();
        for root in roots.iter().chain(start_level.as_ref()) {
            match db.by_path(root) {
                Some(record) => guids.push(record.guid),
                None => bail!("package root not found in Content: {root}"),
            }
        }
        db.closure(guids)
    };
    summary.closure = closure.len();
    summary.excluded = db.assets.len() - closure.len();

    let files: Vec<(String, PathBuf, _)> = manifest
        .entries
        .iter()
        .filter(|(path, entry)| {
            (closure.contains(&entry.source) || path.as_str() == crate::import::TARSIA_BYTECODE_ASSET)
                && !path.ends_with(".ox")
        })
        .map(|(path, entry)| (path.clone(), imported.join(&entry.blob), entry.source))
        .collect();
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let started = Instant::now();
    summary.stats = write_pack(
        out,
        files.iter().map(|(path, file, source)| PackInput { path, source: *source, file }),
        start_level.as_deref(),
    )?;
    summary.write_time = started.elapsed();
    Ok(summary)
}

/// Il packager della Fase 2 per `oxide_build::package::package`.
#[derive(Clone, Debug, Default)]
pub struct OxpakPackager {
    /// Cartella del progetto. Se manca si risale da quella del gioco fino al file `.oxideprj`.
    pub project: Option<PathBuf>,
    pub import: ImportOptions,
}

impl AssetPackager for OxpakPackager {
    fn name(&self) -> String {
        ".oxpak archive from the asset database".to_owned()
    }

    fn package(&self, ctx: &AssetContext<'_>) -> anyhow::Result<AssetReport> {
        let start = self.project.as_deref().unwrap_or(ctx.game_dir);
        let project = Project::discover(start)
            .with_context(|| format!("Oxide project for the game in {}", ctx.game_dir.display()))?;
        let out = ctx.dist_dir.join(pack_file_name(&ctx.product.executable));
        let summary = pack_project(&project, &out, &self.import)?;
        Ok(AssetReport {
            summary: format!(
                "{} with {} entries ({:.1} MiB), {} assets reachable from the roots, {} excluded",
                out.file_name().unwrap().to_string_lossy(),
                summary.stats.entries,
                summary.stats.file_size as f64 / (1024.0 * 1024.0),
                summary.closure,
                summary.excluded,
            ),
            files: 1,
            bytes: summary.stats.file_size,
            warnings: summary.warnings,
        })
    }
}

/// `Gioco.exe` → `Gioco.oxpak`.
pub fn pack_file_name(executable: &str) -> String {
    let stem = Path::new(executable).file_stem().map_or(executable.into(), |s| s.to_string_lossy());
    format!("{stem}.{PACK_EXTENSION}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_build::package::ProductInfo;
    use oxide_project::pack::PackReader;

    const GLTF: &str = r#"{
      "asset": {"version": "2.0"},
      "buffers": [{"uri": "scena.bin", "byteLength": 12}],
      "bufferViews": [{"buffer": 0, "byteLength": 12}],
      "accessors": [{"bufferView": 0, "componentType": 5126, "count": 1, "type": "VEC3"}],
      "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 0}]}],
      "images": [{"uri": "colore.png"}],
      "textures": [{"source": 0}],
      "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]
    }"#;

    fn png(color: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn packager_scrive_solo_la_chiusura_delle_radici() {
        let root = std::env::temp_dir().join(format!("oxide_oxpak_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let mut project = Project::create(&root, "Prova").unwrap();
        project.config.package.roots = vec!["scena.gltf".into()];
        project.save().unwrap();
        let content = project.content_dir();
        std::fs::write(content.join("scena.gltf"), GLTF).unwrap();
        let point = |v: [f32; 3]| -> Vec<u8> { v.iter().flat_map(|v| v.to_le_bytes()).collect() };
        std::fs::write(content.join("scena.bin"), point([1.0, 2.0, 3.0])).unwrap();
        std::fs::write(content.join("colore.png"), png([255, 0, 0, 255])).unwrap();
        // Usata da nessuno: resta fuori dal pacchetto.
        std::fs::write(content.join("orfana.png"), png([0, 255, 0, 255])).unwrap();

        // Il crate del gioco sta dentro il progetto, come previsto in Source/.
        let game = root.join("Source/gioco");
        std::fs::create_dir_all(&game).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        let product = ProductInfo::resolve(&Default::default(), &game, "gioco", "0.1.0");
        let ctx = AssetContext { game_dir: &game, dist_dir: &dist, product: &product };
        let packager = OxpakPackager {
            import: ImportOptions { quality: crate::import::Quality::UltraFast, force: false },
            ..Default::default()
        };
        let report = packager.package(&ctx).unwrap();
        assert_eq!(report.files, 1);

        let pack_path = dist.join(pack_file_name(&product.executable));
        let pack = PackReader::open(&pack_path).unwrap();
        let mut paths: Vec<_> = pack.index().entries.keys().cloned().collect();
        paths.sort();
        assert_eq!(paths, ["colore.ktx2", "scena.gltf", "scena.gltf.buffer.bin"]);
        let gltf = pack.read(pack.get("scena.gltf").unwrap()).unwrap();
        assert!(String::from_utf8(gltf).unwrap().contains("colore.ktx2"));
        // In the engine's axes: the +Z of glTF is the front, its +X the left.
        assert_eq!(pack.read(pack.get("scena.gltf.buffer.bin").unwrap()).unwrap(), point([3.0, -1.0, 2.0]));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nome_archivio() {
        assert_eq!(pack_file_name("Sponza.exe"), "Sponza.oxpak");
        assert_eq!(pack_file_name("gioco"), "gioco.oxpak");
    }

    #[test]
    fn packager_compila_ox_in_oxbc_senza_sorgenti() {
        let root = std::env::temp_dir().join(format!("oxide_oxpak_tarsia_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "ProvaTarsia").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("ai")).unwrap();
        std::fs::write(
            content.join("ai/guard.ox"),
            r#"
component Guard {
    speed: float = 4.0

    initial state Patrol {
        wait forever
    }
}
"#,
        )
        .unwrap();

        let game = root.join("Source/gioco");
        std::fs::create_dir_all(&game).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        let product = ProductInfo::resolve(&Default::default(), &game, "gioco", "0.1.0");
        let ctx = AssetContext { game_dir: &game, dist_dir: &dist, product: &product };
        let packager = OxpakPackager {
            import: ImportOptions { quality: crate::import::Quality::UltraFast, force: false },
            ..Default::default()
        };
        packager.package(&ctx).unwrap();

        let pack_path = dist.join(pack_file_name(&product.executable));
        let pack = PackReader::open(&pack_path).unwrap();
        let paths: Vec<_> = pack.index().entries.keys().cloned().collect();
        assert!(!paths.iter().any(|p| p.ends_with(".ox")), "sorgenti .ox non devono finire in dist: {paths:?}");
        let oxbc = pack.read(pack.get("tarsia.oxbc").expect("tarsia.oxbc presente in oxpak")).unwrap();
        let module = oxide_tarsia::bytecode::BytecodeModule::from_oxbc_bytes(&oxbc).unwrap();
        assert_eq!(module.units.len(), 1);
        assert_eq!(module.units[0].name, "Guard");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
