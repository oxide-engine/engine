//! Building the game with `cargo build --message-format=json`.

use crate::diagnostics::{self, Diagnostic};
use anyhow::{Context as _, Result, bail};
use serde_json::Value;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A game project: a Cargo crate with a binary.
#[derive(Debug, Clone)]
pub struct Project {
    /// Folder that holds the game's `Cargo.toml`.
    pub dir: PathBuf,
    pub manifest: PathBuf,
    /// Folder from which cargo launches rustc: base of the relative paths in diagnostics.
    pub workspace_root: PathBuf,
    pub target_dir: PathBuf,
    /// Folder of the intermediate files (cargo's `build-dir`) to use in place of
    /// the project's one: for games outside the engine workspace it is the
    /// engine's, so Bevy and the other dependencies are compiled only once
    /// for all projects. `None`: the one cargo picks by itself.
    pub build_dir: Option<PathBuf>,
    /// The folder of the intermediate files that cargo ends up using.
    pub used_build_dir: Option<PathBuf>,
}

/// `cargo` started in `dir`: rustup and cargo pick the toolchain
/// (`rust-toolchain.toml`) and the configuration (`.cargo/config.toml`) from
/// the working folder, not from the manifest. The editor's own can be any.
/// The folder of cargo goes first in the child's `PATH`, so cargo, rustc and
/// the build scripts find each other even when this process was started
/// with a `PATH` that lacks them.
fn cargo_in(dir: &Path) -> Command {
    let program = cargo_program();
    let mut command = Command::new(&program);
    command.current_dir(dir);
    no_console_window(&mut command);
    if let Some(bin) = program.parent().filter(|bin| !bin.as_os_str().is_empty()) {
        let current = std::env::var_os("PATH").unwrap_or_default();
        if !std::env::split_paths(&current).any(|entry| entry == bin) {
            let paths = std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&current));
            if let Ok(joined) = std::env::join_paths(paths) {
                command.env("PATH", joined);
            }
        }
    }
    command
}

/// A console program started by a program without a console (the editor)
/// would open a console window of its own: this keeps it hidden. From a
/// terminal nothing changes, so the output still reaches it.
pub fn no_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // SAFETY: no arguments, reads the console of this process.
    if unsafe { windows::Win32::System::Console::GetConsoleWindow() }.is_invalid() {
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

/// The `cargo` to run. An editor opened by double-clicking a project file,
/// or started again by the setup after an update, may not inherit a `PATH`
/// that contains Cargo. So after `PATH` this looks where rustup installs it
/// (`%CARGO_HOME%\bin`, then `%USERPROFILE%\.cargo\bin`), and then at the
/// same variables as Windows keeps them for the user, in the registry.
/// The rustup proxy is kept on purpose: it picks the toolchain from the
/// game's `rust-toolchain.toml`.
pub fn cargo_program() -> std::path::PathBuf {
    let found = find_cargo(std::env::var_os("PATH"), std::env::var_os("CARGO_HOME"), std::env::var_os("USERPROFILE"));
    if found.is_absolute() {
        return found;
    }
    let path = [registry::user("Path"), registry::machine("Path")].into_iter().flatten().reduce(|mut all, more| {
        all.push(";");
        all.push(more);
        all
    });
    find_cargo(path, registry::user("CARGO_HOME"), registry::volatile("USERPROFILE"))
}

/// The environment Windows gives to new processes, read from the registry.
mod registry {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;

    /// A variable of the user (`HKCU\Environment`), expanded.
    pub fn user(name: &str) -> Option<OsString> {
        read(HKEY_CURRENT_USER, "Environment", name)
    }

    /// A variable of the machine, expanded.
    pub fn machine(name: &str) -> Option<OsString> {
        read(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment", name)
    }

    /// A variable of the logon session (`USERPROFILE`, `APPDATA`…).
    pub fn volatile(name: &str) -> Option<OsString> {
        read(HKEY_CURRENT_USER, "Volatile Environment", name)
    }

    fn read(root: HKEY, key: &str, name: &str) -> Option<OsString> {
        let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let (key, name) = (wide(key), wide(name));
        let mut bytes = 0u32;
        // SAFETY: the strings end with a NUL and outlive the calls; the
        // second call writes at most `bytes` bytes into `buffer`.
        unsafe {
            RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, None, Some(&mut bytes)).ok().ok()?;
            let mut buffer = vec![0u16; (bytes as usize).div_ceil(2)];
            RegGetValueW(root, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes)).ok().ok()?;
            let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
            Some(OsString::from_wide(&buffer[..length]))
        }
    }
}

fn find_cargo(path: Option<std::ffi::OsString>, cargo_home: Option<std::ffi::OsString>, profile: Option<std::ffi::OsString>) -> std::path::PathBuf {
    candidates(path, cargo_home, profile).into_iter().find(|candidate| candidate.is_file()).unwrap_or_else(|| "cargo".into())
}

/// `cargo.exe` in every folder of `path`, then where rustup installs it.
fn candidates(path: Option<std::ffi::OsString>, cargo_home: Option<std::ffi::OsString>, profile: Option<std::ffi::OsString>) -> Vec<PathBuf> {
    const EXE: &str = "cargo.exe";
    let in_path = path.iter().flat_map(std::env::split_paths).filter(|dir| !dir.as_os_str().is_empty()).map(|dir| dir.join(EXE));
    let rustup = cargo_home
        .map(|home| PathBuf::from(home).join("bin").join(EXE))
        .into_iter()
        .chain(profile.map(|profile| PathBuf::from(profile).join(".cargo").join("bin").join(EXE)));
    in_path.chain(rustup).collect()
}

/// Windows refuses to follow links (rustup's `cargo.exe` is one) in a process
/// with the RedirectionGuard restriction, inherited from the program that
/// started it: setups made with Inno Setup have it, unless they turn it off.
const ERROR_UNTRUSTED_MOUNT_POINT: i32 = 448;

/// Why cargo could not be started, in words that say what to do: a missing
/// project folder, a cargo that exists but does not start, or no cargo where
/// it was looked for (with the places, so the next report says which).
fn cannot_start_cargo(error: std::io::Error, dir: &Path) -> anyhow::Error {
    if !dir.is_dir() {
        return anyhow::anyhow!("The project folder {} does not exist.", dir.display());
    }
    let program = cargo_program();
    if program.is_absolute() && program.is_file() {
        return anyhow::Error::new(error).context(format!("could not start {}", program.display()));
    }
    if let Some(blocked) = candidates(std::env::var_os("PATH"), std::env::var_os("CARGO_HOME"), std::env::var_os("USERPROFILE"))
        .into_iter()
        .find(|candidate| candidate.metadata().is_err_and(|error| error.raw_os_error() == Some(ERROR_UNTRUSTED_MOUNT_POINT)))
    {
        return anyhow::anyhow!(
            "Windows does not let this window use Cargo ({}), because of the program that opened it. \
             Close OxideEngine and open it again from the Start menu.",
            blocked.display()
        );
    }
    let folders = |path: Option<std::ffi::OsString>| path.iter().flat_map(std::env::split_paths).filter(|dir| !dir.as_os_str().is_empty()).count();
    let registry_path = [registry::user("Path"), registry::machine("Path")].into_iter().flatten().reduce(|mut all, more| {
        all.push(";");
        all.push(more);
        all
    });
    let mut rustup = candidates(None, std::env::var_os("CARGO_HOME"), std::env::var_os("USERPROFILE"));
    for candidate in candidates(None, registry::user("CARGO_HOME"), registry::volatile("USERPROFILE")) {
        if !rustup.contains(&candidate) {
            rustup.push(candidate);
        }
    }
    let rustup: Vec<String> = rustup.iter().map(|path| path.display().to_string()).collect();
    anyhow::anyhow!(
        "Cargo was not found. Install Rust from https://rustup.rs, or run the OxideEngine setup again: it installs it. \
         Looked for cargo.exe in the {} folders of this program's PATH, the {} of the PATH saved in Windows, and in {} ({error}).",
        folders(std::env::var_os("PATH")),
        folders(registry_path),
        if rustup.is_empty() { "no rustup folder: CARGO_HOME and USERPROFILE are not set".to_owned() } else { rustup.join(", ") }
    )
}

/// Adds to this process's `PATH` the folders of the `PATH` that Windows keeps
/// for the user and the machine and that it lacks. A program started by
/// another one (the setup at the end of an update, a launcher opened before
/// Rust was installed) inherits that program's `PATH`, which may be older
/// than the user's; the games, cargo and the tools then see the user's.
/// Call it at start, before other threads exist.
pub fn complete_path_from_windows() {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let saved = [registry::user("Path"), registry::machine("Path")];
    let mut added = false;
    for folder in saved.iter().flatten().flat_map(std::env::split_paths) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
            added = true;
        }
    }
    if added && let Ok(joined) = std::env::join_paths(folders) {
        // SAFETY: called at start, before the program starts other threads.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

/// Environment variable that forces the shared build folder of the games.
pub const ENV_GAMES_BUILD_DIR: &str = "OXIDE_GAMES_BUILD_DIR";

/// The build folder shared by the games: `OXIDE_GAMES_BUILD_DIR` if set,
/// otherwise the `build-dir` of the engine workspace, asked to cargo every time:
/// it can change while the editor is open. The template has the same profiles and
/// the same `Cargo.lock` as the engine, so dependencies already compiled for the
/// editor are reused.
fn shared_build_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_GAMES_BUILD_DIR) {
        return Some(PathBuf::from(dir));
    }
    let engine = crate::template::engine_root()?;
    let output = cargo_in(&engine)
        .args(["metadata", "--no-deps", "--format-version", "1", "--manifest-path"])
        .arg(engine.join("Cargo.toml"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).ok()?;
    Some(PathBuf::from(metadata.get("build_directory").and_then(Value::as_str)?))
}

/// Whether the build folder of the games is in the engine's settings, where
/// [`set_shared_build_dir`] can change it: an environment variable wins over them.
pub fn can_set_shared_build_dir() -> bool {
    std::env::var_os(ENV_GAMES_BUILD_DIR).is_none() && std::env::var_os("CARGO_BUILD_BUILD_DIR").is_none() && crate::template::engine_root().is_some()
}

/// Another build folder for the games, written where the setup writes it:
/// `Engine/.cargo/config.toml`. The next build uses it.
pub fn set_shared_build_dir(dir: &Path) -> Result<()> {
    let engine = crate::template::engine_root().context("the engine folder was not found")?;
    write_build_dir(&engine.join(".cargo/config.toml"), dir)
}

fn write_build_dir(config: &Path, dir: &Path) -> Result<()> {
    check_writable(dir).map_err(|error| UnreachableBuildDir { dir: dir.to_path_buf(), error })?;
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let mut table: toml::Table = toml::from_str(&text).with_context(|| format!("cannot read {}", config.display()))?;
    let build = table.entry("build").or_insert_with(|| toml::Table::new().into());
    let build = build.as_table_mut().context("[build] is not a table")?;
    build.insert("build-dir".into(), dir.to_string_lossy().replace('\\', "/").into());
    if let Some(folder) = config.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let text = format!("# Where cargo keeps the intermediate files of game builds, chosen in the setup or in the editor.\n{}", toml::to_string(&table)?);
    std::fs::write(config, text).with_context(|| format!("cannot write {}", config.display()))
}

/// The build folder is on a disk that is not there, or cannot be written:
/// nothing can be compiled until it is back or another one is chosen.
#[derive(Debug)]
pub struct UnreachableBuildDir {
    pub dir: PathBuf,
    pub error: std::io::Error,
}

impl std::fmt::Display for UnreachableBuildDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the build folder {} cannot be used: {}", self.dir.display(), self.error)
    }
}

impl std::error::Error for UnreachableBuildDir {}

/// Makes the folder if needed, and tries to write in it.
fn check_writable(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let probe = dir.join(format!(".oxide-probe-{}", std::process::id()));
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(&probe)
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
            .map_err(|error| cannot_start_cargo(error, &dir))?;
        if !metadata.status.success() {
            // Without a console (editor) the inherited stderr would be lost: we put it in the error.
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
        // Games inside the engine workspace (games/*) already use its
        // build-dir; those outside (projects created from the template) share it.
        let in_engine = crate::template::engine_root()
            .and_then(|engine| std::fs::canonicalize(engine).ok())
            .zip(std::fs::canonicalize(&workspace_root).ok())
            .is_some_and(|(engine, root)| engine == root);
        let build_dir = if in_engine { None } else { shared_build_dir() };
        // The one cargo will use, for whoever has to say that it is not there.
        let used_build_dir = std::env::var_os("CARGO_BUILD_BUILD_DIR")
            .map(PathBuf::from)
            .or_else(|| build_dir.clone())
            .or_else(|| path("build_directory"))
            .map(|used| dir.join(used));
        Ok(Self {
            dir,
            manifest,
            workspace_root,
            target_dir,
            build_dir,
            used_build_dir,
        })
    }

    /// Working folder of the orchestrator (executable copies, snapshots).
    pub fn devloop_dir(&self) -> PathBuf {
        self.target_dir.join("oxide-dev")
    }
}

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub features: Vec<String>,
    pub release: bool,
    /// A named cargo profile (`development`); it wins over `release`.
    pub profile: Option<String>,
    /// The binary to build when the package has more than one.
    pub bin: Option<String>,
}

/// What happens during a build, in order.
#[derive(Debug, Clone)]
pub enum BuildEvent {
    /// A progress line from cargo (`Compiling ...`).
    Progress(String),
    /// How much is done, from 0 to 100.
    Percent(u8),
    Diagnostic(Diagnostic),
}

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub success: bool,
    /// The game executable, if the build succeeded.
    pub executable: Option<PathBuf>,
    pub diagnostics: Vec<Diagnostic>,
    /// What cargo itself said of a build it could not do (a missing disk, a wrong
    /// `Cargo.toml`), when the compiler has nothing to do with it.
    pub cargo_error: Option<String>,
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
    if let Some(dir) = &project.used_build_dir {
        check_writable(dir).map_err(|error| UnreachableBuildDir { dir: dir.clone(), error })?;
    }
    let mut command = cargo_in(&project.dir);
    command
        .args(["build", "--message-format=json", "--color", "never", "--manifest-path"])
        .arg(&project.manifest)
        .arg("--target-dir")
        .arg(&project.target_dir)
        // Cargo's bar, even without a terminal: it says how much is left.
        .env("CARGO_TERM_PROGRESS_WHEN", "always")
        .env("CARGO_TERM_PROGRESS_WIDTH", "80")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Whoever already chose an explicit build-dir (environment variable) keeps it.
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
    let mut child = command.spawn().map_err(|error| cannot_start_cargo(error, &project.dir))?;
    // If the editor is closed, the compilation does not keep running on its own.
    let job = crate::process::bind_to_us(&child);

    // stderr has only the progress as free text: it is forwarded from a separate
    // thread so as not to block cargo if the buffer fills up.
    let stderr = child.stderr.take().expect("stderr is piped");
    let (progress_tx, progress_rx) = std::sync::mpsc::channel();
    let stderr_thread = std::thread::spawn(move || {
        let mut meter = Meter::default();
        let mut cargo_error = CargoError::default();
        // The bar rewrites itself with `\r`, without a newline.
        for part in BufReader::new(stderr).split(b'\r').map_while(Result::ok) {
            for line in String::from_utf8_lossy(&part).split('\n') {
                let line = strip_escapes(line);
                let event = match meter.read(&line) {
                    Some(percent) => BuildEvent::Percent(percent),
                    None if line.trim().is_empty() || line.trim_start().starts_with("Building [") => continue,
                    None => {
                        cargo_error.read(&line);
                        BuildEvent::Progress(line)
                    }
                };
                if progress_tx.send(event).is_err() {
                    return cargo_error.take();
                }
            }
        }
        cargo_error.take()
    });

    let mut diagnostics = Vec::new();
    let mut executable = None;
    let mut success = false;
    let manifest = normalize(&project.manifest);
    let stdout = child.stdout.take().expect("stdout is piped");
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
    let cargo_error = stderr_thread.join().ok().flatten();
    for progress in progress_rx.try_iter() {
        on_event(progress);
    }
    let success = success && status.success();
    Ok(BuildOutcome {
        success,
        executable: executable.filter(|_| success),
        cargo_error: cargo_error.filter(|_| !success),
        diagnostics,
        duration: started.elapsed(),
    })
}

/// Cargo's own error among the lines it writes: from `error:` on, with its causes.
#[derive(Debug, Default)]
struct CargoError(Vec<String>);

impl CargoError {
    fn read(&mut self, line: &str) {
        let line = line.trim();
        if self.0.is_empty() && !line.starts_with("error") {
            return;
        }
        // `error: could not compile` only counts the errors of the compiler.
        if !line.is_empty() && !line.starts_with("error: could not compile") && self.0.len() < 12 {
            self.0.push(line.to_owned());
        }
    }

    fn take(&mut self) -> Option<String> {
        let lines = std::mem::take(&mut self.0);
        (!lines.is_empty()).then(|| lines.join(" ").trim_start_matches("error: ").to_owned())
    }
}

/// How much cargo has done, counting only what really had to be compiled: the
/// packages already ready it ticks off all in the first instants, and with them we
/// would start almost at 100.
#[derive(Debug, Default)]
pub struct Meter {
    started: Option<Instant>,
    ready: u32,
}

/// What the bar of cargo counts, done and in all:
/// `Building [=====>      ] 120/480: bevy_pbr` → (120, 480).
pub fn units(line: &str) -> Option<(u32, u32)> {
    let (_, counts) = line.trim_start().strip_prefix("Building [")?.split_once("] ")?;
    let (done, rest) = counts.split_once('/')?;
    let total = rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    (total > 0).then_some((done.trim().parse().ok()?, total))
}

/// How long cargo takes to tick off the packages already ready.
const READY: Duration = Duration::from_millis(1500);

impl Meter {
    /// `Building [=====>      ] 120/480: bevy_pbr` → 25, with nothing ready.
    pub fn read(&mut self, line: &str) -> Option<u8> {
        let (done, total) = units(line)?;
        Some(self.advance(done, total, Instant::now()))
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

/// Removes the sequences with which the bar erases the line.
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

/// Comparing Windows paths: case and separators do not matter.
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
        // 470 packages were already ready: 10 are left.
        assert_eq!(meter.advance(470, 480, at(1)), 0);
        assert_eq!(meter.advance(475, 480, at(40)), 50);
        assert_eq!(meter.advance(480, 480, at(90)), 100);
    }
}

#[cfg(test)]
mod cargo_path_tests {
    use super::*;

    #[test]
    fn the_registry_has_the_machine_path_expanded() {
        let path = registry::machine("Path").expect("Windows always has a machine Path");
        let path = path.to_string_lossy().to_lowercase();
        assert!(path.contains("system32") && !path.contains("%systemroot%"), "{path}");
        assert!(registry::volatile("USERPROFILE").is_some());
        assert!(registry::user("NoSuchVariableForOxideTests").is_none());
    }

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
    #[test]
    fn path_folders_come_before_the_rustup_folders() {
        let found = candidates(Some(r"C:\a;;C:\b".into()), Some(r"D:\cargo".into()), Some(r"E:\user".into()));
        let expected: Vec<PathBuf> =
            [r"C:\a\cargo.exe", r"C:\b\cargo.exe", r"D:\cargo\bin\cargo.exe", r"E:\user\.cargo\bin\cargo.exe"].map(PathBuf::from).into();
        assert_eq!(found, expected);
    }

    #[test]
    fn a_missing_project_folder_is_not_a_missing_cargo() {
        let gone = std::env::temp_dir().join(format!("oxide_no_such_project_{}", std::process::id()));
        let error = cannot_start_cargo(std::io::ErrorKind::NotFound.into(), &gone);
        assert!(error.to_string().contains("does not exist"), "{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_says_why_it_stopped() {
        let read = |lines: &[&str]| {
            let mut error = CargoError::default();
            lines.iter().for_each(|line| error.read(line));
            error.take()
        };
        assert_eq!(
            read(&["   Compiling game v0.1.0", "error: failed to create directory `D:/OxideBuild`", "", "Caused by:", "  The system cannot find the path (os error 3)"]).as_deref(),
            Some("failed to create directory `D:/OxideBuild` Caused by: The system cannot find the path (os error 3)")
        );
        // The compiler's errors come as diagnostics: cargo only counts them.
        assert_eq!(read(&["error: could not compile `game` (bin \"game\") due to 2 previous errors"]), None);
        assert_eq!(read(&["   Compiling game v0.1.0", "warning: unused"]), None);
    }

    #[test]
    fn a_build_folder_is_checked_and_changed() {
        let root = std::env::temp_dir().join(format!("oxide-build-dir-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        let config = root.join(".cargo/config.toml");
        std::fs::write(&config, "# setup\n[build]\nbuild-dir = \"D:/Gone\"\njobs = 4\n").unwrap();
        let chosen = root.join("new build");
        write_build_dir(&config, &chosen).unwrap();
        let table: toml::Table = toml::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(table["build"]["build-dir"].as_str(), Some(chosen.to_string_lossy().replace('\\', "/").as_str()));
        assert_eq!(table["build"]["jobs"].as_integer(), Some(4), "the rest stays");
        assert_eq!(std::fs::read_dir(&chosen).unwrap().count(), 0, "the probe is gone");
        // A file where the folder should be: as a disk that is not there.
        std::fs::write(root.join("file"), "").unwrap();
        let error = write_build_dir(&config, &root.join("file/build")).unwrap_err();
        assert!(error.downcast_ref::<UnreachableBuildDir>().is_some(), "{error:#}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
