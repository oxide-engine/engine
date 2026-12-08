//! Compilazione del gioco con `cargo build --message-format=json`.

use crate::diagnostics::{self, Diagnostic};
use anyhow::{Context as _, Result, bail};
use serde_json::Value;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Un progetto di gioco: un crate Cargo con un binario.
#[derive(Debug, Clone)]
pub struct Project {
    /// Cartella che contiene il `Cargo.toml` del gioco.
    pub dir: PathBuf,
    pub manifest: PathBuf,
    /// Cartella da cui cargo lancia rustc: base dei percorsi relativi nella diagnostica.
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    /// Cartella dei file intermedi (`build-dir` di cargo) da usare al posto di
    /// quella del progetto: per i giochi fuori dal workspace dell'engine è quella
    /// dell'engine, così Bevy e le altre dipendenze si compilano una volta sola
    /// per tutti i progetti. `None`: quella che cargo sceglie da sé.
    pub build_dir: Option<PathBuf>,
}

/// `cargo` lanciato da `dir`: rustup e cargo scelgono il toolchain
/// (`rust-toolchain.toml`) e la configurazione (`.cargo/config.toml`) dalla
/// cartella di lavoro, non dal manifest. Quella dell'editor può essere qualunque.
fn cargo_in(dir: &Path) -> Command {
    let mut command = Command::new(cargo_program());
    command.current_dir(dir);
    command
}

/// The `cargo` to run. An editor opened by double-clicking a project file may
/// not inherit a `PATH` that contains Cargo, so after `PATH` this looks where
/// rustup installs it (`%CARGO_HOME%\bin`, then `%USERPROFILE%\.cargo\bin`).
/// The rustup proxy is kept on purpose: it picks the toolchain from the
/// game's `rust-toolchain.toml`.
pub fn cargo_program() -> std::path::PathBuf {
    find_cargo(std::env::var_os("PATH"), std::env::var_os("CARGO_HOME"), std::env::var_os("USERPROFILE"))
}

fn find_cargo(path: Option<std::ffi::OsString>, cargo_home: Option<std::ffi::OsString>, profile: Option<std::ffi::OsString>) -> std::path::PathBuf {
    const EXE: &str = "cargo.exe";
    let in_path = path.iter().flat_map(std::env::split_paths).map(|dir| dir.join(EXE));
    let rustup = cargo_home
        .map(|home| std::path::PathBuf::from(home).join("bin").join(EXE))
        .into_iter()
        .chain(profile.map(|profile| std::path::PathBuf::from(profile).join(".cargo").join("bin").join(EXE)));
    in_path.chain(rustup).find(|candidate| candidate.is_file()).unwrap_or_else(|| "cargo".into())
}

/// Variabile d'ambiente che forza la cartella di build condivisa dei giochi.
pub const ENV_GAMES_BUILD_DIR: &str = "OXIDE_GAMES_BUILD_DIR";

/// La cartella di build condivisa dai giochi: `OXIDE_GAMES_BUILD_DIR` se c'è,
/// altrimenti la `build-dir` del workspace dell'engine (letta una volta con
/// `cargo metadata`). Il template ha gli stessi profili e lo stesso `Cargo.lock`
/// dell'engine, quindi le dipendenze già compilate per l'editor si riusano.
fn shared_build_dir() -> Option<PathBuf> {
    static SHARED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    SHARED
        .get_or_init(|| {
            if let Some(dir) = std::env::var_os(ENV_GAMES_BUILD_DIR) {
                return Some(PathBuf::from(dir));
            }
            let engine = crate::template::engine_root_from_build()?;
            let output = cargo_in(&engine)
                .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
                .arg(engine.join("Cargo.toml"))
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let metadata: Value = serde_json::from_slice(&output.stdout).ok()?;
            metadata.get("build_directory").and_then(Value::as_str).map(PathBuf::from)
        })
        .clone()
}

impl Project {
    pub fn open(dir: impl AsRef<Path>, target_dir: Option<PathBuf>) -> Result<Self> {
        let dir = std::path::absolute(dir.as_ref())?;
        let manifest = dir.join("Cargo.toml");
        if !manifest.is_file() {
            bail!("{} has no Cargo.toml", dir.display());
        }
        let metadata = cargo_in(&dir)
            .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .context("could not run cargo metadata")?;
        if !metadata.status.success() {
            // Senza console (editor) lo stderr ereditato andrebbe perso: lo riportiamo nell'errore.
            let stderr = String::from_utf8_lossy(&metadata.stderr);
            bail!("cargo metadata failed for {}: {}", manifest.display(), stderr.trim());
        }
        let metadata: Value = serde_json::from_slice(&metadata.stdout)?;
        let path = |key: &str| metadata.get(key).and_then(Value::as_str).map(PathBuf::from);
        let workspace_root = path("workspace_root").context("cargo metadata: workspace_root is missing")?;
        let target_dir = match target_dir {
            Some(dir) => std::path::absolute(dir)?,
            None => path("target_directory").context("cargo metadata: target_directory is missing")?,
        };
        // I giochi dentro il workspace dell'engine (games/*) usano già la sua
        // build-dir; quelli fuori (progetti creati dal template) la condividono.
        let in_engine = crate::template::engine_root_from_build()
            .and_then(|engine| std::fs::canonicalize(engine).ok())
            .zip(std::fs::canonicalize(&workspace_root).ok())
            .is_some_and(|(engine, root)| engine == root);
        let build_dir = if in_engine { None } else { shared_build_dir() };
        Ok(Self {
            dir,
            manifest,
            workspace_root,
            target_dir,
            build_dir,
        })
    }

    /// Cartella di lavoro dell'orchestratore (copie dell'eseguibile, snapshot).
    pub fn devloop_dir(&self) -> PathBuf {
        self.target_dir.join("oxide-dev")
    }
}

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub features: Vec<String>,
    pub release: bool,
    /// Un profilo cargo con nome (`development`); vince su `release`.
    pub profile: Option<String>,
    /// Il binario da costruire quando il pacchetto ne ha più di uno.
    pub bin: Option<String>,
}

/// Cosa succede durante una build, in ordine.
#[derive(Debug, Clone)]
pub enum BuildEvent {
    /// Una riga di avanzamento di cargo (`Compiling ...`).
    Progress(String),
    /// Quanto manca, da 0 a 100.
    Percent(u8),
    Diagnostic(Diagnostic),
}

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub success: bool,
    /// L'eseguibile del gioco, se la build è riuscita.
    pub executable: Option<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    pub duration: Duration,
}

impl BuildOutcome {
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| matches!(d.level, diagnostics::Level::Error | diagnostics::Level::Ice))
    }
}

pub fn build(project: &Project, options: &BuildOptions, mut on_event: impl FnMut(BuildEvent)) -> Result<BuildOutcome> {
    let started = Instant::now();
    let mut command = cargo_in(&project.dir);
    command
        .args(["build", "--message-format=json", "--color", "never", "--manifest-path"])
        .arg(&project.manifest)
        .arg("--target-dir")
        .arg(&project.target_dir)
        // La barra di cargo, anche senza un terminale: dice quanto manca.
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        .env("CARGO_TERM_PROGRESS_WIDTH", "80")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Chi ha già scelto una build-dir esplicita (variabile d'ambiente) la tiene.
    if let Some(dir) = &project.build_dir
        && std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none()
    {
        command.env("CARGO_BUILD_BUILD_DIR", dir);
    }
    if let Some(profile) = &options.profile {
        command.arg("--profile").arg(profile);
    } else if options.release {
        command.arg("--release");
    }
    if !options.features.is_empty() {
        command.arg("--features").arg(options.features.join(","));
    }
    if let Some(bin) = &options.bin {
        command.arg("--bin").arg(bin);
    }
    let mut child = command.spawn().context("could not start cargo")?;
    // Chiudendo l'editor la compilazione non resta accesa da sola.
    let job = crate::process::bind_to_us(&child);

    // stderr ha solo l'avanzamento in testo libero: lo si inoltra da un thread
    // a parte per non bloccare cargo se il buffer si riempie.
    let stderr = child.stderr.take().expect("stderr è piped");
    let (progress_tx, progress_rx) = std::sync::mpsc::channel();
    let stderr_thread = std::thread::spawn(move || {
        let mut meter = Meter::default();
        // La barra si riscrive con `\r`, senza andare a capo.
        for part in BufReader::new(stderr).split(b'\r').map_while(Result::ok) {
            for line in String::from_utf8_lossy(&part).split('\n') {
                let line = strip_escapes(line);
                let event = match meter.read(&line) {
                    Some(percent) => BuildEvent::Percent(percent),
                    None if line.trim().is_empty() || line.trim_start().starts_with("Building [") => continue,
                    None => BuildEvent::Progress(line),
                };
                if progress_tx.send(event).is_err() {
                    return;
                }
            }
        }
    });

    let mut diagnostics = Vec::new();
    let mut executable = None;
    let mut success = false;
    let manifest = normalize(&project.manifest);
    let stdout = child.stdout.take().expect("stdout è piped");
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        for progress in progress_rx.try_iter() {
            on_event(progress);
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message.get("reason").and_then(Value::as_str) {
            Some("compiler-message") => {
                let package = message.get("package_id").and_then(Value::as_str);
                if let Some(diagnostic) = message
                    .get("message")
                    .and_then(|m| diagnostics::parse_compiler_message(m, package, &project.workspace_root))
                    .filter(|d| !diagnostics::is_noise(d))
                {
                    on_event(BuildEvent::Diagnostic(diagnostic.clone()));
                    diagnostics.push(diagnostic);
                }
            }
            Some("compiler-artifact") => {
                let is_ours = message
                    .get("manifest_path")
                    .and_then(Value::as_str)
                    .is_some_and(|m| normalize(Path::new(m)) == manifest);
                let is_bin = message
                    .pointer("/target/kind")
                    .and_then(Value::as_array)
                    .is_some_and(|kinds| kinds.iter().any(|k| k == "bin"));
                if is_ours
                    && is_bin
                    && let Some(path) = message.get("executable").and_then(Value::as_str)
                {
                    executable = Some(PathBuf::from(path));
                }
            }
            Some("build-finished") => {
                success = message.get("success").and_then(Value::as_bool).unwrap_or(false);
            }
            _ => {}
        }
    }
    let status = child.wait()?;
    if let Some(job) = job {
        job.release();
    }
    let _ = stderr_thread.join();
    for progress in progress_rx.try_iter() {
        on_event(progress);
    }
    let success = success && status.success();
    Ok(BuildOutcome {
        success,
        executable: executable.filter(|_| success),
        diagnostics,
        duration: started.elapsed(),
    })
}

/// Quanto ha fatto cargo, contando solo ciò che c'era davvero da compilare: i
/// pacchetti già pronti li spunta tutti nei primi istanti, e con loro si
/// partirebbe quasi da 100.
#[derive(Debug, Default)]
pub struct Meter {
    started: Option<Instant>,
    ready: u32,
}

/// In quanto tempo cargo spunta i pacchetti già pronti.
const READY: Duration = Duration::from_millis(1500);

impl Meter {
    /// `Building [=====>      ] 120/480: bevy_pbr` → 25, senza niente di pronto.
    pub fn read(&mut self, line: &str) -> Option<u8> {
        let (_, counts) = line.trim_start().strip_prefix("Building [")?.split_once("] ")?;
        let (done, rest) = counts.split_once('/')?;
        let total: u32 = rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
        let done: u32 = done.trim().parse().ok()?;
        (total > 0).then(|| self.advance(done, total, Instant::now()))
    }

    fn advance(&mut self, done: u32, total: u32, now: Instant) -> u8 {
        let started = *self.started.get_or_insert(now);
        if now.duration_since(started) < READY {
            self.ready = done;
        }
        let left = total.saturating_sub(self.ready).max(1);
        (done.saturating_sub(self.ready) * 100 / left).min(100) as u8
    }
}

/// Toglie le sequenze con cui la barra cancella la riga.
fn strip_escapes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

/// Confronto di percorsi Windows: maiuscole e separatori non contano.
fn normalize(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

#[cfg(test)]
mod meter_tests {
    use super::*;

    #[test]
    fn counts_only_what_had_to_be_compiled() {
        let mut meter = Meter::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(meter.advance(0, 480, at(0)), 0);
        // 470 pacchetti erano già pronti: ne restano 10.
        assert_eq!(meter.advance(470, 480, at(1)), 0);
        assert_eq!(meter.advance(475, 480, at(40)), 50);
        assert_eq!(meter.advance(480, 480, at(90)), 100);
    }
}

#[cfg(test)]
mod cargo_path_tests {
    use super::*;

    #[test]
    fn cargo_is_found_outside_path() {
        let home = std::env::temp_dir().join(format!("oxide_cargo_home_{}", std::process::id()));
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("bin").join("cargo.exe"), b"").unwrap();
        let found = find_cargo(Some(r"C:\nowhere".into()), Some(home.clone().into_os_string()), None);
        assert_eq!(found, home.join("bin").join("cargo.exe"));
        assert_eq!(find_cargo(None, None, None), std::path::PathBuf::from("cargo"));
        std::fs::remove_dir_all(&home).ok();
    }
}
