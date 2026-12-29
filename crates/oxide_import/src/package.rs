//! Adapter between the asset database and the packaging of Phase 4.
//!
//! [`OxpakPackager`] implements `oxide_build::package::AssetPackager`: it brings
//! the manifest up to date (scan + import), takes the closure of the
//! `[package] roots` and writes the `<executable>.oxpak` archive next to the
//! executable, which the runtime finds by itself.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_build::package::{AssetContext, AssetPackager, AssetReport};
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::pack::{FIELDS_ASSET, PackIndex, PackInput, PackStats, SHADERS_ASSET, SHADERS_FILE, write_pack};
use oxide_project::{AssetDatabase, Manifest, Project};

use crate::{ImportOptions, import};

/// Extension of the archive. The runtime looks for `<executable>.oxpak` next to the exe.
pub const PACK_EXTENSION: &str = "oxpak";

#[derive(Clone, Debug, Default)]
pub struct PackSummary {
    pub stats: PackStats,
    /// Database assets in the closure of the roots.
    pub closure: usize,
    /// Database assets left out because no root uses them.
    pub excluded: usize,
    pub import_time: Duration,
    pub write_time: Duration,
    /// The large worlds, as the game reads them.
    pub worlds: Vec<crate::worlds::World>,
    /// The meshes whose distance fields are in the package.
    pub fields: usize,
    pub warnings: Vec<String>,
}

/// Scan, import and writing of the archive to `out`.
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
    if !report.script_errors.is_empty() {
        bail!("the Tarsia scripts do not compile:\n  {}", report.script_errors.join("\n  "));
    }
    if !report.file_errors.is_empty() {
        bail!("some files cannot be read: replace them, or delete them if the game does not use them\n  {}", report.file_errors.join("\n  "));
    }
    summary.warnings.extend(report.warnings);
    summary.import_time = started.elapsed();

    let imported = project.imported_dir();
    let manifest = Manifest::read(&imported.join(MANIFEST_FILE))?;

    let roots = &project.config.package.roots;
    // The start level: it must exist, and it always goes into the package.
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

    summary.worlds = crate::worlds::make(project, &db, &closure, &manifest)?;
    let in_a_world = |path: &str| summary.worlds.iter().any(|world| path.strip_prefix(&world.tiles).is_some_and(|rest| rest.starts_with('/')));
    let mut files: Vec<(String, PathBuf, _)> = manifest
        .entries
        .iter()
        .filter(|(path, entry)| {
            (closure.contains(&entry.source) || path.as_str() == crate::import::TARSIA_BYTECODE_ASSET)
                && !path.ends_with(".ox")
                && !in_a_world(path)
        })
        .map(|(path, entry)| (path.clone(), imported.join(&entry.blob), entry.source))
        .collect();
    files.extend(summary.worlds.iter().map(|world| (world.path.clone(), world.file.clone(), world.source)));
    if let Some(fields) = crate::fields::make(project, &db, &closure, &manifest)? {
        files.push((FIELDS_ASSET.to_owned(), fields.file, oxide_project::AssetGuid::new()));
        summary.fields = fields.meshes;
    }
    // The shaders the game asked for while it was developed: the player waits less.
    let shaders = project.shaders_dir().join(SHADERS_FILE);
    if shaders.is_file() {
        files.push((SHADERS_ASSET.to_owned(), shaders, oxide_project::AssetGuid::new()));
    } else {
        summary.warnings.push("no list of shaders yet: play the project once, and the packaged game compiles them before they are needed".to_owned());
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let started = Instant::now();
    summary.stats = write_pack(
        out,
        files.iter().map(|(path, file, source)| PackInput { path, source: *source, file }),
        PackIndex::of(&project.config),
    )?;
    summary.write_time = started.elapsed();
    Ok(summary)
}

/// The Phase 2 packager for `oxide_build::package::package`.
#[derive(Clone, Debug, Default)]
pub struct OxpakPackager {
    /// Project folder. If missing, walk up from the game folder to the `.oxideprj` file.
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

/// `Game.exe` → `Game.oxpak`.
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
      "buffers": [{"uri": "scene.bin", "byteLength": 12}],
      "bufferViews": [{"buffer": 0, "byteLength": 12}],
      "accessors": [{"bufferView": 0, "componentType": 5126, "count": 1, "type": "VEC3"}],
      "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "mode": 0}]}],
      "images": [{"uri": "color.png"}],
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
    fn packager_writes_only_the_closure_of_the_roots() {
        let root = std::env::temp_dir().join(format!("oxide_oxpak_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let mut project = Project::create(&root, "Test").unwrap();
        project.config.package.roots = vec!["scene.gltf".into()];
        project.save().unwrap();
        let content = project.content_dir();
        std::fs::write(content.join("scene.gltf"), GLTF).unwrap();
        let point = |v: [f32; 3]| -> Vec<u8> { v.iter().flat_map(|v| v.to_le_bytes()).collect() };
        std::fs::write(content.join("scene.bin"), point([1.0, 2.0, 3.0])).unwrap();
        std::fs::write(content.join("color.png"), png([255, 0, 0, 255])).unwrap();
        // Used by nothing: it stays out of the package.
        std::fs::write(content.join("orphan.png"), png([0, 255, 0, 255])).unwrap();

        // The game crate is inside the project, in Source/ as expected.
        let game = root.join("Source/game");
        std::fs::create_dir_all(&game).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        let product = ProductInfo::resolve(None, "game", "0.1.0");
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
        assert_eq!(paths, ["color.ktx2", "scene.gltf", "scene.gltf.buffer.bin"]);
        let gltf = pack.read(pack.get("scene.gltf").unwrap()).unwrap();
        assert!(String::from_utf8(gltf).unwrap().contains("color.stream.ktx2"));
        // In the engine's axes: the +Z of glTF is the front, its +X the left.
        assert_eq!(pack.read(pack.get("scene.gltf.buffer.bin").unwrap()).unwrap(), point([3.0, -1.0, 2.0]));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn archive_name() {
        assert_eq!(pack_file_name("Sponza.exe"), "Sponza.oxpak");
        assert_eq!(pack_file_name("game"), "game.oxpak");
    }

    #[test]
    fn packager_compiles_ox_to_oxbc_without_sources() {
        let root = std::env::temp_dir().join(format!("oxide_oxpak_tarsia_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "TarsiaTest").unwrap();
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

        let game = root.join("Source/game");
        std::fs::create_dir_all(&game).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        let product = ProductInfo::resolve(None, "game", "0.1.0");
        let ctx = AssetContext { game_dir: &game, dist_dir: &dist, product: &product };
        let packager = OxpakPackager {
            import: ImportOptions { quality: crate::import::Quality::UltraFast, force: false },
            ..Default::default()
        };
        packager.package(&ctx).unwrap();

        let pack_path = dist.join(pack_file_name(&product.executable));
        let pack = PackReader::open(&pack_path).unwrap();
        let paths: Vec<_> = pack.index().entries.keys().cloned().collect();
        assert!(!paths.iter().any(|p| p.ends_with(".ox")), ".ox sources must not end up in dist: {paths:?}");
        let oxbc = pack.read(pack.get("tarsia.oxbc").expect("tarsia.oxbc in the oxpak")).unwrap();
        let module = oxide_tarsia::bytecode::BytecodeModule::from_oxbc_bytes(&oxbc).unwrap();
        assert_eq!(module.units.len(), 1);
        assert_eq!(module.units[0].name, "Guard");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Issue #16: a script with an error used to fail the whole import, so the
    /// editor never saw renames and deletions and waited forever at start.
    #[test]
    fn a_script_with_errors_does_not_stop_the_import() {
        use oxide_project::{AssetDatabase, Manifest, manifest::MANIFEST_FILE};
        let root = std::env::temp_dir().join(format!("oxide_tarsia_errors_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "TarsiaErrors").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("ai")).unwrap();
        let script = content.join("ai/guard.ox");
        std::fs::write(&script, "component Guard {\n    initial state Patrol {\n        wait forever\n    }\n}\n").unwrap();
        let options = ImportOptions { quality: crate::import::Quality::UltraFast, force: false };
        let import = || {
            let (db, _) = AssetDatabase::scan(&project).unwrap();
            db.save(&project).unwrap();
            let report = crate::import::import(&project, &db, &options).unwrap();
            let manifest = Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap();
            (report, manifest.entries.get(crate::import::TARSIA_BYTECODE_ASSET).cloned())
        };
        let (report, good) = import();
        assert!(report.script_errors.is_empty(), "{:?}", report.script_errors);
        let good = good.expect("bytecode of the good script");

        // Broken: the import still succeeds, names the file and line, and keeps the last bytecode.
        std::fs::write(&script, "component Guard {\n    initial state Patrol {\n        wait forever\n        nonsense here\n    }\n}\n").unwrap();
        let (report, kept) = import();
        assert!(!report.script_errors.is_empty());
        assert!(report.script_errors[0].starts_with("ai/guard.ox:"), "{:?}", report.script_errors);
        assert!(report.warnings.contains(&report.script_errors[0]));
        assert_eq!(kept.as_ref(), Some(&good));

        // Packaging refuses it.
        let game = root.join("Source/game");
        std::fs::create_dir_all(&game).unwrap();
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        let product = ProductInfo::resolve(None, "game", "0.1.0");
        let ctx = AssetContext { game_dir: &game, dist_dir: &dist, product: &product };
        let packager = OxpakPackager { import: options.clone(), ..Default::default() };
        let error = packager.package(&ctx).unwrap_err();
        assert!(format!("{error:#}").contains("ai/guard.ox"), "{error:#}");

        // Renamed and fixed: back to normal.
        std::fs::remove_file(&script).unwrap();
        std::fs::write(content.join("ai/sentry.ox"), "component Sentry {\n    initial state Patrol {\n        wait forever\n    }\n}\n").unwrap();
        let (report, entry) = import();
        assert!(report.script_errors.is_empty(), "{:?}", report.script_errors);
        assert!(entry.is_some_and(|entry| entry.blob != good.blob));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A script names an actor, the bytecode holds its path: it is compiled again when
    /// the actors change, though its text does not.
    #[test]
    fn scripts_follow_the_actors_they_spawn() {
        use oxide_project::{AssetDatabase, Manifest, manifest::MANIFEST_FILE};
        use oxide_tarsia::bytecode::{BytecodeModule, Op, SpawnOp};
        let root = std::env::temp_dir().join(format!("oxide_tarsia_actors_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = Project::create(&root, "TarsiaActors").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("enemies")).unwrap();
        std::fs::write(content.join("den.ox"), "component Den { initial state S { spawn Orc { speed: 3.0 } wait forever } }").unwrap();
        std::fs::write(content.join("orc_brain.ox"), "component Brain { speed: float = 1.0 }").unwrap();
        let actor = |script: &str| {
            format!(r#"(resources: {{}}, entities: {{ 1: (components: {{ "oxide_tarsia::bevy_runtime::TarsiaScript": (script: "{script}", component: "", enabled: true, overrides: []) }}) }})"#)
        };
        std::fs::write(content.join("enemies/orc.oxactor"), actor("orc_brain.ox")).unwrap();
        let import = || {
            let (db, _) = AssetDatabase::scan(&project).unwrap();
            db.save(&project).unwrap();
            let options = ImportOptions { quality: crate::import::Quality::UltraFast, force: false };
            let errors = crate::import::import(&project, &db, &options).unwrap().script_errors;
            let manifest = Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap();
            let blob = &manifest.entries[crate::import::TARSIA_BYTECODE_ASSET].blob;
            let module = BytecodeModule::from_oxbc_bytes(&std::fs::read(project.imported_dir().join(blob)).unwrap()).unwrap();
            let den = module.units.iter().find(|unit| unit.name == "Den").unwrap();
            let spawned = den.code.iter().find_map(|op| match op {
                Op::EmitSpawn { what: SpawnOp::Actor(name), .. } => Some(den.strings[*name as usize].clone()),
                _ => None,
            });
            (errors, spawned.unwrap())
        };
        assert_eq!(import(), (vec![], "enemies/orc.oxactor".to_owned()));

        // Moved: the same script now names another file.
        std::fs::rename(content.join("enemies/orc.oxactor"), content.join("orc.oxactor")).unwrap();
        std::fs::remove_file(content.join("enemies/orc.oxactor.meta")).ok();
        assert_eq!(import(), (vec![], "orc.oxactor".to_owned()));

        // It runs something else: the field is no longer there.
        std::fs::write(content.join("orc.oxactor"), actor("den.ox")).unwrap();
        let (errors, _) = import();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("den.ox:1: [T0231]"), "{errors:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
