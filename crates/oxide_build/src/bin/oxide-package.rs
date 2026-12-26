//! Test binary for packaging. After the merge with Phase 2 it becomes
//! `oxide package` inside `oxide_cli`, which calls the same [`package`].
//!
//! ```text
//! oxide-package [<game folder | Cargo.toml>] [--server windows|linux] [--out <folder>] [--no-zip]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use oxide_build::package::dlls::{DllKind, RUNTIME_LOADED};
use oxide_build::package::server::is_of_every_linux;
use oxide_build::package::{Kind, PackageOptions, package};

const USAGE: &str = "usage: oxide-package [<game folder | Cargo.toml>] [--server windows|linux] [--profile <cargo profile>] [--out <folder>] [--no-zip]";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let mut target = None;
    let mut out_dir = None;
    let mut zip = true;
    let mut kind = Kind::Game;
    let mut profile = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--out") => out_dir = Some(PathBuf::from(args.next().ok_or_else(|| anyhow::anyhow!(USAGE))?)),
            Some("--no-zip") => zip = false,
            Some("--server") => {
                kind = match args.next().as_deref().and_then(|system| system.to_str()) {
                    Some("windows") => Kind::ServerWindows,
                    Some("linux") => Kind::ServerLinux,
                    _ => anyhow::bail!("--server windows or --server linux"),
                }
            }
            Some("--profile") => profile = args.next().and_then(|profile| profile.into_string().ok()),
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Some(s) if s.starts_with('-') => anyhow::bail!("unknown option {s}\n{USAGE}"),
            _ => target = Some(PathBuf::from(arg)),
        }
    }
    let target = target.unwrap_or_else(|| ".".into());
    let manifest = if target.is_dir() { target.join("Cargo.toml") } else { target };

    // The name, the icon and the version, if the game is a project.
    let project = manifest.parent().and_then(|dir| oxide_project::Project::open(dir).ok());
    let defaults = PackageOptions::new(manifest);
    let report = package(PackageOptions { project, out_dir, zip, kind, profile: profile.unwrap_or_else(|| defaults.profile.clone()), ..defaults })?;

    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    println!();
    println!("{} {}", report.product.name, report.product.version);
    println!("  folder     {}  ({:.1} MiB)", report.dist_dir.display(), mb(report.sizes.dist_dir));
    println!("  executable {}  ({:.1} MiB)", report.executable.display(), mb(report.sizes.executable));
    if let (Some(zip), Some(size)) = (&report.zip, report.sizes.zip) {
        println!("  zip        {}  ({:.1} MiB)", zip.display(), mb(size));
    }
    if let (Some(pdb), Some(size)) = (&report.symbols, report.sizes.pdb) {
        println!("  symbols    {}  ({:.1} MiB, do not ship)", pdb.display(), mb(size));
    }
    println!("  build      {:.0} s of cargo, {:.0} s in total", report.timings.cargo_build_s, report.timings.total_s);
    println!("  assets     {}", report.assets.summary);
    println!(
        "  licenses   {} third-party crates, {} without their own license file",
        report.licenses.crates,
        report.licenses.without_text.len()
    );
    if report.warnings_count > 0 {
        println!("  warnings   {} from the compiler", report.warnings_count);
    }

    let Some(dlls) = &report.dlls else {
        println!("\nLibraries it wants on the machine: {}", report.libraries.join(", "));
        let missing: Vec<&str> = report.libraries.iter().map(String::as_str).filter(|library| !is_of_every_linux(library)).collect();
        if missing.is_empty() {
            println!("OK: every Linux with a C library from 2018 on has them.");
            return Ok(ExitCode::SUCCESS);
        }
        eprintln!("WARNING: a bare Linux may not have {}.", missing.join(", "));
        return Ok(ExitCode::from(2));
    };
    println!("\nImported DLLs:");
    for dll in &dlls.dlls {
        let kind = match dll.kind {
            DllKind::System => "system",
            DllKind::Redistributable => "REDISTRIBUTABLE VC++",
            DllKind::Other => "NOT A SYSTEM DLL",
        };
        let delay = if dll.delay_load { " (delay-load)" } else { "" };
        println!("  {:<40} {kind}{delay}", dll.name);
    }
    println!("Loaded at runtime by wgpu (not in the imports):");
    for (dll, note) in RUNTIME_LOADED {
        println!("  {dll}: {note}");
    }

    let problems: Vec<_> = dlls.problems().map(|d| d.name.as_str()).collect();
    if problems.is_empty() {
        println!("\nOK: the executable depends only on system DLLs.");
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "\nWARNING: these may be missing on a clean machine: {}. Ship them next to the executable.",
            problems.join(", ")
        );
        Ok(ExitCode::from(2))
    }
}
