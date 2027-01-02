//! Distribution build via cargo, with structured diagnostics.
//!
//! The command, in essence:
//!
//! ```text
//! cargo rustc --manifest-path <game>/Cargo.toml --bin <bin> --profile dist
//!       --target x86_64-pc-windows-msvc --message-format json
//!       -- -C link-arg=/SUBSYSTEM:WINDOWS -C link-arg=/ENTRY:mainCRTStartup
//!          -C link-arg=/MANIFEST:NO -C link-arg=<resources.res>
//! ```
//!
//! with `CARGO_ENCODED_RUSTFLAGS=-Ctarget-feature=+crt-static` and the names of the
//! folders of this computer (see [`super::paths`]).
//!
//! - The arguments after `--` apply only to the final binary: GUI subsystem
//!   (no console) and resources are obtained without touching `main.rs`.
//! - `+crt-static` instead must apply to the whole graph (also to the C
//!   code compiled by build scripts), so it goes through RUSTFLAGS. With an
//!   explicit `--target` RUSTFLAGS does not touch build scripts and proc-macros, and
//!   the output goes to `target/x86_64-pc-windows-msvc/dist`, separate from the
//!   development builds, which are thus not invalidated.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

pub const TARGET: &str = "x86_64-pc-windows-msvc";
pub const PROFILE: &str = "dist";

/// The cargo package of the game, read from `cargo metadata`.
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
    /// Where cargo keeps the intermediate files, when it is not the target directory.
    pub build_dir: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetaPackage>,
    workspace_root: PathBuf,
    target_directory: PathBuf,
    build_directory: Option<PathBuf>,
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
    /// `manifest` is the game's `Cargo.toml`.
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
            build_dir: meta.build_directory,
        })
    }

    /// The binary to build: the one given, or the only one of the package.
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

    /// Does the game's workspace declare the `dist` profile? (Cargo ignores the
    /// profiles of member packages, so only the root `Cargo.toml` counts.)
    /// If it is missing, [`build`] passes the values of [`DIST_DEFAULTS`].
    pub fn has_dist_profile(&self) -> anyhow::Result<bool> {
        let path = self.workspace_root.join("Cargo.toml");
        let text = std::fs::read_to_string(&path)?;
        let doc: toml::Table = toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
        Ok(doc.get("profile").and_then(|p| p.get(PROFILE)).is_some())
    }
}

/// The engine's `dist` profile, for games that do not declare it (projects
/// created before the template had it): same values as the root `Cargo.toml`.
const DIST_DEFAULTS: [&str; 6] = [
    "profile.dist.inherits=\"release\"",
    "profile.dist.lto=\"thin\"",
    "profile.dist.codegen-units=1",
    "profile.dist.panic=\"abort\"",
    "profile.dist.debug=\"line-tables-only\"",
    "profile.dist.strip=\"none\"",
];
/// A compiler message, already split by level and location.
#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub level: String,
    pub message: String,
    /// `file:line:column` of the primary span, if any.
    pub location: Option<String>,
    pub package: String,
    /// The text rustc would print to the terminal.
    #[serde(skip)]
    pub rendered: String,
}

#[derive(Debug)]
pub struct BuildOutput {
    pub executable: PathBuf,
    /// The `.pdb`: it is not distributed, it serves to symbolize crash reports.
    pub pdb: Option<PathBuf>,
    pub duration: Duration,
    pub diagnostics: Vec<Diagnostic>,
}

/// What cargo says while compiling.
#[derive(Clone, Debug, PartialEq)]
pub enum CargoOutput {
    /// A line (`Compiling ...`).
    Line(String),
    /// What cargo counts, those that were ready included. When one is left it is the program.
    Units { done: u32, total: u32 },
}

pub struct BuildRequest<'a> {
    pub package: &'a GamePackage,
    pub kind: super::Kind,
    /// More options for cargo.
    pub options: Vec<String>,
    pub binary: &'a str,
    pub features: &'a [String],
    pub profile: &'a str,
    /// Cargo's progress; without it, it goes to stderr as it is.
    pub on_cargo: Option<&'a dyn Fn(CargoOutput)>,
    /// Stops the compilation, with all its processes.
    pub cancel: &'a super::Cancel,
    /// Arguments for the linker, only for the final binary.
    pub link_args: Vec<String>,
    /// Receives the text of errors and warnings, as rustc would print it.
    pub on_diagnostic: &'a dyn Fn(&str),
}

/// Runs the build. The rustc messages are collected and returned.
pub fn build(request: &BuildRequest<'_>) -> anyhow::Result<BuildOutput> {
    let mut cmd = Command::new(cargo());
    oxide_devloop::cargo::no_console_window(&mut cmd);
    // The toolchain and `.cargo/config.toml` depend on the working directory.
    cmd.current_dir(&request.package.dir);
    let linux = request.kind == super::Kind::ServerLinux;
    let target = if linux { super::server::zig_target() } else { request.kind.target().to_owned() };
    cmd.args([if linux { "zigbuild" } else { "rustc" }, "--manifest-path"])
        .arg(&request.package.manifest_path)
        .args(["--bin", request.binary, "--profile", request.profile, "--target", &target])
        .args(["--message-format", "json-diagnostic-rendered-ansi"]);
    if !request.package.has_dist_profile()? {
        for value in DIST_DEFAULTS {
            cmd.args(["--config", value]);
        }
    }
    if !request.features.is_empty() {
        cmd.args(["--features", &request.features.join(",")]);
    }
    for option in &request.options {
        cmd.args(["--config", option]);
    }
    if !request.link_args.is_empty() {
        cmd.arg("--");
    }
    for arg in &request.link_args {
        cmd.arg("-C").arg(format!("link-arg={arg}"));
    }
    if request.kind.is_server() {
        // Read by the runtime: the program is a server without being told so.
        cmd.env("OXIDE_DEDICATED", "1");
    } else {
        cmd.env_remove("OXIDE_DEDICATED");
    }
    // Separator of CARGO_ENCODED_RUSTFLAGS: 0x1f.
    let mut flags = Vec::new();
    if !linux {
        flags.push("-Ctarget-feature=+crt-static".to_owned());
    }
    flags.extend(super::paths::rustflags(request.package));
    cmd.env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
    cmd.env_remove("RUSTFLAGS");
    // The C and C++ libraries: their debug checks (`assert`) write the path of the source too.
    for name in ["CFLAGS", "CXXFLAGS"] {
        cmd.env(name, format!("{} -DNDEBUG", std::env::var(name).unwrap_or_default()).trim());
    }
    // The game reads the profile with `option_env!`: in Shipping (`dist`) the
    // DEV console variables are rejected.
    cmd.env("OXIDE_PROFILE", request.profile);
    cmd.stdout(Stdio::piped());
    if request.on_cargo.is_some() {
        // Cargo's bar, even without a terminal: it says how much is left.
        cmd.env("CARGO_TERM_COLOR", "never").env("CARGO_TERM_PROGRESS_WHEN", "always").env("CARGO_TERM_PROGRESS_WIDTH", "80");
        cmd.stderr(Stdio::piped());
    } else {
        cmd.stderr(Stdio::inherit());
    }

    let start = Instant::now();
    let mut child = cmd.spawn().context("cannot start cargo rustc")?;
    // If the editor is closed, the compilation does not keep running on its own.
    let job = oxide_devloop::process::bind_to_us(&child);
    let stdout = child.stdout.take().unwrap();
    // The two outputs arrive together: progress does not wait for rustc.
    let (sender, lines) = std::sync::mpsc::channel();
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        std::thread::spawn(move || {
            // The bar rewrites itself with `\r`, without a newline.
            for part in BufReader::new(stderr).split(b'\r').map_while(Result::ok) {
                for output in String::from_utf8_lossy(&part).split('\n').filter_map(parse_cargo) {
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
    // An error of cargo and not of the code: a missing profile, a dependency.
    let mut cargo_error = None;
    loop {
        if request.cancel.requested() {
            // Closing the job stops cargo and the compilers it launched.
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
                    // cargo already silences the warnings of registry crates
                    // (--cap-lints): here come the ones of the workspace.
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

/// How often to check whether the compilation must be stopped.
const CANCEL_POLL: Duration = Duration::from_millis(200);

enum Output {
    Rustc(String),
    Cargo(CargoOutput),
}

/// A cargo line, without the codes with which the bar erases itself.
fn parse_cargo(line: &str) -> Option<CargoOutput> {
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
        return oxide_devloop::cargo::units(text).map(|(done, total)| CargoOutput::Units { done, total });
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

pub(super) fn cargo() -> PathBuf {
    std::env::var_os("CARGO").map(PathBuf::from).unwrap_or_else(oxide_devloop::cargo::cargo_program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_progress() {
        assert_eq!(parse_cargo("\u{1b}[K   Compiling bevy_pbr v0.20.1"), Some(CargoOutput::Line("   Compiling bevy_pbr v0.20.1".into())));
        assert_eq!(parse_cargo("    Building [=====>      ] 120/480: bevy_pbr"), Some(CargoOutput::Units { done: 120, total: 480 }));
        assert_eq!(parse_cargo("    Building [=======================> ] 594/595: game(bin)"), Some(CargoOutput::Units { done: 594, total: 595 }));
        assert_eq!(parse_cargo("  \u{1b}[K "), None);
    }

    #[test]
    fn diagnostic_from_json() {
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
