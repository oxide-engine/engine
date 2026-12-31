//! `oxide addon`: the add-ons of the editor on this computer (`docs/addons.md`), and the tools
//! to write one. The editors that are open follow what is done here.

use anyhow::{Context as _, Result, bail, ensure};
use oxide_addon_host::fetch::gigabytes;
use oxide_addon_host::store::{pack, read_package};
use oxide_addon_host::{Addon, Staged, Store};
use oxide_protocol::addon::Manifest;
use serde_json::json;
use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64};

pub struct AddonArgs<'a> {
    pub positional: &'a [String],
    pub engine: Result<PathBuf>,
    pub out: Option<&'a str>,
    pub json: bool,
}

const USAGE: &str = "usage: oxide addon list [--json]
       oxide addon install <file.zip | https://…/release.json>
       oxide addon enable | disable | remove <id>
       oxide addon new <folder>            a small add-on that works, to start from
       oxide addon build <folder>          builds it (cargo) and puts the program in the package
       oxide addon link <folder>           uses it from there, while writing it; asks the first time
       oxide addon pack <folder> [--out <file.zip>]
(restart, log, commands: oxide editor addon.restart | addon.log | command.run)";

pub fn run(args: AddonArgs) -> Result<()> {
    let first = args.positional.first().map(String::as_str);
    let second = || args.positional.get(1).map(String::as_str).with_context(|| USAGE);
    match first {
        Some("list") => list(args.json),
        Some("install") => install(second()?),
        Some("enable") => turn(second()?, true),
        Some("disable") => turn(second()?, false),
        Some("remove") => remove(second()?),
        Some("new") => new(Path::new(second()?), &args.engine?),
        Some("build") => build(Path::new(second()?)),
        Some("link") => link(second()?),
        Some("pack") => {
            let folder = package_folder(Path::new(second()?))?;
            let manifest = read_package(&folder)?;
            let name = manifest.id.rsplit('.').next().unwrap_or(&manifest.id);
            let out = args.out.map_or_else(|| PathBuf::from(format!("{name}-{}.zip", manifest.version)), PathBuf::from);
            pack(&folder, &out)?;
            let sha256 = oxide_addon_host::download::checksum(&out)?;
            let size = std::fs::metadata(&out)?.len();
            println!("{} ({})", std::path::absolute(&out)?.display(), gigabytes(size));
            println!("For the release.json of `update` and of `oxide addon install`:");
            let file = out.file_name().unwrap_or_default().to_string_lossy();
            println!("{}", serde_json::to_string_pretty(&json!({ "id": manifest.id, "version": manifest.version, "api": manifest.api, "file": file, "size": size, "sha256": sha256 }))?);
            Ok(())
        }
        _ => bail!(USAGE),
    }
}

/// The folder with the manifest: the one given, or `package` in it.
fn package_folder(folder: &Path) -> Result<PathBuf> {
    let inside = folder.join("package");
    if read_package(folder).is_err() && inside.is_dir() {
        return Ok(inside);
    }
    Ok(folder.to_owned())
}

fn state(addon: &Addon) -> String {
    match (&addon.manifest, addon.entry.enabled) {
        (Err(error), _) => format!("cannot be used: {error}"),
        (_, true) => "on".into(),
        (_, false) => "off".into(),
    }
}

fn list(json: bool) -> Result<()> {
    let addons = Store::of_user()?.list()?;
    if json {
        let rows: Vec<_> = addons
            .iter()
            .map(|addon| json!({ "id": addon.id, "name": addon.name(), "version": addon.manifest.as_ref().ok().map(|manifest| &manifest.version), "enabled": addon.entry.enabled, "folder": addon.folder, "linked": addon.is_linked(), "error": addon.manifest.as_ref().err() }))
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if addons.is_empty() {
        println!("no add-ons on this computer");
    }
    for addon in &addons {
        let version = addon.manifest.as_ref().map_or("-", |manifest| manifest.version.as_str());
        println!("{:<36} {version:<10} {}{}", addon.id, state(addon), if addon.is_linked() { format!("  ({})", addon.folder.display()) } else { String::new() });
    }
    Ok(())
}

/// A question that only a person at the keyboard can answer; `or`: where else they find it, in
/// the editor.
fn ask(question: &str, or: &str) -> Result<bool> {
    ensure!(std::io::stdin().is_terminal(), "this is a question for a person: run it in a terminal, or use {or} in the editor");
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn install(from: &str) -> Result<()> {
    let store = Store::of_user()?;
    let staged = if from.contains("://") {
        println!("downloading…");
        store.prepare_address(from, &AtomicU64::new(0), &AtomicBool::new(false))?
    } else {
        store.prepare_zip(Path::new(from), &std::path::absolute(from)?.to_string_lossy())?
    };
    describe(&staged);
    if !ask("Install it?", "Edit > Add-ons > Install")? {
        bail!("not installed");
    }
    let addon = store.install(staged)?;
    println!("{} is installed", addon.name());
    Ok(())
}

/// Uses a folder as it is. It turns on a program, as an install does, and asks the same: the
/// first time only, for who builds it and links it again all day.
fn link(from: &str) -> Result<()> {
    let store = Store::of_user()?;
    let folder = std::path::absolute(package_folder(Path::new(from))?)?;
    let manifest = read_package(&folder)?;
    if !store.is_linked_to(&manifest.id, &folder)? {
        describe_manifest(&manifest);
        println!("  used from {}", folder.display());
        if let Ok(now) = store.get(&manifest.id) {
            println!("  it takes the place of the one in {}", now.folder.display());
        }
        warn();
        if !ask("Use it from there?", "Edit > Add-ons > Install > Use a Folder, While Writing One")? {
            bail!("not linked");
        }
    }
    let addon = store.link(&folder)?;
    println!("{} is used from {}", addon.name(), addon.folder.display());
    if !folder.join(&manifest.program).is_file() {
        println!("its program is not built yet: oxide addon build {from}");
    }
    Ok(())
}

fn describe_manifest(manifest: &Manifest) {
    println!("{} {}, by {}", manifest.name, manifest.version, if manifest.publisher.is_empty() { "an unknown publisher" } else { &manifest.publisher });
    if !manifest.description.is_empty() {
        println!("  {}", manifest.description);
    }
}

fn warn() {
    println!("An add-on is a program that runs with your rights: it can read your files, use the");
    println!("network and start other programs. Install only those of people you trust.");
}

fn describe(staged: &Staged) {
    describe_manifest(&staged.manifest);
    println!("  from {} ({})", staged.origin, gigabytes(staged.size()));
    if let Some(version) = &staged.replaces {
        println!("  it takes the place of {version}");
    }
    if let Some(license) = staged.license() {
        println!("\n{license}\n");
    }
    warn();
}

fn turn(id: &str, on: bool) -> Result<()> {
    Store::of_user()?.set_enabled(id, on)?;
    println!("{id} is {}", if on { "on" } else { "off" });
    Ok(())
}

fn remove(id: &str) -> Result<()> {
    let store = Store::of_user()?;
    let addon = store.get(id)?;
    let size = store.data_size(id);
    if !ask(&format!("Remove {}?", addon.name()), "Edit > Add-ons > Remove")? {
        bail!("not removed");
    }
    let data = size > 0 && ask(&format!("Its data takes {} (models, caches, settings) in {}. Remove it too?", gigabytes(size), store.data_folder(id).display()), "Edit > Add-ons > Remove")?;
    store.remove(id, data || size == 0)?;
    println!("{} was removed", addon.name());
    Ok(())
}

/// Builds the program and puts it where the manifest says. An editor that uses the folder
/// starts it again by itself.
fn build(folder: &Path) -> Result<()> {
    let package = package_folder(folder)?;
    let manifest = read_package(&package)?;
    let cargo = folder.join("Cargo.toml");
    ensure!(cargo.is_file(), "{} has no Cargo.toml: build its program your way, into {}", folder.display(), package.join(&manifest.program).display());
    let program = Path::new(&manifest.program);
    let name = program.file_stem().context("the program has no name")?.to_string_lossy().into_owned();
    let output = Command::new("cargo")
        .args(["build", "--release", "--message-format=json-render-diagnostics", "--bin", &name, "--manifest-path"])
        .arg(&cargo)
        .stderr(std::process::Stdio::inherit())
        .output()
        .context("cannot run cargo")?;
    ensure!(output.status.success(), "the build failed");
    let built = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|message| message.get("executable")?.as_str().map(PathBuf::from))
        .last()
        .context("cargo built no program")?;
    let place = package.join(program);
    if let Some(parent) = place.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(&built, &place).with_context(|| format!("cannot write {}", place.display()))?;
    println!("{}", place.display());
    Ok(())
}

/// The sample of the engine with another name.
fn new(folder: &Path, engine: &Path) -> Result<()> {
    ensure!(!folder.exists() || std::fs::read_dir(folder)?.next().is_none(), "{} is not empty", folder.display());
    let name = std::path::absolute(folder)?.file_name().context("the folder has no name")?.to_string_lossy().into_owned();
    let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let id = id.trim_matches('_').to_owned();
    ensure!(oxide_protocol::addon::is_id(&id), "\"{name}\" cannot be the name of an add-on: it must start with a letter");
    let sample = |file: &str| {
        let text = match file {
            "main" => include_str!("../../../samples/addon_sway/src/main.rs"),
            "manifest" => include_str!("../../../samples/addon_sway/package/Sway.oxideplugin"),
            _ => include_str!("../../../samples/addon_sway/package/icons/sway.svg"),
        };
        text.replace("\r\n", "\n")
    };
    let manifest = sample("manifest")
        .replace("id = \"oxide.sway\"", &format!("id = \"mine.{id}\""))
        .replacen("name = \"Sway\"", &format!("name = \"{name}\""), 1)
        .replace("publisher = \"OxideEngine\"", "publisher = \"\"")
        .replace("bin/sway.exe", &format!("bin/{id}.exe"));
    let engine = std::path::absolute(engine)?.to_string_lossy().replace('\\', "/");
    let cargo = format!(
        "[package]\nname = \"{id}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n[dependencies]\n# From the engine: it needs neither Bevy nor the editor.\noxide_addon = {{ path = \"{engine}/crates/oxide_addon\" }}\n"
    );
    let files = [
        ("Cargo.toml".to_owned(), cargo),
        (".gitignore".to_owned(), "/target\n/package/bin\n".to_owned()),
        ("src/main.rs".to_owned(), sample("main")),
        (format!("package/{name}.oxideplugin"), manifest),
        ("package/icons/sway.svg".to_owned(), sample("icon")),
    ];
    for (file, text) in files {
        let path = folder.join(file);
        std::fs::create_dir_all(path.parent().context("no folder")?)?;
        std::fs::write(path, text)?;
    }
    read_package(&folder.join("package"))?;
    println!("{} is ready:", folder.display());
    println!("  oxide addon build {0}\n  oxide addon link {0}", folder.display());
    println!("`link` asks you, the first time: an add-on is a program. An agent cannot answer: in the editor it is Edit > Add-ons > Install > Use a Folder, While Writing One.");
    println!("Then open the editor: Window > Sway. Change src/main.rs, build again: it starts again by itself.");
    Ok(())
}
