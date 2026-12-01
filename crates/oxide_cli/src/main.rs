//! `oxide`: la riga di comando dell'engine.
//!
//! ```text
//! oxide new <cartella> [--name <nome>]
//! oxide scan    [--project <cartella>]
//! oxide import  [--project <cartella>] [--force] [--quality ultrafast|veryfast|fast|basic|slow|veryslow]
//! oxide assets  [--project <cartella>] [--json]
//! oxide deps <percorso in Content> [--project <cartella>]
//! oxide pack    [--project <cartella>] [--out <file.oxpak>]
//! oxide package [--project <cartella>] [--game <cartella o Cargo.toml>] [--no-zip]
//! oxide editor  <metodo> [<json> | chiave=valore …]   (vedi `editor.rs`)
//! ```

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, bail};
use oxide_build::package::{PackageOptions, package};
use oxide_import::import::Quality;
use oxide_import::package::PACK_EXTENSION;
use oxide_import::{ImportOptions, OxpakPackager, import, pack_project};
use oxide_project::{AssetDatabase, Project, ScanReport};

mod editor;

fn main() {
    if let Err(error) = run() {
        eprintln!("errore: {error:#}");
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
                    "force" | "json" | "no-zip" => None,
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

fn run() -> anyhow::Result<()> {
    let mut raw = std::env::args().skip(1);
    let Some(command) = raw.next() else {
        println!("{}", include_str!("usage.txt"));
        return Ok(());
    };
    // I parametri di `editor` sono JSON o chiave=valore: niente parsing dei flag.
    if command == "editor" {
        return editor::run(raw.collect());
    }
    let args = Args::parse(raw);
    match command.as_str() {
        "new" => {
            let dir = args.positional.first().context("manca la cartella del progetto")?;
            let dir = PathBuf::from(dir);
            let name = match args.value("name") {
                Some(name) => name.to_owned(),
                None => dir
                    .file_name()
                    .context("nome del progetto non ricavabile")?
                    .to_string_lossy()
                    .into_owned(),
            };
            let project = Project::create(&dir, &name)?;
            println!("progetto «{name}» creato in {}", project.root.display());
        }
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
            let report = import(&project, &db, &import_options(&args)?)?;
            for warning in &report.warnings {
                println!("attenzione: {warning}");
            }
            for (path, merge) in &report.lights_merged {
                println!(
                    "luci: {path}: {} luci puntiformi accorpate in {} (celle da {} m)",
                    merge.before, merge.after, merge.cell
                );
            }
            println!(
                "import: {} texture processate, {} dalla cache, {} non referenziate saltate, {} glTF, {} luci spente rimosse",
                report.textures_processed,
                report.textures_cached,
                report.textures_unreferenced,
                report.gltf_processed,
                report.lights_removed,
            );
            println!(
                "        sorgenti lette {:.1} MiB, processati {:.1} MiB, texture {:.1} s, totale {:.1} s",
                mib(report.source_bytes),
                mib(report.output_bytes),
                report.texture_time.as_secs_f64(),
                report.total_time.as_secs_f64(),
            );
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
                    println!("{kind:?}: {count} file, {:.1} MiB", mib(bytes));
                }
            }
        }
        "deps" => {
            let project = args.project()?;
            let path = args.positional.first().context("manca il percorso dell'asset")?;
            let db = AssetDatabase::load(&project);
            let record = db.by_path(path).context("asset non presente nel database")?;
            let closure = db.closure([record.guid]);
            let total: u64 = closure.iter().filter_map(|g| db.get(*g)).map(|r| r.size).sum();
            for guid in &closure {
                let dep = db.get(*guid).unwrap();
                println!("{}  {}", dep.guid, dep.path);
            }
            println!("{} asset, {:.1} MiB di sorgenti", closure.len(), mib(total));
            for user in db.dependents(record.guid) {
                println!("usato da: {}", db.get(user).unwrap().path);
            }
        }
        "pack" => {
            let project = args.project()?;
            let out = args.value("out").map(PathBuf::from).unwrap_or_else(|| {
                project.output_dir().join(format!("{}.{PACK_EXTENSION}", project.config.project.name))
            });
            let summary = pack_project(&project, &out, &import_options(&args)?)?;
            for warning in &summary.warnings {
                println!("attenzione: {warning}");
            }
            println!(
                "pack: {} voci, {:.1} MiB in {} ({} asset nella chiusura, {} esclusi), import {:.1} s, scrittura {:.1} s",
                summary.stats.entries,
                mib(summary.stats.file_size),
                out.display(),
                summary.closure,
                summary.excluded,
                summary.import_time.as_secs_f64(),
                summary.write_time.as_secs_f64(),
            );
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
                import: import_options(&args)?,
            };
            let report = package(PackageOptions {
                out_dir: Some(project.output_dir()),
                zip: !args.flag("no-zip"),
                assets: Some(Box::new(packager)),
                ..PackageOptions::new(manifest)
            })?;
            println!("{} {}", report.product.name, report.product.version);
            println!("  cartella   {} ({:.1} MiB)", report.dist_dir.display(), mib(report.sizes.dist_dir));
            println!("  eseguibile {} ({:.1} MiB)", report.executable.display(), mib(report.sizes.executable));
            if let (Some(zip), Some(size)) = (&report.zip, report.sizes.zip) {
                println!("  zip        {} ({:.1} MiB)", zip.display(), mib(size));
            }
            println!("  asset      {}", report.assets.summary);
            println!("  tempo      {:.0} s", report.timings.total_s);
        }
        other => bail!("comando sconosciuto: {other}"),
    }
    Ok(())
}

fn import_options(args: &Args) -> anyhow::Result<ImportOptions> {
    Ok(ImportOptions {
        quality: parse_quality(args.value("quality").unwrap_or("basic"))?,
        force: args.flag("force"),
    })
}

/// Il crate del gioco: l'unico `Source/*/Cargo.toml` del progetto.
fn find_game_manifest(project: &Project) -> anyhow::Result<PathBuf> {
    let source = project.root.join("Source");
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&source) {
        for entry in entries.flatten() {
            let manifest = entry.path().join("Cargo.toml");
            if manifest.is_file() {
                found.push(manifest);
            }
        }
    }
    match found.len() {
        1 => Ok(found.pop().unwrap()),
        0 => bail!("nessun crate di gioco in {}: indica --game", source.display()),
        _ => bail!("più crate in {}: indica --game", source.display()),
    }
}

fn print_scan(report: &ScanReport, seconds: f64) {
    println!(
        "scan: {} nuovi, {} modificati, {} spostati, {} rimossi, {} invariati ({:.1} MiB letti, {seconds:.2} s)",
        report.added.len(),
        report.changed.len(),
        report.moved.len(),
        report.removed.len(),
        report.unchanged,
        mib(report.hashed_bytes),
    );
    for (from, to) in &report.moved {
        println!("  spostato: {from} -> {to}");
    }
    for path in &report.regenerated_guid {
        println!("  GUID duplicato rigenerato: {path}");
    }
}

fn parse_quality(text: &str) -> anyhow::Result<Quality> {
    use Quality::*;
    Ok(match text.to_ascii_lowercase().as_str() {
        "ultrafast" => UltraFast,
        "veryfast" => VeryFast,
        "fast" => Fast,
        "basic" => Basic,
        "slow" => Slow,
        "veryslow" => VerySlow,
        other => bail!("qualità sconosciuta: {other}"),
    })
}

fn serde_json_string(db: &AssetDatabase) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(db)?)
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
