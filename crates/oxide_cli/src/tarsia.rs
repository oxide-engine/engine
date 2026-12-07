//! `oxide tarsia`: controllo, grafo degli stati e compilazione `.ox` -> `.oxbc` da CLI.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use oxide_project::Project;
use oxide_tarsia::diagnostic::Severity;
use oxide_tarsia::ide::IdeAnalysis;
use oxide_tarsia::project::TarsiaProject;
use oxide_tarsia::span::{FileId, LineIndex};
use oxide_tarsia::types::WorldSchema;
use serde_json::json;

pub struct TarsiaArgs<'a> {
    pub positional: &'a [String],
    pub project: Option<&'a str>,
    pub json: bool,
}

pub fn run(args: TarsiaArgs<'_>) -> anyhow::Result<()> {
    let Some(cmd) = args.positional.first() else {
        bail!("usage: oxide tarsia check|graph|pack …");
    };
    match cmd.as_str() {
        "check" => check(args.positional.get(1).map(PathBuf::from), args.project, args.json),
        "graph" => {
            let file = args.positional.get(1).map(PathBuf::from).context("missing .ox file")?;
            graph(&file, args.json)
        }
        "pack" => {
            let out = args.positional.get(1).map(PathBuf::from).context("missing output .oxbc path")?;
            pack(&out, args.project)
        }
        other => bail!("unknown command 'tarsia {other}': check, graph, pack"),
    }
}

fn open_project(explicit: Option<&str>, hint: Option<&Path>) -> anyhow::Result<Project> {
    if let Some(dir) = explicit {
        return Project::discover(&PathBuf::from(dir));
    }
    if let Some(file) = hint {
        let start = if file.is_file() { file.parent().unwrap_or(file) } else { file };
        if let Ok(p) = Project::discover(start) {
            return Ok(p);
        }
    }
    Project::discover(&std::env::current_dir()?)
}

fn check(file: Option<PathBuf>, project_arg: Option<&str>, as_json: bool) -> anyhow::Result<()> {
    let mut proj = TarsiaProject::new();
    match (project_arg, file.as_ref()) {
        (Some(_), _) | (None, None) => {
            let project = open_project(project_arg, file.as_deref())?;
            let content_dir = project.content_dir();
            proj.load_dir(&content_dir)?;
            if let Some(f) = file {
                let abs = if f.is_absolute() { f } else { content_dir.join(&f) };
                let rel = abs
                    .strip_prefix(&content_dir)
                    .unwrap_or(&abs)
                    .to_string_lossy()
                    .into_owned();
                let src = std::fs::read_to_string(&abs)
                    .with_context(|| format!("reading {}", abs.display()))?;
                proj.add_or_update(&rel, src);
            }
        }
        (None, Some(f)) => {
            if let Ok(project) = open_project(None, Some(f)) {
                let content_dir = project.content_dir();
                proj.load_dir(&content_dir)?;
                let abs = if f.is_absolute() { f.clone() } else { content_dir.join(f) };
                let rel = abs
                    .strip_prefix(&content_dir)
                    .unwrap_or(&abs)
                    .to_string_lossy()
                    .into_owned();
                let src = std::fs::read_to_string(&abs)
                    .with_context(|| format!("reading {}", abs.display()))?;
                proj.add_or_update(&rel, src);
            } else {
                let src = std::fs::read_to_string(f)
                    .with_context(|| format!("reading {}", f.display()))?;
                proj.add_or_update(&f.to_string_lossy(), src);
            }
        }
    }

    let schema = WorldSchema::with_oxide_builtins();
    let build = proj.check_and_compile(&schema);
    let error_count = build.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();

    if as_json {
        let items: Vec<_> = build
            .diagnostics
            .iter()
            .map(|d| {
                let file_entry = proj.file(d.span.file);
                let path = file_entry.map(|f| f.path.as_str()).unwrap_or("");
                let lc = file_entry
                    .map(|f| LineIndex::new(&f.source).line_col(d.span.start))
                    .unwrap_or_default();
                json!({
                    "file": path,
                    "line": lc.line + 1,
                    "col": lc.col + 1,
                    "severity": format!("{:?}", d.severity),
                    "code": d.code,
                    "message": d.message,
                    "help": d.help,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "files": proj.files().len(),
                "units": build.bytecode.units.len(),
                "errors": error_count,
                "diagnostics": items,
            }))?
        );
    } else {
        for d in &build.diagnostics {
            let file_entry = proj.file(d.span.file);
            let path = file_entry.map(|f| f.path.as_str()).unwrap_or("<unknown>");
            let lc = file_entry
                .map(|f| LineIndex::new(&f.source).line_col(d.span.start))
                .unwrap_or_default();
            println!(
                "{}:{}:{}: {:?}[{}] {}",
                path,
                lc.line + 1,
                lc.col + 1,
                d.severity,
                d.code,
                d.message
            );
        }
        println!(
            "tarsia check: {} file(s), {} unit(s), {} error(s)",
            proj.files().len(),
            build.bytecode.units.len(),
            error_count
        );
    }

    if error_count > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn graph(file: &Path, as_json: bool) -> anyhow::Result<()> {
    let src = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let schema = WorldSchema::with_oxide_builtins();
    let analysis = IdeAnalysis::analyze(FileId(0), &src, &schema);
    let graphs = analysis.state_graphs();

    if as_json {
        let out: Vec<_> = graphs
            .iter()
            .map(|g| {
                json!({
                    "owner": g.owner,
                    "states": g.nodes.iter().map(|n| json!({
                        "name": n.name,
                        "initial": n.is_initial,
                    })).collect::<Vec<_>>(),
                    "transitions": g.edges.iter().map(|e| json!({
                        "from": e.from,
                        "to": e.to,
                        "guard": e.label,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        for g in &graphs {
            println!("{}", g.owner);
            for n in &g.nodes {
                println!("  {}{}", if n.is_initial { "* " } else { "  " }, n.name);
            }
            for e in &g.edges {
                let tag = e.label.as_deref().unwrap_or("become");
                println!("  {} --[{}]--> {}", e.from, tag, e.to);
            }
        }
    }
    Ok(())
}

fn pack(out: &Path, project_arg: Option<&str>) -> anyhow::Result<()> {
    let project = open_project(project_arg, Some(out))?;
    let mut proj = TarsiaProject::new();
    proj.load_dir(&project.content_dir())?;
    let schema = WorldSchema::with_oxide_builtins();
    let build = proj.check_and_compile(&schema);
    let errors = build.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    if errors > 0 {
        bail!("tarsia pack failed with {errors} compilation error(s)");
    }
    let bytes = build.bytecode.to_oxbc_bytes().map_err(anyhow::Error::msg)?;
    std::fs::write(out, &bytes)?;
    println!(
        "tarsia pack: {} unit(s) written to {} ({} bytes)",
        build.bytecode.units.len(),
        out.display(),
        bytes.len()
    );
    Ok(())
}
