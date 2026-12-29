//! `oxide material`: graph materials from the command line, without the editor
//! or the game open.
//!
//! ```text
//! oxide material new <file.oxmat | file.oxmatfn>
//! oxide material new <file.oxmatinst> --parent <path in Content>
//! oxide material check <file> [--project <folder>] [--json]
//! oxide material wesl <file> [--project <folder>] [--body]
//! oxide material nodes [--json | --markdown]
//! oxide material examples <Content folder> [--force]
//! ```
//!
//! `check` validates and compiles: it prints errors and warnings with the node, the
//! exposed parameters, the textures and the estimated cost of the pixel shader
//! (`oxide_render::shader_cost`, the number of the Shader Complexity view), and
//! exits with 1 if there are errors. Material
//! functions and the parents of instances are looked for in the project's `Content`
//! (the one that contains the file, or `--project`).

use anyhow::{Context, bail};
use oxide_render::material_graph::core::codegen::{CompileOptions, Severity, compile, validate};
use oxide_render::material_graph::core::examples;
use oxide_render::material_graph::core::instance::{self, MaterialInstance};
use oxide_render::material_graph::core::nodes::{self, PinDefault, PinKind};
use oxide_render::material_graph::core::{GraphKind, MaterialGraph};
use serde_json::json;
use std::path::{Path, PathBuf};

pub struct MaterialArgs<'a> {
    pub positional: &'a [String],
    pub project: Option<&'a str>,
    pub parent: Option<&'a str>,
    pub json: bool,
    pub markdown: bool,
    pub body: bool,
    pub force: bool,
}

pub fn run(args: MaterialArgs<'_>) -> anyhow::Result<()> {
    let Some(command) = args.positional.first() else {
        bail!("usage: oxide material new|check|wesl|nodes|examples …");
    };
    let file = || args.positional.get(1).map(PathBuf::from).context("missing file");
    match command.as_str() {
        "new" => new(&file()?, args.parent),
        "check" => check(&file()?, args.project, args.json),
        "wesl" => wesl(&file()?, args.project, args.body),
        "nodes" => {
            node_list(args.json, args.markdown);
            Ok(())
        }
        "examples" => write_examples(&file()?, args.force),
        other => bail!("unknown command 'material {other}': new, check, wesl, nodes, examples"),
    }
}

fn extension(file: &Path) -> String {
    file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn new(file: &Path, parent: Option<&str>) -> anyhow::Result<()> {
    if file.exists() {
        bail!("{} already exists", file.display());
    }
    let text = match extension(file).as_str() {
        "oxmat" => MaterialGraph::new_material().to_ron(),
        "oxmatfn" => MaterialGraph::new_function().to_ron(),
        "oxmatinst" => MaterialInstance::new(parent.context("an instance needs --parent <material in Content>")?).to_ron(),
        other => bail!("unknown extension '{other}': .oxmat, .oxmatfn or .oxmatinst"),
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, text)?;
    println!("created {}", file.display());
    Ok(())
}

/// The `Content` folder to look for functions and parents in.
fn content_dir(file: &Path, project: Option<&str>) -> PathBuf {
    let start = project.map(PathBuf::from).or_else(|| file.parent().map(Path::to_path_buf)).unwrap_or_default();
    match oxide_project::Project::discover(&start) {
        Ok(project) => project.content_dir(),
        // Outside a project: the nearest "Content" folder, or the file's own.
        Err(_) => start
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "Content"))
            .map(Path::to_path_buf)
            .unwrap_or(start),
    }
}

struct Loaded {
    graph: MaterialGraph,
    options: CompileOptions,
    content: PathBuf,
    /// The chain of instances, if the file is an instance.
    chain: Vec<String>,
}

fn load(file: &Path, project: Option<&str>) -> anyhow::Result<Loaded> {
    let content = content_dir(file, project);
    let read_graph = |path: &Path| -> anyhow::Result<MaterialGraph> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        MaterialGraph::from_ron(&text).with_context(|| path.display().to_string())
    };
    if extension(file) != "oxmatinst" {
        return Ok(Loaded { graph: read_graph(file)?, options: CompileOptions::default(), content, chain: Vec::new() });
    }
    let relative = file.strip_prefix(&content).unwrap_or(file).to_string_lossy().replace('\\', "/");
    let read_instance = |path: &str| std::fs::read_to_string(content.join(path)).ok().and_then(|text| MaterialInstance::from_ron(&text).ok());
    // The file itself may be outside Content: it is read from its own path.
    let own = MaterialInstance::from_ron(&std::fs::read_to_string(file)?).with_context(|| file.display().to_string())?;
    let load_instance = |path: &str| if path == relative { Some(own.clone()) } else { read_instance(path) };
    let resolved = instance::resolve(&relative, &load_instance).with_context(|| file.display().to_string())?;
    let graph = read_graph(&content.join(&resolved.graph))?;
    let options = CompileOptions { static_overrides: instance::static_overrides(&graph, &resolved.overrides), ..Default::default() };
    Ok(Loaded { graph, options, content, chain: resolved.chain })
}

fn library(content: &Path) -> impl Fn(&str) -> Option<MaterialGraph> + '_ {
    move |path: &str| std::fs::read_to_string(content.join(path)).ok().and_then(|text| MaterialGraph::from_ron(&text).ok())
}

fn check(file: &Path, project: Option<&str>, as_json: bool) -> anyhow::Result<()> {
    let loaded = load(file, project)?;
    let functions = library(&loaded.content);
    let validation = validate(&loaded.graph, &functions);
    let compiled = match loaded.graph.kind {
        GraphKind::Material => compile(&loaded.graph, &functions, &loaded.options).ok(),
        GraphKind::Function => None,
    };
    let errors = validation.diagnostics.iter().filter(|d| d.severity == Severity::Error).count();
    // The estimated cost of the pixel shader, as the Shader Complexity view shows it.
    let cost = compiled.as_ref().map(oxide_render::shader_cost::graph_cost);
    let node_title = |id| {
        loaded.graph.node(id).map(|node| nodes::find(&node.kind).map_or(node.kind.clone(), |def| def.title.to_owned())).unwrap_or_default()
    };
    if as_json {
        let report = json!({
            "file": file.display().to_string(),
            "kind": match loaded.graph.kind { GraphKind::Material => "material", GraphKind::Function => "function" },
            "ok": errors == 0,
            "nodes": loaded.graph.nodes.len(),
            "links": loaded.graph.links.len(),
            "diagnostics": validation.diagnostics.iter().map(|d| json!({
                "node": d.node.map(|n| n.0),
                "node_title": d.node.map(node_title),
                "pin": d.pin,
                "error": d.severity == Severity::Error,
                "message": d.message,
            })).collect::<Vec<_>>(),
            "parameters": loaded.graph.parameters().iter().map(|p| json!({
                "name": p.name, "group": p.group, "static": p.is_static,
                "type": p.default.pin_type().map(|t| t.label()),
            })).collect::<Vec<_>>(),
            "shader": compiled.as_ref().map(|c| json!({
                "hash": format!("{:016x}", c.hash),
                "bytes": c.wesl.len(),
                "parameters": c.params.len(),
                "textures": c.textures.iter().map(|t| json!({ "slot": t.slot, "parameter": t.param, "path": t.path })).collect::<Vec<_>>(),
                "world_position_offset": c.uses_offset,
                "displacement": c.uses_displacement.then(|| json!({
                    "magnitude": c.settings.displacement_magnitude,
                    "center": c.settings.displacement_center,
                    "tessellation_edge": c.settings.tessellation_edge,
                    "distance": c.settings.displacement_distance,
                })),
                "blend": c.settings.blend.label(),
                "shading": c.settings.shading.label(),
                "two_sided": c.settings.two_sided,
                "weather": c.settings.weather.label(),
            })),
            "cost": cost.as_ref().map(|cost| match cost {
                Ok(cost) => json!({
                    "total": cost.total().round(),
                    "instructions": cost.instructions.round(),
                    "texture_samples": cost.texture_samples.round(),
                    "scale": oxide_render::shader_cost::COST_SCALE,
                    "fraction": cost.normalized(),
                }),
                Err(error) => json!({ "error": error }),
            }),
            "instance_chain": loaded.chain,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}: {} nodes, {} links", file.display(), loaded.graph.nodes.len(), loaded.graph.links.len());
        if !loaded.chain.is_empty() {
            println!("instance of: {}", loaded.chain[1..].join(" → "));
        }
        for diagnostic in &validation.diagnostics {
            let level = if diagnostic.severity == Severity::Error { "error" } else { "warning" };
            match diagnostic.node {
                Some(node) => println!("{level}: node {node} ({}): {}", node_title(node), diagnostic.message),
                None => println!("{level}: {}", diagnostic.message),
            }
        }
        for parameter in loaded.graph.parameters() {
            let kind = parameter.default.pin_type().map_or("?", |t| t.label());
            let group = if parameter.group.is_empty() { String::new() } else { format!(" [{}]", parameter.group) };
            println!("parameter: {}{group}: {kind}{}", parameter.name, if parameter.is_static { " (static)" } else { "" });
        }
        if let Some(compiled) = &compiled {
            println!(
                "shader: {:016x}, {} bytes of WESL, {} parameters, {} textures, {}, {}{}{}{}",
                compiled.hash,
                compiled.wesl.len(),
                compiled.params.len(),
                compiled.textures.len(),
                compiled.settings.blend.label(),
                compiled.settings.shading.label(),
                if compiled.settings.two_sided { ", two-sided" } else { "" },
                if compiled.uses_offset { ", world position offset" } else { "" },
                if compiled.uses_displacement { ", displacement" } else { "" },
            );
        }
        match &cost {
            Some(Ok(cost)) => println!(
                "cost: {:.0} ({:.0} instructions, {:.0} texture samples; {:.0}% of the Shader Complexity scale, an estimate)",
                cost.total(),
                cost.instructions,
                cost.texture_samples,
                cost.normalized() * 100.0
            ),
            Some(Err(error)) => println!("cost: not measured: {error}"),
            None => {}
        }
        println!("{}", if errors == 0 { "ok".to_owned() } else { format!("{errors} errors") });
    }
    if errors > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn wesl(file: &Path, project: Option<&str>, body: bool) -> anyhow::Result<()> {
    let loaded = load(file, project)?;
    let functions = library(&loaded.content);
    match compile(&loaded.graph, &functions, &loaded.options) {
        Ok(compiled) => {
            println!("{}", if body { &compiled.body } else { &compiled.wesl });
            Ok(())
        }
        Err(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            bail!("the graph does not compile");
        }
    }
}

fn kind_label(kind: PinKind) -> &'static str {
    match kind {
        PinKind::Fixed(ty) => ty.label(),
        PinKind::Dynamic => "Dynamic",
        PinKind::Any => "Any",
    }
}

fn node_list(as_json: bool, markdown: bool) {
    let visible = || nodes::all().iter().filter(|def| def.kind != nodes::MATERIAL_OUTPUT);
    if as_json {
        let list: Vec<_> = nodes::all()
            .iter()
            .map(|def| {
                json!({
                    "kind": def.kind,
                    "title": def.title,
                    "category": def.category,
                    "description": def.description,
                    "fragment_only": def.fragment_only,
                    "inputs": def.inputs.iter().map(|p| json!({
                        "name": p.name,
                        "type": kind_label(p.kind),
                        "required": p.default == PinDefault::Required,
                    })).collect::<Vec<_>>(),
                    "outputs": def.outputs.iter().map(|p| json!({ "name": p.name, "type": kind_label(p.kind) })).collect::<Vec<_>>(),
                    "properties": def.props.iter().map(|p| json!({ "name": p.name, "label": p.label, "choices": p.choices })).collect::<Vec<_>>(),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
        return;
    }
    for category in nodes::CATEGORIES {
        let in_category: Vec<_> = visible().filter(|def| def.category == *category).collect();
        if in_category.is_empty() {
            continue;
        }
        if markdown {
            println!("\n### {category}\n\n| Node | `kind` | Inputs | Outputs | |\n|---|---|---|---|---|");
            for def in in_category {
                let inputs: Vec<&str> = def.inputs.iter().map(|p| p.name.as_str()).collect();
                let outputs: Vec<&str> = def.outputs.iter().map(|p| p.name.as_str()).collect();
                println!("| {} | `{}` | {} | {} | {} |", def.title, def.kind, inputs.join(", "), outputs.join(", "), def.description);
            }
        } else {
            println!("{category}");
            for def in in_category {
                println!("  {:<26} {:<24} {}", def.kind, def.title, def.description);
            }
        }
    }
    if !markdown {
        println!("{} nodes", nodes::all().len());
    }
}

/// The textures of the examples, embedded by the template.
const EXAMPLE_TEXTURES: &[(&str, &[u8])] = &[
    ("materials/textures/rock_albedo.png", include_bytes!("../../../templates/third_person/Content/materials/textures/rock_albedo.png")),
    ("materials/textures/rock_normal.png", include_bytes!("../../../templates/third_person/Content/materials/textures/rock_normal.png")),
];

fn write_examples(content: &Path, force: bool) -> anyhow::Result<()> {
    let mut written = 0;
    let mut write = |path: &str, bytes: &[u8]| -> anyhow::Result<()> {
        let target = content.join(path);
        if target.exists() && !force {
            println!("already there: {path} (--force to overwrite it)");
            return Ok(());
        }
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&target, bytes)?;
        written += 1;
        Ok(())
    };
    for file in examples::files() {
        write(&file.path, file.text.as_bytes())?;
    }
    for (path, bytes) in EXAMPLE_TEXTURES {
        write(path, bytes)?;
    }
    println!("{written} files written to {}", content.display());
    Ok(())
}
