//! `oxide`: the command line of the engine.
//!
//! ```text
//! oxide new <folder> [--name <name>] [--engine <root>] [--no-game]
//! oxide scan    [--project <folder>]
//! oxide import  [--project <folder>] [--force] [--quality ultrafast|veryfast|fast|basic|slow|veryslow]
//! oxide assets  [--project <folder>] [--json]
//! oxide deps <path in Content> [--project <folder>]
//! oxide find <words…> [--project <folder>] [--kind <kind>] [--json]
//! oxide facet <glTF in Content> [--project <folder>]
//! oxide pack    [--project <folder>] [--out <file.oxpak>]
//! oxide package [--project <folder>] [--game <folder or Cargo.toml>] [--no-zip] [--server windows|linux]
//! oxide material new|check|wesl|nodes|examples …      (see `material.rs`)
//! oxide track   analyze|show|edit <track> …           (see `track.rs`)
//! oxide blender list|install|zip …                   (see `blender.rs`)
//! oxide addon   list|install|enable|disable|remove|new|build|link|pack … (see `addon.rs`)
//! oxide skills  list|install|update|status …         (see `skills.rs`)
//! oxide editor  <method> [<json> | key=value …]       (see `editor.rs`)
//! oxide game    launch|window|settings|run|<method> … (see `game.rs`)
//! ```

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, bail};
use oxide_build::package::{Kind, PackageOptions, package};
use oxide_import::import::parse_quality;
use oxide_import::package::PACK_EXTENSION;
use oxide_import::{ImportOptions, OxpakPackager, import, pack_project};
use oxide_devloop::template;
use oxide_project::{AssetDatabase, Project, ScanReport};

mod addon;
mod blender;
mod editor;
mod game;
mod material;
mod skills;
mod tarsia;
mod track;

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Self {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut raw = raw.peekable();
        while let Some(arg) = raw.next() {
            if let Some(name) = arg.strip_prefix("--") {
                let value = match name {
                    "help" | "force" | "json" | "no-zip" | "no-game" | "markdown" | "body" | "dry-run" | "user" => None,
                    _ => raw.next(),
                };
                flags.push((name.to_owned(), value));
            } else {
                positional.push(arg);
            }
        }
        Self { positional, flags }
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.flags.iter().find(|(n, _)| n == name).and_then(|(_, v)| v.as_deref())
    }

    fn project(&self) -> anyhow::Result<Project> {
        let dir = self.value("project").map(PathBuf::from).unwrap_or(std::env::current_dir()?);
        Project::discover(&dir)
    }
}

/// The engine to create projects with: `--engine`, otherwise the one found
/// at run time (`OXIDE_ENGINE_ROOT`, the installation, the repository).
fn engine_root(args: &Args) -> anyhow::Result<PathBuf> {
    match args.value("engine") {
        Some(root) => Ok(PathBuf::from(root)),
        None => template::engine_root().context("unknown engine folder: use --engine or set OXIDE_ENGINE_ROOT"),
    }
}

fn run() -> anyhow::Result<()> {
    let mut raw = std::env::args().skip(1);
    let command = raw.next().unwrap_or_else(|| "help".to_owned());
    // The parameters of `editor` and `game` are JSON or key=value: no flag parsing.
    match command.as_str() {
        "editor" => return editor::run(raw.collect()),
        "game" => return game::run(raw.collect()),
        _ => {}
    }
    let args = Args::parse(raw);
    match command.as_str() {
        "help" | "--help" | "-h" | "/?" => println!("{}", include_str!("usage.txt")),
        // A release carries its build number (`OXIDE_BUILD`, set by the scripts that make the release).
        "version" | "--version" | "-V" => match option_env!("OXIDE_BUILD").filter(|build| !build.is_empty()) {
            Some(build) => println!("oxide {} (build {build})", env!("CARGO_PKG_VERSION")),
            None => println!("oxide {}", env!("CARGO_PKG_VERSION")),
        },
        // `oxide package --help`: the help, instead of starting the command.
        _ if args.flag("help") => println!("{}", include_str!("usage.txt")),
        "new" => {
            let dir = args.positional.first().context("missing project folder")?;
            let dir = PathBuf::from(dir);
            let name = match args.value("name") {
                Some(name) => name.to_owned(),
                None => dir
                    .file_name()
                    .context("cannot tell the project name: use --name")?
                    .to_string_lossy()
                    .into_owned(),
            };
            let project = if args.flag("no-game") {
                Project::create(&dir, &name)?
            } else {
                template::create_project(&template::NewGame {
                    dir: dir.clone(),
                    name: None,
                    title: Some(name.clone()),
                    engine_root: engine_root(&args)?,
                    template: args.value("template").map(str::to_owned),
                })?
            };
            println!("project \"{name}\" created in {}", project.root.display());
        }
        "templates" => {
            let templates = template::engine_templates(&engine_root(&args)?)?;
            if args.flag("json") {
                println!("{}", serde_json::to_string_pretty(&templates)?);
            } else {
                for info in templates {
                    let default = if info.default { " (default)" } else { "" };
                    println!("{:<14} {}{default}: {}", info.id, info.name, info.description);
                }
            }
        }
        "material" => material::run(material::MaterialArgs {
            positional: &args.positional,
            project: args.value("project"),
            parent: args.value("parent"),
            json: args.flag("json"),
            markdown: args.flag("markdown"),
            body: args.flag("body"),
            force: args.flag("force"),
        })?,
        "track" => track::run(&args.positional, args.value("project"), args.flag("json"))?,
        "addon" => addon::run(addon::AddonArgs {
            positional: &args.positional,
            engine: engine_root(&args),
            out: args.value("out"),
            json: args.flag("json"),
        })?,
        "blender" => blender::run(blender::BlenderArgs {
            positional: &args.positional,
            engine: engine_root(&args),
            blender: args.value("blender"),
            out: args.value("out"),
            json: args.flag("json"),
        })?,
        "skills" => skills::run(skills::SkillsArgs {
            positional: &args.positional,
            engine: engine_root(&args),
            project: args.value("project"),
            dir: args.value("dir"),
            user: args.flag("user"),
            json: args.flag("json"),
        })?,
        "tarsia" => tarsia::run(tarsia::TarsiaArgs {
            positional: &args.positional,
            project: args.value("project"),
            json: args.flag("json"),
            patch: args.value("patch"),
            dry_run: args.flag("dry-run"),
        })?,
        "scan" => {
            let project = args.project()?;
            let started = Instant::now();
            let (db, report) = AssetDatabase::scan(&project)?;
            db.save(&project)?;
            print_scan(&report, started.elapsed().as_secs_f64());
        }
        "import" => {
            let project = args.project()?;
            let started = Instant::now();
            let (db, report) = AssetDatabase::scan(&project)?;
            db.save(&project)?;
            print_scan(&report, started.elapsed().as_secs_f64());
            let report = import(&project, &db, &import_options(&args, &project)?)?;
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            for (path, merge) in &report.lights_merged {
                println!(
                    "lights: {path}: {} point lights merged into {} ({} m cells)",
                    merge.before, merge.after, merge.cell
                );
            }
            println!(
                "import: {} textures processed, {} from cache, {} virtual, {} not used yet (role from the name), {} glTF, {} disabled lights removed",
                report.textures_processed,
                report.textures_cached,
                report.textures_virtual,
                report.textures_unreferenced,
                report.gltf_processed,
                report.lights_removed,
            );
            println!(
                "        {:.1} MiB of sources read, {:.1} MiB written, textures {:.1} s, total {:.1} s",
                mib(report.source_bytes),
                mib(report.output_bytes),
                report.texture_time.as_secs_f64(),
                report.total_time.as_secs_f64(),
            );
            if report.facet_processed + report.facet_cached > 0 {
                println!(
                    "facet:  {} glTF converted ({:.1} M triangles, {:.1} s), {} from cache",
                    report.facet_processed,
                    report.facet_triangles as f64 / 1e6,
                    report.facet_time.as_secs_f64(),
                    report.facet_cached,
                );
            }
            if report.tracks_analysed > 0 {
                println!("tracks: {} analysed ({:.1} s)", report.tracks_analysed, report.track_time.as_secs_f64());
            }
            if report.splats_processed + report.splats_cached > 0 {
                println!(
                    "splat:  {} converted ({:.2} M splats, {:.1} s), {} from cache",
                    report.splats_processed,
                    report.splat_count as f64 / 1e6,
                    report.splat_time.as_secs_f64(),
                    report.splats_cached,
                );
            }
        }
        "facet" => {
            let path = args.positional.first().context("usage: oxide facet <glTF in Content> [--project <folder>]")?;
            facet_info(&args.project()?, path)?;
        }
        "assets" => {
            let project = args.project()?;
            let db = AssetDatabase::load(&project);
            if args.flag("json") {
                println!("{}", serde_json_string(&db)?);
            } else {
                for record in db.assets.values() {
                    println!(
                        "{}  {:<11} {:>9.1} MiB  {}",
                        record.guid,
                        format!("{:?}", record.kind),
                        mib(record.size),
                        record.path
                    );
                }
                for (kind, (count, bytes)) in oxide_import::import::summarize(&db) {
                    println!("{kind:?}: {count} files, {:.1} MiB", mib(bytes));
                }
            }
        }
        "find" => {
            let project = args.project()?;
            anyhow::ensure!(!args.positional.is_empty(), "usage: oxide find <words…> [--project <folder>] [--kind <kind>] [--json]");
            // The index follows the files: a scan first (only changed files are read).
            let (db, _) = AssetDatabase::scan(&project)?;
            db.save(&project)?;
            let kinds = match args.value("kind") {
                Some(key) => vec![oxide_project::AssetKind::from_key(key).with_context(|| format!("unknown kind {key:?}"))?],
                None => Vec::new(),
            };
            let hits = AssetDatabase::search(&project, &args.positional.join(" "), &kinds, 200)?;
            if args.flag("json") {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for hit in &hits {
                    println!("{}", hit.path);
                    if !hit.snippet.is_empty() {
                        println!("    {}", hit.marked("[", "]"));
                    }
                }
                println!("{} results", hits.len());
            }
        }
        "deps" => {
            let project = args.project()?;
            let path = args.positional.first().context("missing asset path")?;
            let db = AssetDatabase::load(&project);
            let record = db.by_path(path).context("asset not found in the database: run `oxide scan` first")?;
            let closure = db.closure([record.guid]);
            let total: u64 = closure.iter().filter_map(|g| db.get(*g)).map(|r| r.size).sum();
            for guid in &closure {
                let dep = db.get(*guid).unwrap();
                println!("{}  {}", dep.guid, dep.path);
            }
            println!("{} assets, {:.1} MiB of sources", closure.len(), mib(total));
            for user in db.dependents(record.guid) {
                println!("used by: {}", db.get(user).unwrap().path);
            }
        }
        "pack" => {
            let project = args.project()?;
            let out = args.value("out").map(PathBuf::from).unwrap_or_else(|| {
                project.output_dir().join(format!("{}.{PACK_EXTENSION}", project.config.project.name))
            });
            let summary = pack_project(&project, &out, &import_options(&args, &project)?)?;
            for warning in &summary.warnings {
                println!("warning: {warning}");
            }
            println!(
                "pack: {} entries, {:.1} MiB in {} ({} assets included, {} left out), import {:.1} s, writing {:.1} s",
                summary.stats.entries,
                mib(summary.stats.file_size),
                out.display(),
                summary.closure,
                summary.excluded,
                summary.import_time.as_secs_f64(),
                summary.write_time.as_secs_f64(),
            );
            for world in &summary.worlds {
                println!("large world: {} in {} cells, {} of them as the last time", world.path, world.pieces, world.kept);
            }
            if summary.fields > 0 {
                println!("distance fields of {} meshes", summary.fields);
            }
        }
        "package" => {
            let project = args.project()?;
            let game = match args.value("game") {
                Some(game) => PathBuf::from(game),
                None => find_game_manifest(&project)?,
            };
            let manifest = if game.is_dir() { game.join("Cargo.toml") } else { game };
            let packager = OxpakPackager {
                project: Some(project.root.clone()),
                import: import_options(&args, &project)?,
            };
            let kind = match args.value("server") {
                None => Kind::Game,
                Some("windows") => Kind::ServerWindows,
                Some("linux") => Kind::ServerLinux,
                Some(other) => bail!("--server {other}: it is `windows` or `linux`"),
            };
            let report = package(PackageOptions {
                kind,
                out_dir: Some(project.output_dir()),
                project: Some(project),
                zip: !args.flag("no-zip"),
                assets: Some(Box::new(packager)),
                ..PackageOptions::new(manifest)
            })?;
            println!("{} {}", report.product.name, report.product.version);
            println!("  folder     {} ({:.1} MiB)", report.dist_dir.display(), mib(report.sizes.dist_dir));
            println!("  executable {} ({:.1} MiB)", report.executable.display(), mib(report.sizes.executable));
            if let (Some(zip), Some(size)) = (&report.zip, report.sizes.zip) {
                println!("  zip        {} ({:.1} MiB)", zip.display(), mib(size));
            }
            println!("  assets     {}", report.assets.summary);
            println!("  time       {:.0} s", report.timings.total_s);
        }
        other => bail!("unknown command: {other} (see `oxide --help`)"),
    }
    Ok(())
}

fn import_options(args: &Args, project: &Project) -> anyhow::Result<ImportOptions> {
    let mut options = ImportOptions::for_project(project)?;
    if let Some(quality) = args.value("quality") {
        options.quality = parse_quality(&quality.to_ascii_lowercase())?;
    }
    options.force = args.flag("force");
    Ok(options)
}

/// The game crate of the project (see `Project::game_dir`).
fn find_game_manifest(project: &Project) -> anyhow::Result<PathBuf> {
    Ok(project.game_dir()?.join("Cargo.toml"))
}

fn print_scan(report: &ScanReport, seconds: f64) {
    println!(
        "scan: {} new, {} changed, {} moved, {} removed, {} unchanged ({:.1} MiB read, {seconds:.2} s)",
        report.added.len(),
        report.changed.len(),
        report.moved.len(),
        report.removed.len(),
        report.unchanged,
        mib(report.hashed_bytes),
    );
    for (from, to) in &report.moved {
        println!("  moved: {from} -> {to}");
    }
    for path in &report.regenerated_guid {
        println!("  duplicate GUID regenerated: {path}");
    }
}

fn serde_json_string(db: &AssetDatabase) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(db)?)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// `oxide facet`: numbers and verification of the virtualized geometry of an
/// imported glTF (`.facet` and `.facet_pages` blobs of the manifest).
fn facet_info(project: &Project, gltf: &str) -> anyhow::Result<()> {
    use oxide_render::facet::core::format::{FacetFile, verify_page};
    let imported = project.imported_dir();
    let manifest = oxide_project::Manifest::read(&imported.join(oxide_project::manifest::MANIFEST_FILE))?;
    let blob = |suffix: &str| -> anyhow::Result<Vec<u8>> {
        let logical = format!("{gltf}.{suffix}");
        let entry = manifest
            .get(&logical)
            .with_context(|| format!("{logical} is not in the manifest: it needs `[gltf] virtual_geometry = true` and `oxide import`"))?;
        Ok(std::fs::read(imported.join(&entry.blob))?)
    };
    let meta = blob("facet")?;
    let streaming = blob("facet_pages")?;
    let (meshes, streaming_bytes) = FacetFile::read_meta(&meta)?;
    anyhow::ensure!(streaming_bytes == streaming.len() as u64, "the .facet_pages file does not match the .facet one");
    let (mut triangles, mut pages) = (0u64, 0usize);
    for mesh in &meshes {
        for (p, entry) in mesh.pages.iter().enumerate() {
            let words: Vec<u32> = if entry.root == 1 {
                mesh.root_page_data[p].clone()
            } else {
                let range = entry.offset as usize..entry.offset as usize + entry.bytes as usize;
                bytemuck_words(&streaming[range])
            };
            verify_page(&words, entry.clusters).with_context(|| format!("{} page {p}", mesh.name))?;
        }
        let clusters: u32 = mesh.pages.iter().map(|p| p.clusters).sum();
        println!(
            "{:<22} {:>10} triangles  {:>7} clusters  {:>3} levels  {:>5} pages ({} root)  {:>5} nodes  {:>6} groups  grid 2^-{}  fallback {} tris",
            mesh.name,
            mesh.source_triangles,
            clusters,
            mesh.levels,
            mesh.pages.len(),
            mesh.root_pages(),
            mesh.nodes.len(),
            mesh.group_page_ranges.len(),
            mesh.position_precision,
            mesh.fallback.triangle_count(),
        );
        triangles += mesh.source_triangles;
        pages += mesh.pages.len();
    }
    println!(
        "{} primitives, {:.2} M triangles, {} pages verified; .facet {:.1} MiB, .facet_pages {:.1} MiB",
        meshes.len(),
        triangles as f64 / 1e6,
        pages,
        mib(meta.len() as u64),
        mib(streaming.len() as u64),
    );
    Ok(())
}

fn bytemuck_words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}
