//! Updates of the engine (Help › Check for Updates, and the About window).
//!
//! The download server (`download.oxideengine.com`) publishes `editor/release.json` next to
//! the latest installer. The editor reads it when it opens and then every hour; when the
//! build there is newer, a toast offers it. Updating downloads the setup,
//! checks it, closes every editor of this installation (each one asks about
//! its own unsaved changes) and starts the setup, which replaces the engine
//! and opens the editor again on the same project.
//!
//! Only an editor installed by the setup updates itself: a portable copy and
//! a build from the sources are pointed to the download page instead.

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::settings::Settings;
use crate::toasts::{Toast, ToastId, Toasts};
use crate::win32::AppInstances;
use crate::workspace::{Workspace, unsaved};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString};
use oxide_addon_host::download::{Download, checksum, list_path};
use oxide_protocol::editor_control::methods;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MANIFEST_URL: &str = "https://download.oxideengine.com/editor/release.json";
const DOWNLOAD_PAGE: &str = "https://oxideengine.com/#download";
/// Another address for the manifest, to try an update before publishing it.
const ENV_MANIFEST_URL: &str = "OXIDE_UPDATE_URL";
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
/// The add-ons change less often, and each has a server of its own.
const CHECK_ADDONS_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const SPEED_WINDOW: Duration = Duration::from_secs(5);
/// No installer gets near this: a larger answer is not one.
const MAX_SIZE: u64 = 2 * 1024 * 1024 * 1024;

/// The published installer, as written by `scripts/fetch-release.sh` of the site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// `YYYYMMDDHH`.
    pub build: String,
    /// The name of the setup, in the same folder as the manifest.
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub date: String,
}

impl Release {
    fn parse(text: &str) -> Result<Self> {
        let release: Self = serde_json::from_str(text).context("the list of versions is not readable")?;
        ensure!(build_value(&release.build).is_some(), "the build number \"{}\" is not valid", release.build);
        // The name becomes a path on this machine.
        let plain = release.file.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        ensure!(plain && release.file.ends_with("-setup.exe"), "the installer name \"{}\" is not valid", release.file);
        ensure!(release.sha256.len() == 64 && release.sha256.chars().all(|c| c.is_ascii_hexdigit()), "the checksum of the installer is not valid");
        ensure!(release.size > 0 && release.size <= MAX_SIZE, "the size of the installer is not valid");
        Ok(release)
    }

    fn newer_than(&self, build: Option<&str>) -> bool {
        match (build_value(&self.build), build.and_then(build_value)) {
            (Some(published), Some(current)) => published > current,
            _ => false,
        }
    }

    fn label(&self) -> String {
        trf("OxideEngine {version} (build {build})", &[("version", &self.version), ("build", &self.build)])
    }
}

fn build_value(build: &str) -> Option<u64> {
    (build.len() == 10).then(|| build.parse().ok()).flatten()
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Not checked yet.
    Idle,
    Checking,
    /// The check is done: nothing newer, and what is published.
    UpToDate(Release),
    Available(Release),
    Downloading(Release, f32),
    /// Downloaded and checked: only the restart is missing.
    Ready(Release, PathBuf),
    Failed(String),
}

pub struct Updates {
    pub state: State,
    /// The build the user has already been told about.
    announced: Option<String>,
    cancel: Arc<AtomicBool>,
}

struct GlobalUpdates(Entity<Updates>);
impl Global for GlobalUpdates {}

/// The folder of the installation this editor runs from (`{app}` of the
/// setup), or `None` for a portable copy and a development build.
fn installation() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?.parent()?.parent()?.to_owned();
    (crate::help::build_number().is_some() && app.join("unins000.exe").is_file()).then_some(app)
}

fn manifest_url() -> String {
    std::env::var(ENV_MANIFEST_URL).ok().filter(|url| !url.is_empty()).unwrap_or_else(|| MANIFEST_URL.to_owned())
}

fn downloads_dir() -> Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
    Ok(PathBuf::from(base).join("OxideEngine").join("updates"))
}

/// Starts the checks and listens for another editor that is updating.
pub fn init(cx: &mut App) {
    let updates = cx.new(|_| Updates { state: State::Idle, announced: None, cancel: Default::default() });
    cx.set_global(GlobalUpdates(updates));
    if installation().is_none() {
        return;
    }
    if let Some(instances) = AppInstances::listen() {
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                if instances.close_requested() {
                    cx.update(|cx| close_editor(|_| Ok(()), cx));
                    // Longer than the request lasts: it is asked once.
                    cx.background_executor().timer(Duration::from_secs(3)).await;
                }
            }
        })
        .detach();
    }
    cx.spawn(async move |cx| {
        let mut addons: Option<Instant> = None;
        loop {
            if cx.update(|cx| Settings::global(cx).check_updates) {
                cx.update(|cx| check(false, cx));
                if addons.is_none_or(|last| last.elapsed() >= CHECK_ADDONS_EVERY) {
                    addons = Some(Instant::now());
                    cx.update(crate::addons::look_for_updates);
                }
            }
            cx.background_executor().timer(CHECK_EVERY).await;
        }
    })
    .detach();
}

impl Updates {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalUpdates>().0.clone()
    }

    fn set(&mut self, state: State, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    fn busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Downloading(..))
    }
}

/// What the About window says about the updates.
pub fn status_text(state: &State) -> Option<SharedString> {
    Some(match state {
        State::Idle => return None,
        State::Checking => tr("Checking for updates…"),
        State::UpToDate(release) if crate::help::build_number().is_none() => {
            trf("This editor was built from its sources. The latest release is build {build}.", &[("build", &release.build)]).into()
        }
        State::UpToDate(_) => tr("OxideEngine is up to date."),
        State::Available(release) => trf("{release} is available.", &[("release", &release.label())]).into(),
        State::Downloading(_, fraction) => trf("Downloading the update… {percent}%", &[("percent", &((fraction * 100.) as u32))]).into(),
        State::Ready(..) => tr("The update is ready to install."),
        State::Failed(error) => trf("Cannot check for updates: {error}", &[("error", error)]).into(),
    })
}

/// The label of the button next to it, and what it does.
pub fn status_action(state: &State) -> Option<(SharedString, fn(&mut App))> {
    match state {
        State::Checking | State::Downloading(..) => None,
        State::Available(_) if installation().is_none() => Some((tr("Download Page"), open_download_page)),
        State::Available(_) => Some((tr("Update Now"), install)),
        State::Ready(..) => Some((tr("Restart and Update"), install)),
        State::Idle | State::UpToDate(_) | State::Failed(_) => Some((tr("Check for Updates"), |cx| check(true, cx))),
    }
}

fn open_download_page(cx: &mut App) {
    cx.open_url(DOWNLOAD_PAGE);
}

// ---- Checking ---------------------------------------------------------------

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into()
}

fn fetch() -> Result<Release> {
    let text = agent(Duration::from_secs(20)).get(&manifest_url()).call()?.body_mut().with_config().limit(64 * 1024).read_to_string()?;
    Release::parse(&text)
}

/// Reads what is published. `asked` when the user wants an answer in any case;
/// the hourly check only speaks when there is something new.
pub fn check(asked: bool, cx: &mut App) {
    let updates = Updates::global(cx);
    if updates.read(cx).busy() || (!asked && matches!(updates.read(cx).state, State::Ready(..))) {
        return;
    }
    let before = updates.read(cx).state.clone();
    updates.update(cx, |updates, cx| updates.set(State::Checking, cx));
    cx.spawn(async move |cx| {
        let result = cx.background_executor().spawn(async move { fetch() }).await;
        cx.update(|cx| match result {
            Ok(release) => found(release, asked, cx),
            // Offline, most of the time: the next check will do.
            Err(_) if !asked => updates.update(cx, |updates, cx| updates.set(before, cx)),
            Err(error) => {
                let error = format!("{error:#}");
                updates.update(cx, |updates, cx| updates.set(State::Failed(error.clone()), cx));
                Toast::error(tr("Cannot check for updates")).text(error).show(cx);
            }
        });
    })
    .detach();
}

/// Removes the downloaded setups (and half-done downloads) from `dir`, not
/// the setup logs.
fn remove_setups(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| !extension.eq_ignore_ascii_case("log")) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn found(release: Release, asked: bool, cx: &mut App) {
    let updates = Updates::global(cx);
    if !release.newer_than(crate::help::build_number()) {
        if let Ok(dir) = downloads_dir() {
            // The setup of the update that has just been installed. Its log
            // stays until the next update, to look at if something went wrong.
            remove_setups(&dir);
        }
        let state = State::UpToDate(release);
        if asked {
            Toast::success(status_text(&state).unwrap_or_default()).show(cx);
        }
        updates.update(cx, |updates, cx| updates.set(state, cx));
        return;
    }
    let new = updates.update(cx, |updates, cx| {
        updates.set(State::Available(release.clone()), cx);
        updates.announced.replace(release.build.clone()) != Some(release.build.clone())
    });
    if new || asked {
        announce(release, cx);
    }
}

/// The toast that offers the update, once there is a window that shows it.
fn announce(release: Release, cx: &mut App) {
    cx.spawn(async move |cx| {
        while cx.update(|cx| Workspace::try_global(cx).is_none()) {
            cx.background_executor().timer(Duration::from_secs(2)).await;
        }
        cx.update(|cx| {
            let state = State::Available(release.clone());
            // Updated from the About window in the meantime.
            if Updates::global(cx).read(cx).state != state {
                return;
            }
            let Some((label, run)) = status_action(&state) else { return };
            Toast::info(tr("A new version is available")).text(release.label()).action(label, run).show(cx);
        });
    })
    .detach();
}

// ---- Updating ---------------------------------------------------------------

/// Downloads the setup, closes the editors and starts it.
pub fn install(cx: &mut App) {
    let updates = Updates::global(cx);
    let release = match updates.read(cx).state.clone() {
        State::Available(release) => release,
        State::Ready(_, setup) => return close_editors(setup, cx),
        _ => return,
    };
    if installation().is_none() {
        return open_download_page(cx);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    updates.update(cx, |updates, cx| {
        updates.cancel = cancel.clone();
        updates.set(State::Downloading(release.clone(), 0.), cx);
    });
    let toast = download_toast(&release, 0, None).show(cx);
    let received = Arc::new(AtomicU64::new(0));
    let finished = Arc::new(AtomicBool::new(false));
    cx.spawn({
        let (updates, release, received, finished) = (updates.clone(), release.clone(), received.clone(), finished.clone());
        async move |cx| {
            // The speed is that of the last seconds: (when, bytes).
            let mut samples = VecDeque::new();
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                if finished.load(Ordering::Relaxed) {
                    return;
                }
                let bytes = received.load(Ordering::Relaxed);
                let fraction = bytes as f32 / release.size as f32;
                let speed = speed(&mut samples, Instant::now(), bytes);
                cx.update(|cx| {
                    updates.update(cx, |updates, cx| updates.set(State::Downloading(release.clone(), fraction), cx));
                    download_toast(&release, bytes, speed).replace(toast, cx);
                });
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn({
                let (release, cancel) = (release.clone(), cancel.clone());
                async move { download(&release, &received, &cancel) }
            })
            .await;
        finished.store(true, Ordering::Relaxed);
        cx.update(|cx| match result {
            Ok(setup) => {
                Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(toast, cx));
                updates.update(cx, |updates, cx| updates.set(State::Ready(release, setup.clone()), cx));
                close_editors(setup, cx);
            }
            Err(error) => {
                updates.update(cx, |updates, cx| updates.set(State::Available(release), cx));
                match cancel.load(Ordering::Relaxed) {
                    true => Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(toast, cx)),
                    false => Toast::error(tr("Cannot download the update")).text(format!("{error:#}")).action(tr("Try Again"), install).replace(toast, cx),
                }
            }
        });
    })
    .detach();
}

/// Bytes per second over the last [`SPEED_WINDOW`]; `None` in the first moments.
fn speed(samples: &mut VecDeque<(Instant, u64)>, now: Instant, bytes: u64) -> Option<f64> {
    while samples.front().is_some_and(|(at, _)| now.duration_since(*at) > SPEED_WINDOW) {
        samples.pop_front();
    }
    samples.push_back((now, bytes));
    let (at, before) = samples.front()?;
    let seconds = now.duration_since(*at).as_secs_f64();
    (seconds >= 1.0).then(|| bytes.saturating_sub(*before) as f64 / seconds)
}

fn download_toast(release: &Release, bytes: u64, speed: Option<f64>) -> Toast {
    let megabytes = |bytes: f64| bytes / (1024.0 * 1024.0);
    let (done, size) = (format!("{:.0}", megabytes(bytes as f64)), format!("{:.0}", megabytes(release.size as f64)));
    let progress = match speed {
        Some(speed) => trf("{done} of {size} MB, {speed} MB/s", &[("done", &done), ("size", &size), ("speed", &format!("{:.1}", megabytes(speed)))]),
        None => trf("{done} of {size} MB", &[("done", &done), ("size", &size)]),
    };
    let fraction = bytes as f32 / release.size as f32;
    Toast::info(tr("Downloading the update…")).text(format!("{}\n{progress}", release.label())).progress(Some(fraction)).cancel(|cx| {
        Updates::global(cx).read(cx).cancel.store(true, Ordering::Relaxed);
    })
}

/// The setup on disk, checked against the manifest.
fn download(release: &Release, received: &AtomicU64, cancel: &AtomicBool) -> Result<PathBuf> {
    let dir = downloads_dir()?;
    let setup = dir.join(&release.file);
    if checksum(&setup).is_ok_and(|sum| sum.eq_ignore_ascii_case(&release.sha256)) {
        return Ok(setup);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let partial = setup.with_extension("part");
    // Those of other releases; the parts of this one are used.
    for entry in std::fs::read_dir(&dir)?.flatten() {
        if entry.path() != partial && entry.path() != list_path(&partial) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let manifest = manifest_url();
    let folder = manifest.rsplit_once('/').map_or("", |(folder, _)| folder);
    let url = format!("{folder}/{}", release.file);
    Download { url: &url, size: release.size, sha256: &release.sha256, path: &partial, received, cancel }.run()?;
    if !checksum(&partial)?.eq_ignore_ascii_case(&release.sha256) {
        let _ = std::fs::remove_file(&partial);
        bail!("the downloaded file is damaged");
    }
    std::fs::rename(&partial, &setup)?;
    Ok(setup)
}

/// Asks the other editors of this installation to close, waits for them, then
/// closes this one and starts the setup.
fn close_editors(setup: PathBuf, cx: &mut App) {
    if AppInstances::others() == 0 {
        return start_setup(setup, cx);
    }
    let canceled = Arc::new(AtomicBool::new(false));
    let toast: ToastId = Toast::info(tr("Waiting for the other editors to close"))
        .text(tr("Save or discard the changes in their windows to continue the update."))
        .progress(None)
        .cancel({
            let canceled = canceled.clone();
            move |_| canceled.store(true, Ordering::Relaxed)
        })
        .show(cx);
    cx.spawn(async move |cx| {
        cx.background_executor().spawn(async { AppInstances::close_others() }).await;
        while AppInstances::others() > 0 && !canceled.load(Ordering::Relaxed) {
            cx.background_executor().timer(Duration::from_millis(400)).await;
        }
        cx.update(|cx| {
            Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(toast, cx));
            if !canceled.load(Ordering::Relaxed) {
                start_setup(setup, cx);
            }
        });
    })
    .detach();
}

fn start_setup(setup: PathBuf, cx: &mut App) {
    close_editor(
        move |cx| {
            let project = ProjectState::global(cx).read(cx).root().map(Path::to_owned);
            let mut command = std::process::Command::new(&setup);
            // No Cancel button: the setup removes the old files first, and a
            // half-done update would leave no engine.
            command.args(["/SILENT", "/NOCANCEL", "/NORESTART", "/RELAUNCH=1"]);
            command.arg(format!("/WAITPID={}", std::process::id()));
            command.arg(format!("/LOG={}", setup.with_extension("log").display()));
            if let Some(dir) = setup.parent() {
                // Not the folder the editor was started in: it may be the one to replace.
                command.current_dir(dir);
            }
            if let Some(project) = project {
                command.arg(format!("/PROJECT={}", project.display()));
            }
            command.spawn().with_context(|| format!("cannot start {}", setup.display()))?;
            Ok(())
        },
        cx,
    );
}

/// Closes this editor, after the questions about unsaved changes; `before`
/// runs when nothing can stop it any more, and an error from it does.
fn close_editor(before: impl FnOnce(&mut App) -> Result<()> + 'static, cx: &mut App) {
    unsaved::confirm_quit(
        move |cx| {
            if let Err(error) = before(cx) {
                Toast::error(tr("Cannot install the update")).text(format!("{error:#}")).show(cx);
                return;
            }
            if let Some(workspace) = Workspace::try_global(cx) {
                workspace.update(cx, |workspace, cx| workspace.save_now(cx));
            }
            crate::win32::quit(cx);
        },
        cx,
    );
}

// ---- Control API --------------------------------------------------------------

/// `Some` if the method belongs here.
pub fn control(method: &str, cx: &mut App) -> Option<Result<Value>> {
    Some(match method {
        methods::UPDATE_STATUS => Ok(status(cx)),
        methods::UPDATE_CHECK => {
            check(true, cx);
            Ok(status(cx))
        }
        methods::UPDATE_INSTALL => match Updates::global(cx).read(cx).state {
            State::Available(_) | State::Ready(..) if installation().is_some() => {
                install(cx);
                Ok(status(cx))
            }
            State::Available(_) => Err(anyhow::anyhow!("this editor was not installed by the setup: download the new one from {DOWNLOAD_PAGE}")),
            _ => Err(anyhow::anyhow!("there is no update to install: run {} first", methods::UPDATE_CHECK)),
        },
        _ => return None,
    })
}

fn status(cx: &App) -> Value {
    let updates = Updates::global(cx);
    let (state, release, progress, error) = match &updates.read(cx).state {
        State::Idle => ("idle", None, None, None),
        State::Checking => ("checking", None, None, None),
        State::UpToDate(release) => ("up_to_date", Some(release), None, None),
        State::Available(release) => ("available", Some(release), None, None),
        State::Downloading(release, fraction) => ("downloading", Some(release), Some(*fraction), None),
        State::Ready(release, _) => ("ready", Some(release), None, None),
        State::Failed(error) => ("failed", None, None, Some(error)),
    };
    json!({
        "state": state,
        "version": env!("CARGO_PKG_VERSION"),
        "build": crate::help::build_number(),
        "installed": installation().is_some(),
        "latest": release,
        "progress": progress,
        "error": error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(file: &str, build: &str) -> String {
        let sha256 = "0".repeat(64);
        json!({ "version": "0.1.0", "build": build, "file": file, "size": 10, "sha256": sha256, "date": "2026-12-12" }).to_string()
    }

    #[test]
    fn cleaning_up_keeps_the_setup_log() {
        let dir = std::env::temp_dir().join(format!("oxide_updates_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["OxideEngine-setup.exe", "OxideEngine-setup.part", "OxideEngine-setup.log"] {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        remove_setups(&dir);
        let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["OxideEngine-setup.log"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_a_higher_build_is_an_update() {
        let release = Release::parse(&manifest("OxideEngine-0.1.0-setup.exe", "2026121220")).unwrap();
        assert!(release.newer_than(Some("2026121121")));
        assert!(!release.newer_than(Some("2026121220")));
        assert!(!release.newer_than(Some("2026121301")));
        assert!(!release.newer_than(None));
    }

    #[test]
    fn the_speed_is_that_of_the_last_seconds() {
        let (start, mut samples) = (Instant::now(), VecDeque::new());
        assert_eq!(speed(&mut samples, start, 0), None);
        assert_eq!(speed(&mut samples, start + Duration::from_secs(2), 2_000), Some(1_000.0));
        // It stood still: a long wait counts as such.
        assert_eq!(speed(&mut samples, start + Duration::from_secs(6), 2_000), Some(0.0));
    }

    #[test]
    fn a_manifest_cannot_name_a_path() {
        for file in ["../x-setup.exe", "C:\\x-setup.exe", "a/b-setup.exe", "x.exe"] {
            assert!(Release::parse(&manifest(file, "2026121220")).is_err(), "{file}");
        }
        assert!(Release::parse(&manifest("x-setup.exe", "12")).is_err());
    }
}
