//! Build di distribuzione via cargo, con diagnostica strutturata.
//!
//! Comando, in sostanza:
//!
//! ```text
//! cargo rustc --manifest-path <gioco>/Cargo.toml --bin <bin> --profile dist
//!       --target x86_64-pc-windows-msvc --message-format json
//!       -- -C link-arg=/SUBSYSTEM:WINDOWS -C link-arg=/ENTRY:mainCRTStartup
//!          -C link-arg=/MANIFEST:NO -C link-arg=<risorse.res>
//! ```
//!
//! con `CARGO_ENCODED_RUSTFLAGS=-Ctarget-feature=+crt-static`.
//!
//! - Gli argomenti dopo `--` valgono solo per il binario finale: sottosistema
//!   GUI (niente console) e risorse si ottengono senza toccare `main.rs`.
//! - `+crt-static` invece deve valere per tutto il grafo (anche per il codice
//!   C compilato dagli script di build), quindi passa da RUSTFLAGS. Con
//!   `--target` esplicito RUSTFLAGS non tocca script di build e proc-macro, e
//!   l'output va in `target/x86_64-pc-windows-msvc/dist`, separato dalle build
//!   di sviluppo che così non vengono invalidate.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oxide_devloop::cargo::Meter;
use serde::{Deserialize, Serialize};

pub const TARGET: &str = "x86_64-pc-windows-msvc";
pub const PROFILE: &str = "dist";

/// Il pacchetto cargo del gioco, letto da `cargo metadata`.
#[derive(Clone, Debug)]
pub struct GamePackage {
    pub name: String,
    pub version: String,
    pub id: String,
    pub manifest_path: PathBuf,
    pub dir: PathBuf,
    pub binaries: Vec<String>,
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetaPackage>,
    workspace_root: PathBuf,
    target_directory: PathBuf,
}

#[derive(Deserialize)]
struct MetaPackage {
    name: String,
    version: String,
    id: String,
    manifest_path: PathBuf,
    targets: Vec<MetaTarget>,
}

#[derive(Deserialize)]
struct MetaTarget {
    name: String,
    kind: Vec<String>,
}

impl GamePackage {
    /// `manifest` è il `Cargo.toml` del gioco.
    pub fn locate(manifest: &Path) -> anyhow::Result<Self> {
        let manifest = &std::path::absolute(manifest)?;
        let mut command = Command::new(cargo());
        oxide_devloop::cargo::no_console_window(&mut command);
        let output = command
            .current_dir(manifest.parent().context("the manifest has no folder")?)
            .args(["metadata", "--format-version", "1", "--no-deps", "--manifest-path"])
            .arg(manifest)
            .stderr(Stdio::inherit())
            .output()
            .context("cannot start cargo metadata")?;
        if !output.status.success() {
            bail!("cargo metadata failed for {}", manifest.display());
        }
        let meta: Metadata = serde_json::from_slice(&output.stdout).context("cannot read the output of cargo metadata")?;
        let manifest = std::fs::canonicalize(manifest)?;
        let package = meta
            .packages
            .into_iter()
            .find(|p| std::fs::canonicalize(&p.manifest_path).is_ok_and(|m| m == manifest))
            .with_context(|| format!("{} is not a package of the workspace", manifest.display()))?;
        let binaries = package
            .targets
            .iter()
            .filter(|t| t.kind.iter().any(|k| k == "bin"))
            .map(|t| t.name.clone())
            .collect();
        Ok(Self {
            dir: package.manifest_path.parent().unwrap().to_owned(),
            name: package.name,
            version: package.version,
            id: package.id,
            manifest_path: package.manifest_path,
            binaries,
            workspace_root: meta.workspace_root,
            target_dir: meta.target_directory,
        })
    }

    /// Il binario da costruire: quello indicato, o l'unico del pacchetto.
    pub fn pick_binary(&self, wanted: Option<&str>) -> anyhow::Result<String> {
        match wanted {
            Some(name) if self.binaries.iter().any(|b| b == name) => Ok(name.to_owned()),
            Some(name) => bail!("the package {} has no binary {name}", self.name),
            None => match self.binaries.as_slice() {
                [only] => Ok(only.clone()),
                [] => bail!("the package {} has no binaries", self.name),
                many => bail!("the package {} has several binaries ({}): choose one", self.name, many.join(", ")),
            },
        }
    }

    /// Il workspace del gioco dichiara il profilo `dist`? (Cargo ignora i
    /// profili dei pacchetti membri, quindi conta solo il `Cargo.toml` radice.)
    /// Se manca, [`build`] passa i valori di [`DIST_DEFAULTS`].
    pub fn has_dist_profile(&self) -> anyhow::Result<bool> {
        let path = self.workspace_root.join("Cargo.toml");
        let text = std::fs::read_to_string(&path)?;
        let doc: toml::Table = toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
        Ok(doc.get("profile").and_then(|p| p.get(PROFILE)).is_some())
    }
}

/// Il profilo `dist` dell'engine, per i giochi che non lo dichiarano (i progetti
/// creati prima che il template lo avesse): stessi valori del `Cargo.toml` radice.
const DIST_DEFAULTS: [&str; 6] = [
    "profile.dist.inherits=\"release\"",
    "profile.dist.lto=\"thin\"",
    "profile.dist.codegen-units=1",
    "profile.dist.panic=\"abort\"",
    "profile.dist.debug=\"line-tables-only\"",
    "profile.dist.strip=\"none\"",
];
/// Un messaggio del compilatore, già separato per livello e posizione.
#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub level: String,
    pub message: String,
    /// `file:riga:colonna` dello span principale, se c'è.
    pub location: Option<String>,
    pub package: String,
    /// Il testo che rustc stamperebbe a terminale.
    #[serde(skip)]
    pub rendered: String,
}

#[derive(Debug)]
pub struct BuildOutput {
    pub executable: PathBuf,
    /// Il `.pdb`: non va distribuito, serve a simbolizzare i crash report.
    pub pdb: Option<PathBuf>,
    pub duration: Duration,
    pub diagnostics: Vec<Diagnostic>,
}

/// Che cosa dice cargo mentre compila.
#[derive(Clone, Debug, PartialEq)]
pub enum CargoOutput {
    /// Una riga (`Compiling ...`).
    Line(String),
    /// Quanto è fatto, da 0 a 100.
    Percent(u8),
}

pub struct BuildRequest<'a> {
    pub package: &'a GamePackage,
    pub binary: &'a str,
    pub features: &'a [String],
    pub profile: &'a str,
    /// L'avanzamento di cargo; senza, va su stderr così com'è.
    pub on_cargo: Option<&'a dyn Fn(CargoOutput)>,
    /// Ferma la compilazione, con tutti i suoi processi.
    pub cancel: &'a super::Cancel,
    /// Argomenti per il linker, solo per il binario finale.
    pub link_args: Vec<String>,
    /// Riceve il testo di errori e avvisi, come lo stamperebbe rustc.
    pub on_diagnostic: &'a dyn Fn(&str),
}

/// Esegue la build. I messaggi di rustc vengono raccolti e restituiti.
pub fn build(request: &BuildRequest<'_>) -> anyhow::Result<BuildOutput> {
    let mut cmd = Command::new(cargo());
    oxide_devloop::cargo::no_console_window(&mut cmd);
    // Il toolchain e `.cargo/config.toml` dipendono dalla cartella di lavoro.
    cmd.current_dir(&request.package.dir);
    cmd.args(["rustc", "--manifest-path"])
        .arg(&request.package.manifest_path)
        .args(["--bin", request.binary, "--profile", request.profile, "--target", TARGET])
        .args(["--message-format", "json-diagnostic-rendered-ansi"]);
    if !request.package.has_dist_profile()? {
        for value in DIST_DEFAULTS {
            cmd.args(["--config", value]);
        }
    }
    if !request.features.is_empty() {
        cmd.args(["--features", &request.features.join(",")]);
    }
    cmd.arg("--");
    for arg in &request.link_args {
        cmd.arg("-C").arg(format!("link-arg={arg}"));
    }
    // Separatore di CARGO_ENCODED_RUSTFLAGS: 0x1f.
    cmd.env("CARGO_ENCODED_RUSTFLAGS", "-Ctarget-feature=+crt-static");
    cmd.env_remove("RUSTFLAGS");
    // Il gioco legge il profilo con `option_env!`: in Shipping (`dist`) le
    // console variables DEV sono rifiutate.
    cmd.env("OXIDE_PROFILE", request.profile);
    cmd.stdout(Stdio::piped());
    if request.on_cargo.is_some() {
        // La barra di cargo, anche senza un terminale: dice quanto manca.
        cmd.env("CARGO_TERM_COLOR", "never").env("CARGO_TERM_PROGRESS_WHEN", "always").env("CARGO_TERM_PROGRESS_WIDTH", "80");
        cmd.stderr(Stdio::piped());
    } else {
        cmd.stderr(Stdio::inherit());
    }

    let start = Instant::now();
    let mut child = cmd.spawn().context("cannot start cargo rustc")?;
    // Chiudendo l'editor la compilazione non resta accesa da sola.
    let job = oxide_devloop::process::bind_to_us(&child);
    let stdout = child.stdout.take().unwrap();
    // Le due uscite arrivano insieme: l'avanzamento non aspetta rustc.
    let (sender, lines) = std::sync::mpsc::channel();
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut meter = Meter::default();
            // La barra si riscrive con `\r`, senza andare a capo.
            for part in BufReader::new(stderr).split(b'\r').map_while(Result::ok) {
                for output in String::from_utf8_lossy(&part).split('\n').filter_map(|line| parse_cargo(line, &mut meter)) {
                    if sender.send(Output::Cargo(output)).is_err() {
                        return;
                    }
                }
            }
        });
    }
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(Output::Rustc(line)).is_err() {
                return;
            }
        }
    });
    let mut diagnostics = Vec::new();
    let mut executable = None;
    // Un errore di cargo e non del codice: un profilo che manca, una dipendenza.
    let mut cargo_error = None;
    loop {
        if request.cancel.requested() {
            // Chiudere il job ferma cargo e i compilatori che ha lanciato.
            drop(job);
            let _ = child.kill();
            let _ = child.wait();
            return Err(super::Canceled.into());
        }
        let line = match lines.recv_timeout(CANCEL_POLL) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let line = match line {
            Output::Rustc(line) => line,
            Output::Cargo(output) => {
                if let CargoOutput::Line(text) = &output
                    && let Some(text) = text.trim().strip_prefix("error: ")
                    && cargo_error.is_none()
                {
                    cargo_error = Some(text.to_owned());
                }
                if let Some(on_cargo) = request.on_cargo {
                    on_cargo(output);
                }
                continue;
            }
        };
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match msg["reason"].as_str() {
            Some("compiler-message") => {
                if let Some(diag) = parse_diagnostic(&msg) {
                    // cargo tace già gli avvisi dei crate del registro
                    // (--cap-lints): qui arrivano quelli del workspace.
                    if diag.level == "error" || diag.level == "warning" {
                        (request.on_diagnostic)(&diag.rendered);
                    }
                    diagnostics.push(diag);
                }
            }
            Some("compiler-artifact") if msg["package_id"].as_str() == Some(&request.package.id) => {
                if let Some(exe) = msg["executable"].as_str() {
                    executable = Some(PathBuf::from(exe));
                }
            }
            _ => {}
        }
    }
    let status = child.wait()?;
    if let Some(job) = job {
        job.release();
    }
    let duration = start.elapsed();
    if !status.success() {
        let errors = diagnostics.iter().filter(|d| d.level == "error").count();
        match cargo_error {
            Some(error) if errors == 0 => bail!("{error}"),
            _ => bail!("the build failed ({errors} errors)"),
        }
    }
    let executable = executable.context("cargo did not report the executable")?;
    let pdb = executable.with_extension("pdb");
    Ok(BuildOutput { pdb: pdb.is_file().then_some(pdb), executable, duration, diagnostics })
}

/// Ogni quanto si guarda se la compilazione va fermata.
const CANCEL_POLL: Duration = Duration::from_millis(200);

enum Output {
    Rustc(String),
    Cargo(CargoOutput),
}

/// Una riga di cargo, senza i codici con cui la barra si cancella.
fn parse_cargo(line: &str, meter: &mut Meter) -> Option<CargoOutput> {
    let mut text = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            text.push(c);
        }
    }
    let text = text.trim_end();
    if text.trim_start().starts_with("Building [") {
        return meter.read(text).map(CargoOutput::Percent);
    }
    (!text.trim().is_empty()).then(|| CargoOutput::Line(text.to_owned()))
}

fn parse_diagnostic(msg: &serde_json::Value) -> Option<Diagnostic> {
    let inner = &msg["message"];
    let level = inner["level"].as_str()?.to_owned();
    let location = inner["spans"].as_array().and_then(|spans| {
        spans.iter().find(|s| s["is_primary"].as_bool() == Some(true)).map(|s| {
            format!(
                "{}:{}:{}",
                s["file_name"].as_str().unwrap_or("?"),
                s["line_start"].as_u64().unwrap_or(0),
                s["column_start"].as_u64().unwrap_or(0)
            )
        })
    });
    Some(Diagnostic {
        level,
        message: inner["message"].as_str().unwrap_or_default().to_owned(),
        location,
        package: msg["package_id"].as_str().unwrap_or_default().to_owned(),
        rendered: inner["rendered"].as_str().unwrap_or_default().to_owned(),
    })
}

fn cargo() -> PathBuf {
    std::env::var_os("CARGO").map(PathBuf::from).unwrap_or_else(oxide_devloop::cargo::cargo_program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avanzamento_di_cargo() {
        let mut meter = Meter::default();
        let mut parse_cargo = |line| super::parse_cargo(line, &mut meter);
        assert_eq!(parse_cargo("\u{1b}[K   Compiling bevy_pbr v0.20.1"), Some(CargoOutput::Line("   Compiling bevy_pbr v0.20.1".into())));
        assert_eq!(parse_cargo("    Building [=====>      ] 120/480: bevy_pbr"), Some(CargoOutput::Percent(0)));
        assert_eq!(parse_cargo("  \u{1b}[K "), None);
    }

    #[test]
    fn diagnostica_da_json() {
        let msg: serde_json::Value = serde_json::from_str(
            r#"{"reason":"compiler-message","package_id":"path+file:///x#sandbox@0.1.0",
                "message":{"level":"warning","message":"unused variable: `a`","rendered":"warning: ...\n",
                "spans":[{"is_primary":false,"file_name":"b.rs","line_start":1,"column_start":1},
                         {"is_primary":true,"file_name":"src/main.rs","line_start":7,"column_start":9}]}}"#,
        )
        .unwrap();
        let diag = parse_diagnostic(&msg).unwrap();
        assert_eq!(diag.level, "warning");
        assert_eq!(diag.location.as_deref(), Some("src/main.rs:7:9"));
        assert_eq!(diag.message, "unused variable: `a`");
    }
}
