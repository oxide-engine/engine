//! `oxide-dev`: il ciclo di sviluppo da terminale.
//!
//! ```text
//! oxide-dev new <cartella> [--template ID] [--name N] [--title T] [--engine RADICE]
//! oxide-dev build <gioco> [--json] [--features F] [--target-dir D]
//! oxide-dev run <gioco> [--no-restore] [--features F] [--target-dir D] [--watch DIR]... [-- ARGOMENTI]
//! ```

use anyhow::{Context as _, Result, bail};
use oxide_devloop::cargo::{self, BuildEvent};
use oxide_devloop::session::EventSink;
use oxide_devloop::template::{self, NewGame};
use oxide_devloop::watch::SourceWatcher;
use oxide_devloop::{BuildOptions, CycleOutcome, DevEvent, DevSession, Diagnostic, Level, Project, SessionOptions};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const USAGE: &str = "uso:
  oxide-dev new <cartella> [--template ID] [--name N] [--title T] [--engine RADICE]
  oxide-dev templates [--engine RADICE]
  oxide-dev build <gioco> [--json] [--features F] [--target-dir D]
  oxide-dev run <gioco> [--no-restore] [--features F] [--target-dir D] [--watch DIR]... [-- ARGOMENTI]";

/// Attesa dopo l'ultimo evento di un salvataggio prima di partire.
const DEBOUNCE: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Args {
    command: String,
    path: Option<PathBuf>,
    name: Option<String>,
    title: Option<String>,
    template: Option<String>,
    engine: Option<PathBuf>,
    json: bool,
    no_restore: bool,
    features: Vec<String>,
    target_dir: Option<PathBuf>,
    watch: Vec<PathBuf>,
    game_args: Vec<String>,
}

fn parse_args() -> Result<Args> {
    let mut raw = std::env::args().skip(1);
    let mut args = Args {
        command: raw.next().context(USAGE)?,
        ..Default::default()
    };
    while let Some(arg) = raw.next() {
        let mut value = |flag: &str| raw.next().with_context(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--name" => args.name = Some(value("--name")?),
            "--title" => args.title = Some(value("--title")?),
            "--template" => args.template = Some(value("--template")?),
            "--engine" => args.engine = Some(value("--engine")?.into()),
            "--features" => args.features.push(value("--features")?),
            "--target-dir" => args.target_dir = Some(value("--target-dir")?.into()),
            "--watch" => args.watch.push(value("--watch")?.into()),
            "--json" => args.json = true,
            "--no-restore" => args.no_restore = true,
            "--" => {
                args.game_args = raw.by_ref().collect();
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            flag if flag.starts_with("--") => bail!("unknown option {flag}\n{USAGE}"),
            _ if args.path.is_none() => args.path = Some(arg.into()),
            _ => bail!("unexpected argument: {arg}\n{USAGE}"),
        }
    }
    Ok(args)
}

fn main() -> Result<()> {
    let args = parse_args()?;
    match args.command.as_str() {
        "new" => new(args),
        "templates" => templates(args),
        "build" => build(args),
        "run" => run(args),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => bail!("unknown command {other}\n{USAGE}"),
    }
}

fn engine_root(args: &Args) -> Result<PathBuf> {
    args.engine.clone().or_else(template::engine_root).context("pass the engine root with --engine")
}

/// A complete project from a template: the game, `<name>.oxideprj` and
/// `Content/` with the template's level.
fn new(args: Args) -> Result<()> {
    let engine_root = engine_root(&args)?;
    let dir = args.path.context(USAGE)?;
    let project = template::create_project(&NewGame {
        dir: dir.clone(),
        name: args.name,
        title: args.title,
        engine_root,
        template: args.template,
    })?;
    println!("created `{}` in {}", project.name(), dir.display());
    println!("run it with: oxide-dev run \"{}\"", dir.display());
    Ok(())
}

/// The project templates of the engine.
fn templates(args: Args) -> Result<()> {
    for info in template::engine_templates(&engine_root(&args)?)? {
        let default = if info.default { " (default)" } else { "" };
        println!("{:<14} {}{default}: {}", info.id, info.name, info.description);
    }
    Ok(())
}

fn build(args: Args) -> Result<()> {
    let project = Project::open(args.path.context(USAGE)?, args.target_dir)?;
    let options = BuildOptions {
        features: args.features,
        ..Default::default()
    };
    let json = args.json;
    let outcome = cargo::build(&project, &options, |event| match event {
        BuildEvent::Diagnostic(d) if json => println!("{}", serde_json::to_string(&d).expect("serializzabile")),
        BuildEvent::Diagnostic(d) => print_diagnostic(&d),
        BuildEvent::Progress(line) if !json => eprintln!("{line}"),
        BuildEvent::Progress(_) | BuildEvent::Percent(_) => {}
    })?;
    if !json {
        match &outcome.executable {
            Some(exe) => println!("ok in {:.2?}: {}", outcome.duration, exe.display()),
            None => println!("build fallita in {:.2?}", outcome.duration),
        }
    }
    if !outcome.success {
        std::process::exit(1);
    }
    Ok(())
}

fn run(args: Args) -> Result<()> {
    let project = Project::open(args.path.context(USAGE)?, args.target_dir)?;
    let watcher = SourceWatcher::new(&project.dir, &args.watch)?;
    let options = SessionOptions {
        build: BuildOptions {
            features: args.features,
            ..Default::default()
        },
        preserve_state: !args.no_restore,
        extra_args: args.game_args,
        ..Default::default()
    };
    let events: EventSink = Arc::new(print_event);
    let mut session = DevSession::new(project, options, events);
    println!("[oxide-dev] osservo {} (Ctrl+C per uscire)", session.project.dir.display());

    let mut saved_at: Option<Instant> = None;
    loop {
        match session.cycle() {
            Ok(CycleOutcome::Restarted { timings, .. }) => {
                let from_save = saved_at.map(|at| at.elapsed());
                println!(
                    "[oxide-dev] gioco attivo: build {:.2?}, snapshot {:.2?}, riavvio {:.2?}, ciclo {:.2?}{}",
                    timings.build,
                    timings.snapshot,
                    timings.restart,
                    timings.total,
                    from_save
                        .map(|d| format!(", dal salvataggio {d:.2?}"))
                        .unwrap_or_default()
                );
            }
            Ok(CycleOutcome::BuildFailed(outcome)) => {
                let errors = outcome.errors().count();
                println!(
                    "[oxide-dev] build fallita ({errors} errori): {}",
                    if session.game_port().is_some() {
                        "il gioco precedente resta attivo"
                    } else {
                        "correggi e salva"
                    }
                );
            }
            Err(err) => println!("[oxide-dev] error: {err:#}"),
        }

        // Le modifiche arrivate durante la build fanno ripartire subito il ciclo.
        let pending = watcher.pending(DEBOUNCE);
        if !pending.is_empty() {
            saved_at = Some(Instant::now());
            print_changes(&pending);
            continue;
        }
        let (at, changed) = loop {
            // Il gioco chiuso dalla finestra non ferma l'osservazione.
            if let Some(status) = session.poll_exit() {
                println!("[oxide-dev] il gioco è terminato ({status}); salva un file per riavviarlo");
            }
            let (at, changed) = watcher.wait_for_change(DEBOUNCE);
            if !changed.is_empty() {
                break (at, changed);
            }
        };
        saved_at = Some(at);
        print_changes(&changed);
    }
}

fn print_changes(changed: &[PathBuf]) {
    let names: Vec<String> = changed
        .iter()
        .filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    println!("[oxide-dev] modificati: {}", names.join(", "));
}

fn print_event(event: DevEvent) {
    match event {
        DevEvent::BuildStarted => println!("[oxide-dev] compilazione..."),
        DevEvent::Build(BuildEvent::Diagnostic(d)) => print_diagnostic(&d),
        DevEvent::Build(BuildEvent::Progress(_) | BuildEvent::Percent(_)) => {}
        DevEvent::BuildFinished { .. } => {}
        DevEvent::SnapshotTaken { bytes, duration } => {
            println!("[oxide-dev] snapshot: {bytes} byte in {duration:.2?}")
        }
        DevEvent::SnapshotFailed(err) => println!("[oxide-dev] snapshot failed, starting from scratch: {err}"),
        DevEvent::GameStarted { pid, brp_port } => {
            println!("[oxide-dev] gioco avviato (pid {pid}, BRP su 127.0.0.1:{brp_port})")
        }
        DevEvent::GameReady { restore: Some(report) } => {
            println!(
                "[oxide-dev] stato ripristinato: {} entità, {} valori",
                report.matched_entities, report.restored_values
            );
            if !report.missing_entities.is_empty() {
                println!("[oxide-dev]   no longer present: {}", report.missing_entities.join(", "));
            }
            for skipped in &report.skipped {
                println!("[oxide-dev]   scartato: {skipped}");
            }
        }
        DevEvent::GameReady { restore: None } => {}
        DevEvent::GameLog(line) => println!("{}", line.line),
    }
}

fn print_diagnostic(diagnostic: &Diagnostic) {
    if diagnostic.level == Level::Warning {
        // I warning dei crate dell'engine non interessano a chi scrive il gioco.
        if diagnostic.location.as_ref().is_none_or(|l| l.file.components().any(|c| c.as_os_str() == "crates")) {
            return;
        }
    }
    println!("{}", diagnostic.one_line());
    if let Some(label) = diagnostic.location.as_ref().and_then(|l| l.label.as_deref()) {
        println!("    {label}");
    }
    for child in &diagnostic.children {
        println!("    {}: {}", child.level.as_str(), child.message);
    }
}
