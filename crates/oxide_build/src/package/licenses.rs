//! Third-party licenses, taken from `cargo metadata`.
//!
//! It does the essential work of `cargo about` without needing an external
//! tool: it walks the graph of the game's *normal* dependencies for the
//! Windows target (build and dev dependencies and proc-macros do not
//! end up in the executable), collects the SPDX expression of each crate and the
//! license files the crate publishes (`LICENSE*`, `COPYING*`, `NOTICE*`…),
//! and writes a single `THIRD_PARTY_LICENSES.txt` with the deduplicated texts. Of the crates of
//! the engine it takes the `NOTICE*` files: what they adapt from code of others.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use super::cargo::GamePackage;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Resolve,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<String>,
    repository: Option<String>,
    manifest_path: PathBuf,
    /// `None` for local packages (path), that is the engine and the game.
    source: Option<String>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LicenseReport {
    /// Third-party crates included.
    pub crates: usize,
    /// SPDX expression → number of crates.
    pub by_license: BTreeMap<String, usize>,
    /// Crates without license files of their own: for them the standard text
    /// of the declared license applies.
    pub without_text: Vec<String>,
    pub without_license: Vec<String>,
}

/// Writes the licenses file and returns the summary.
pub fn write_third_party(game: &GamePackage, target: &str, product: &str, out: &Path) -> anyhow::Result<LicenseReport> {
    let mut command = Command::new(std::env::var_os("CARGO").map(std::path::PathBuf::from).unwrap_or_else(oxide_devloop::cargo::cargo_program));
    oxide_devloop::cargo::no_console_window(&mut command);
    let output = command
        .current_dir(&game.dir)
        .args(["metadata", "--format-version", "1", "--filter-platform", target, "--manifest-path"])
        .arg(&game.manifest_path)
        .stderr(Stdio::inherit())
        .output()
        .context("cannot start cargo metadata")?;
    if !output.status.success() {
        bail!("cargo metadata failed");
    }
    let meta: Metadata = serde_json::from_slice(&output.stdout).context("cannot read the output of cargo metadata")?;
    let (text, report) = render(&meta, &game.id, product)?;
    std::fs::write(out, text).with_context(|| format!("cannot write {}", out.display()))?;
    Ok(report)
}

fn render(meta: &Metadata, root: &str, product: &str) -> anyhow::Result<(String, LicenseReport)> {
    let packages: HashMap<&str, &Package> = meta.packages.iter().map(|p| (p.id.as_str(), p)).collect();
    let nodes: HashMap<&str, &Node> = meta.resolve.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // Graph walk: only "normal" edges, without entering proc-macros.
    let mut shipped: BTreeSet<&str> = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let Some(node) = nodes.get(id) else { continue };
        for dep in &node.deps {
            let normal = dep.dep_kinds.iter().any(|k| k.kind.is_none());
            let Some(pkg) = packages.get(dep.pkg.as_str()) else { continue };
            let proc_macro = pkg.targets.iter().any(|t| t.kind.iter().any(|k| k == "proc-macro"));
            if normal && !proc_macro && shipped.insert(dep.pkg.as_str()) {
                stack.push(dep.pkg.as_str());
            }
        }
    }

    let mut report = LicenseReport::default();
    let mut engine = Vec::new();
    let mut by_license: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Text → crates that publish it. Many crates share the same text.
    let mut texts: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();

    let mut sorted: Vec<&Package> = shipped.iter().map(|id| packages[id]).collect();
    sorted.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    for pkg in sorted {
        let label = format!("{} {}", pkg.name, pkg.version);
        if pkg.source.is_none() {
            engine.push(format!("{label} ({})", pkg.license.as_deref().unwrap_or("license not stated")));
            add_texts(&mut texts, &label, license_files(pkg).into_iter().filter(|file| is_notice(file)));
            continue;
        }
        report.crates += 1;
        let license = match &pkg.license {
            Some(l) => l.clone(),
            None if pkg.license_file.is_some() => "see text".to_owned(),
            None => {
                report.without_license.push(label.clone());
                "NOT STATED".to_owned()
            }
        };
        let entry = match &pkg.repository {
            Some(repo) => format!("{label} <{repo}>"),
            None => label.clone(),
        };
        by_license.entry(license).or_default().push(entry);

        let files = license_files(pkg);
        if files.is_empty() {
            report.without_text.push(label.clone());
        }
        add_texts(&mut texts, &label, files);
    }
    report.by_license = by_license.iter().map(|(k, v)| (k.clone(), v.len())).collect();

    let mut out = String::new();
    let rule = "=".repeat(78);
    let _ = writeln!(out, "{product}: third-party component licenses");
    let _ = writeln!(out, "{rule}\n");
    let _ = writeln!(
        out,
        "This program includes {} open source components (Rust crates).\n\
         Below are the list by license and the license texts as published by\n\
         each component.\n",
        report.crates
    );
    let _ = writeln!(out, "SUMMARY BY LICENSE\n{}", "-".repeat(78));
    for (license, crates) in &by_license {
        let _ = writeln!(out, "\n{license} ({}):", crates.len());
        for c in crates {
            let _ = writeln!(out, "  {c}");
        }
    }
    if !report.without_text.is_empty() {
        let _ = writeln!(
            out,
            "\nThese components do not include their own license file: the standard text\n\
             of the declared license applies, reproduced below when another component\n\
             publishes it:\n  {}",
            report.without_text.join("\n  ")
        );
    }
    if !engine.is_empty() {
        let _ = writeln!(out, "\nComponents of OxideEngine and of the game:\n  {}", engine.join("\n  "));
    }
    let _ = writeln!(out, "\n\nLICENSE TEXTS\n{}", "-".repeat(78));
    for (text, (file, users)) in &texts {
        let _ = writeln!(out, "\n{rule}\n{file} — used by: {}\n{rule}\n\n{text}\n", users.join(", "));
    }
    Ok((out, report))
}

/// Adds the texts that the crate `label` publishes.
fn add_texts(texts: &mut BTreeMap<String, (String, Vec<String>)>, label: &str, files: impl IntoIterator<Item = PathBuf>) {
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let text = text.replace("\r\n", "\n").trim().to_owned();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        texts.entry(text).or_insert_with(|| (name, Vec::new())).1.push(label.to_owned());
    }
}

fn is_notice(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name.to_string_lossy().to_ascii_uppercase().starts_with("NOTICE"))
}

/// The license files of a crate: `license-file` from the manifest plus those with
/// conventional names in the package root.
fn license_files(pkg: &Package) -> Vec<PathBuf> {
    let dir = pkg.manifest_path.parent().unwrap();
    let mut files = BTreeSet::new();
    if let Some(file) = &pkg.license_file {
        let path = dir.join(file);
        if path.is_file() {
            files.insert(path);
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            let conventional = ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT"]
                .iter()
                .any(|p| name.starts_with(p));
            if conventional && entry.path().is_file() {
                files.insert(entry.path());
            }
        }
    }
    files.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(id: &str, kind: &str, source: Option<&str>) -> Package {
        Package {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            license: Some("MIT".into()),
            license_file: None,
            repository: None,
            manifest_path: PathBuf::from("Z:/does/not/exist/Cargo.toml"),
            source: source.map(Into::into),
            targets: vec![Target { kind: vec![kind.into()] }],
        }
    }

    fn dep(pkg: &str, kind: Option<&str>) -> NodeDep {
        NodeDep { pkg: pkg.into(), dep_kinds: vec![DepKind { kind: kind.map(Into::into) }] }
    }

    #[test]
    fn only_dependencies_that_end_up_in_the_binary() {
        let reg = Some("registry+https://github.com/rust-lang/crates.io-index");
        let meta = Metadata {
            packages: vec![
                pkg("game", "bin", None),
                pkg("lib", "lib", reg),
                pkg("derive", "proc-macro", reg),
                pkg("syn", "lib", reg),
                pkg("cc", "lib", reg),
                pkg("engine", "lib", None),
            ],
            resolve: Resolve {
                nodes: vec![
                    Node {
                        id: "game".into(),
                        deps: vec![dep("lib", None), dep("derive", None), dep("cc", Some("build")), dep("engine", None)],
                    },
                    Node { id: "derive".into(), deps: vec![dep("syn", None)] },
                ],
            },
        };
        let (text, report) = render(&meta, "game", "Game").unwrap();
        assert_eq!(report.crates, 1, "only lib: no proc-macro, syn, cc");
        assert_eq!(report.without_text, ["lib 1.0.0"]);
        assert!(text.contains("engine 1.0.0 (MIT)"));
        assert!(!text.contains("syn"));
    }

    /// Code of others inside a crate of the engine: its notice goes with the game.
    #[test]
    fn the_notices_of_the_engine_are_there() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide_render/Cargo.toml");
        let engine = Package { manifest_path: manifest, ..pkg("engine", "lib", None) };
        let node = Node { id: "game".into(), deps: vec![dep("engine", None)] };
        let meta = Metadata { packages: vec![pkg("game", "bin", None), engine], resolve: Resolve { nodes: vec![node] } };
        let (text, report) = render(&meta, "game", "Game").unwrap();
        assert_eq!(report.crates, 0);
        assert!(text.contains("NOTICE.md — used by: engine 1.0.0"));
        assert!(text.contains("Permission is hereby granted"));
    }
}
