//! `oxide tarsia`: checks, state and patch graphs, graph edits and
//! `.ox` -> `.oxbc` compilation from the command line.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use oxide_project::Project;
use oxide_tarsia::diagnostic::Severity;
use oxide_tarsia::ide::IdeAnalysis;
use oxide_tarsia::patch_graph::{GraphEdit, LIBRARY, PatchGraph};
use oxide_tarsia::project::TarsiaProject;
use oxide_tarsia::span::{FileId, LineIndex};
use oxide_tarsia::types::WorldSchema;
use serde_json::json;

pub struct TarsiaArgs<'a> {
    pub positional: &'a [String],
    pub project: Option<&'a str>,
    pub json: bool,
    pub patch: Option<&'a str>,
    pub dry_run: bool,
}

pub fn run(args: TarsiaArgs<'_>) -> anyhow::Result<()> {
    let Some(cmd) = args.positional.first() else {
        bail!("usage: oxide tarsia check|graph|nodes|edit|pack …");
    };
    match cmd.as_str() {
        "check" => check(args.positional.get(1).map(PathBuf::from), args.project, args.json),
        "graph" => {
            let file = args.positional.get(1).map(PathBuf::from).context("missing .ox file")?;
            graph(&file, args.patch, args.json)
        }
        "nodes" => nodes(args.json),
        "edit" => {
            let file = args.positional.get(1).map(PathBuf::from).context("missing .ox file")?;
            edit(&file, &args.positional[2..], args.patch, args.dry_run)
        }
        "pack" => {
            let out = args.positional.get(1).map(PathBuf::from).context("missing output .oxbc path")?;
            pack(&out, args.project)
        }
        other => bail!("unknown command 'tarsia {other}': check, graph, nodes, edit, pack"),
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
    let mut root = None;
    match (project_arg, file.as_ref()) {
        (Some(_), _) | (None, None) => {
            let project = open_project(project_arg, file.as_deref())?;
            root = Some((project.root.clone(), project.content_dir()));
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
                root = Some((project.root.clone(), project.content_dir()));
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

    let mut schema = WorldSchema::with_oxide_builtins();
    if let Some((root, content)) = root {
        schema.add_rust_fns(&root);
        schema.add_actors(&content);
    }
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

fn graph(file: &Path, patch: Option<&str>, as_json: bool) -> anyhow::Result<()> {
    let src = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let schema = WorldSchema::with_oxide_builtins();
    let analysis = IdeAnalysis::analyze(FileId(0), &src, &schema);
    let graphs = analysis.state_graphs();
    let patches: Vec<PatchGraph> = PatchGraph::build_all(&src).into_iter().filter(|g| patch.is_none_or(|name| g.patch == name)).collect();
    if let Some(name) = patch
        && patches.is_empty()
    {
        bail!("no patch '{name}' in {}", file.display());
    }

    if as_json {
        let states: Vec<_> = graphs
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
        println!("{}", serde_json::to_string_pretty(&json!({ "states": states, "patches": patches }))?);
    } else {
        for g in &patches {
            print_patch(g);
        }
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

fn print_patch(g: &PatchGraph) {
    println!("patch {}{}", g.patch, if g.persistent { " (@persistent)" } else { "" });
    for node in &g.nodes {
        let mut parts: Vec<String> = Vec::new();
        for prop in &node.props {
            parts.push(format!("{}={}", prop.name, prop.value));
        }
        for pin in &node.inputs {
            match (&pin.source, &pin.value) {
                (Some(source), _) => parts.push(format!("{} <- {source}", pin.name)),
                (None, Some(value)) => parts.push(format!("{}={value}", pin.name)),
                (None, None) => parts.push(pin.name.clone()),
            }
        }
        let op = if node.op.is_empty() { String::new() } else { format!(" [{}]", node.op) };
        println!("  {} {}{op} @({}, {}){}  {}", node.id, node.title.replace('\n', " "), node.pos[0], node.pos[1], if node.placed { "" } else { " auto" }, parts.join(", "));
    }
}

fn nodes(as_json: bool) -> anyhow::Result<()> {
    if as_json {
        let out: Vec<_> = LIBRARY
            .iter()
            .map(|def| {
                json!({
                    "op": def.op,
                    "title": def.title,
                    "category": def.kind.category(),
                    "receiver": def.receiver,
                    "params": def.params.iter().map(|p| json!({ "name": p.name, "default": p.default, "constant": p.prop })).collect::<Vec<_>>(),
                    "code": def.template,
                    "description": def.description,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        let mut category = "";
        for def in LIBRARY {
            if def.kind.category() != category {
                category = def.kind.category();
                println!("{category}");
            }
            println!("  {:<18} {:<18} {}", def.op, def.title, def.description);
        }
    }
    Ok(())
}

/// `key=value` pairs (numbers stay numbers; `into=node,pin` is a pair) or one JSON object.
fn edit_from_args(args: &[String]) -> anyhow::Result<GraphEdit> {
    let joined = args.join(" ");
    let value = if joined.trim_start().starts_with('{') {
        serde_json::from_str(&joined).context("the edit is not valid JSON")?
    } else {
        let mut object = serde_json::Map::new();
        for arg in args {
            let (key, value) = arg.split_once('=').with_context(|| format!("'{arg}' is not key=value"))?;
            let value = match key {
                "into" => {
                    let (node, pin) = value.split_once(',').context("into=<node>,<pin>")?;
                    json!([node, pin])
                }
                "x" | "y" => json!(value.parse::<f64>().with_context(|| format!("{key} must be a number"))?),
                _ => json!(value),
            };
            object.insert(key.to_owned(), value);
        }
        serde_json::Value::Object(object)
    };
    serde_json::from_value(value).context("unknown edit: edit=move|set_value|connect|disconnect|add|remove|rename with its fields (see oxide --help)")
}

fn edit(file: &Path, args: &[String], patch: Option<&str>, dry_run: bool) -> anyhow::Result<()> {
    let edit = edit_from_args(args)?;
    let source = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let outcome = oxide_tarsia::patch_graph::apply(&source, patch, &edit).map_err(anyhow::Error::msg)?;
    if dry_run {
        print!("{}", outcome.text);
        return Ok(());
    }
    if outcome.text != source {
        std::fs::write(file, &outcome.text).with_context(|| format!("writing {}", file.display()))?;
    }
    println!("{}", serde_json::to_string(&json!({ "changed": outcome.text != source, "node": outcome.node }))?);
    Ok(())
}

fn pack(out: &Path, project_arg: Option<&str>) -> anyhow::Result<()> {
    let project = open_project(project_arg, Some(out))?;
    let mut proj = TarsiaProject::new();
    proj.load_dir(&project.content_dir())?;
    let mut schema = WorldSchema::with_oxide_builtins();
    schema.add_rust_fns(&project.root);
    schema.add_actors(&project.content_dir());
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
