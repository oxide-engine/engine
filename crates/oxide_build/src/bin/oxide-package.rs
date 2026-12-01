//! Binario di prova del packaging. Al merge con la Fase 2 diventa
//! `oxide package` dentro `oxide_cli`, che chiama la stessa [`package`].
//!
//! ```text
//! oxide-package [<cartella del gioco | Cargo.toml>] [--out <cartella>] [--no-zip]
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use oxide_build::package::dlls::{DllKind, RUNTIME_LOADED};
use oxide_build::package::{PackageOptions, package};

const USAGE: &str = "uso: oxide-package [<cartella del gioco | Cargo.toml>] [--out <cartella>] [--no-zip]";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("errore: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let mut target = None;
    let mut out_dir = None;
    let mut zip = true;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--out") => out_dir = Some(PathBuf::from(args.next().ok_or_else(|| anyhow::anyhow!(USAGE))?)),
            Some("--no-zip") => zip = false,
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Some(s) if s.starts_with('-') => anyhow::bail!("opzione sconosciuta {s}\n{USAGE}"),
            _ => target = Some(PathBuf::from(arg)),
        }
    }
    let target = target.unwrap_or_else(|| ".".into());
    let manifest = if target.is_dir() { target.join("Cargo.toml") } else { target };

    let report = package(PackageOptions { out_dir, zip, ..PackageOptions::new(manifest) })?;

    let mb = |b: u64| b as f64 / (1024.0 * 1024.0);
    println!();
    println!("{} {}", report.product.name, report.product.version);
    println!("  cartella   {}  ({:.1} MiB)", report.dist_dir.display(), mb(report.sizes.dist_dir));
    println!("  eseguibile {}  ({:.1} MiB)", report.executable.display(), mb(report.sizes.executable));
    if let (Some(zip), Some(size)) = (&report.zip, report.sizes.zip) {
        println!("  zip        {}  ({:.1} MiB)", zip.display(), mb(size));
    }
    if let (Some(pdb), Some(size)) = (&report.symbols, report.sizes.pdb) {
        println!("  simboli    {}  ({:.1} MiB, da non distribuire)", pdb.display(), mb(size));
    }
    println!("  build      {:.0} s di cargo, {:.0} s in totale", report.timings.cargo_build_s, report.timings.total_s);
    println!("  asset      {}", report.assets.summary);
    println!(
        "  licenze    {} crate di terze parti, {} senza file di licenza proprio",
        report.licenses.crates,
        report.licenses.without_text.len()
    );
    if report.warnings_count > 0 {
        println!("  avvisi     {} del compilatore", report.warnings_count);
    }

    println!("\nDLL importate:");
    for dll in &report.dlls.dlls {
        let kind = match dll.kind {
            DllKind::System => "sistema",
            DllKind::Redistributable => "REDISTRIBUTABLE VC++",
            DllKind::Other => "NON DI SISTEMA",
        };
        let delay = if dll.delay_load { " (delay-load)" } else { "" };
        println!("  {:<40} {kind}{delay}", dll.name);
    }
    println!("Caricate a runtime da wgpu (non negli import):");
    for (dll, note) in RUNTIME_LOADED {
        println!("  {dll}: {note}");
    }

    let problems: Vec<_> = report.dlls.problems().map(|d| d.name.as_str()).collect();
    if problems.is_empty() {
        println!("\nOK: l'eseguibile dipende solo da DLL di sistema.");
        Ok(ExitCode::SUCCESS)
    } else {
        eprintln!(
            "\nATTENZIONE: su una macchina pulita potrebbero mancare: {}. Vanno distribuite accanto all'eseguibile.",
            problems.join(", ")
        );
        Ok(ExitCode::from(2))
    }
}
