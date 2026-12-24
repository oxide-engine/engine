//! File › Package Project…: the distribution build of the open project
//! (`oxide_build`), like `oxide package` from the command line.
//!
//! The window chooses folder, configuration and zip; the work runs on a
//! separate thread. Progress is in a notice (and in the window, if it is
//! reopened), the full log in the Output Log, under Package.

use gpui_component::scroll::ScrollableElement as _;
use crate::i18n::{tr, trf};
use crate::log::{Level, LogBuffer};
use crate::panels::{LogView, OutputLogPanel};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::{Toast, ToastId};
use crate::ui;
use crate::workspace::titlebar;
use anyhow::{Context as _, Result, bail};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, Global, IntoElement, PathPromptOptions, Render, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_component::Root;
use oxide_build::package::cargo::CargoOutput;
use oxide_build::package::{Cancel, PackageOptions, package};
use oxide_import::{ImportOptions, OxpakPackager};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Configuration {
    /// `dist` profile: full optimization, the game to distribute.
    Shipping,
    /// `development` profile: compiles much sooner, to try the package.
    Development,
}

impl Configuration {
    pub const ALL: [Configuration; 2] = [Self::Shipping, Self::Development];

    pub fn key(self) -> &'static str {
        match self {
            Self::Shipping => "shipping",
            Self::Development => "development",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Shipping => "Shipping",
            Self::Development => "Development",
        }
    }

    fn profile(self) -> &'static str {
        match self {
            Self::Shipping => oxide_build::package::cargo::PROFILE,
            Self::Development => "development",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub out_dir: PathBuf,
    pub configuration: Configuration,
    pub zip: bool,
}

#[derive(Debug, Clone)]
enum Status {
    Idle,
    Running(Progress),
    Done { dist_dir: PathBuf, summary: String },
    Failed(String),
}

#[derive(Debug, Clone)]
struct Progress {
    step: SharedString,
    fraction: f32,
    since: Instant,
    /// When `fraction` changed, and how much was missing then.
    estimate: Option<(Instant, Duration)>,
    /// How long the last package of the same project and configuration lasted.
    previous: Option<Duration>,
}

impl Progress {
    fn new(previous: Option<Duration>) -> Self {
        Self { step: tr("Starting…"), fraction: 0., since: Instant::now(), estimate: None, previous }
    }

    fn advance(&mut self, done: f32) {
        if done > self.fraction {
            self.fraction = done;
            self.estimate = remaining(self.since.elapsed(), done).map(|left| (Instant::now(), left));
        }
    }

    /// "about 4 min left", when there is something to estimate it from.
    fn left(&self) -> Option<String> {
        let from_progress = self.estimate.map(|(at, left)| left.saturating_sub(at.elapsed()));
        let left = blend(from_progress, self.previous, self.since.elapsed(), self.fraction)?;
        Some(match left.as_secs() {
            0 if self.fraction > 0.9 => tr("almost done").to_string(),
            // It takes longer than thought: better to say nothing.
            0 => return None,
            1..=60 => tr("less than a minute left").to_string(),
            seconds => trf("about {minutes} min left", &[("minutes", &seconds.div_ceil(60))]),
        })
    }
}

/// How much is missing, combining the last package (which counts more
/// at the start, when progress says little) and how this one is going (which
/// counts more as it goes on).
fn blend(from_progress: Option<Duration>, previous: Option<Duration>, elapsed: Duration, done: f32) -> Option<Duration> {
    // Of the last one the remaining part counts: with the compilation already done (the
    // cargo cache) it gets to the end right away. When this one lasts longer
    // than the other, the other no longer says anything.
    let from_history = previous
        .map(|total| total.saturating_sub(elapsed).min(total.mul_f32((1. - done).clamp(0., 1.))))
        .filter(|left| !left.is_zero());
    match (from_progress, from_history) {
        (Some(progress), Some(history)) => {
            let weight = done.clamp(0., 1.);
            Some(history.mul_f32(1. - weight) + progress.mul_f32(weight))
        }
        (progress, history) => progress.or(history),
    }
}

/// The durations of a project's packages, per configuration, in
/// `.oxide/package-times.json`: they are used to estimate the next one.
fn times_file(root: &std::path::Path) -> PathBuf {
    root.join(".oxide").join("package-times.json")
}

fn previous_time(root: &std::path::Path, configuration: Configuration) -> Option<Duration> {
    let text = std::fs::read_to_string(times_file(root)).ok()?;
    let times: serde_json::Map<String, Value> = serde_json::from_str(&text).ok()?;
    times.get(configuration.key())?.as_f64().filter(|seconds| *seconds > 0.).map(Duration::from_secs_f64)
}

fn remember_time(root: &std::path::Path, configuration: Configuration, took: Duration) {
    let file = times_file(root);
    let mut times: serde_json::Map<String, Value> =
        std::fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    times.insert(configuration.key().to_owned(), json!(took.as_secs_f64().round()));
    let written = std::fs::create_dir_all(root.join(".oxide")).and_then(|()| std::fs::write(&file, Value::Object(times).to_string()));
    if let Err(error) = written {
        eprintln!("cannot write {}: {error}", file.display());
    }
}

/// How much is missing, if the rest goes like what has already been done. Too early to know.
fn remaining(elapsed: Duration, done: f32) -> Option<Duration> {
    (elapsed >= Duration::from_secs(8) && done > 0.02).then(|| elapsed.mul_f32((1. - done).max(0.) / done))
}

enum Message {
    Step(String),
    Cargo(CargoOutput),
    Diagnostic(String),
    Done(Result<(PathBuf, String)>),
}

/// The packaging in progress or the last one finished.
pub struct Packaging {
    status: Status,
    /// Everything the packaging says, separate from the editor log.
    pub log: LogBuffer,
    /// The name of the project in progress and its notice.
    name: String,
    toast: ToastId,
    /// Stops the one in progress.
    cancel: Cancel,
    /// Project and configuration of the one in progress, to remember its duration.
    timing: Option<(PathBuf, Configuration)>,
}

/// How much of the work is compilation.
const COMPILING: f32 = 0.9;
/// Cargo counts the packages, but the last one is the whole optimized game: it takes
/// by itself the time left until [`COMPILING`].
const CRATES: f32 = 0.75;

/// A step of `oxide_build`, told to whoever is watching, and how much is already done.
fn stage(step: &str) -> (SharedString, f32) {
    const STAGES: [(&str, &str, f32); 6] = [
        ("building", "Compiling the game…", 0.),
        ("distribution", "Copying the game…", COMPILING),
        ("assets", "Preparing the assets…", 0.91),
        ("third-party", "Collecting the licenses…", 0.96),
        ("checking", "Checking the game…", 0.97),
        ("zip", "Creating the zip archive…", 0.98),
    ];
    let found = STAGES.iter().find(|(prefix, ..)| step.starts_with(prefix));
    found.map_or((tr("Starting…"), 0.), |(_, label, fraction)| (tr(label), *fraction))
}

struct GlobalPackaging(Entity<Packaging>);
impl Global for GlobalPackaging {}

impl Packaging {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(packaging) = cx.try_global::<GlobalPackaging>() {
            return packaging.0.clone();
        }
        let packaging = cx.new(|_| Packaging { status: Status::Idle, log: LogBuffer::on_disk("Package"), name: String::new(), toast: 0, cancel: Cancel::default(), timing: None });
        cx.set_global(GlobalPackaging(packaging.clone()));
        packaging
    }

    pub fn running(&self) -> bool {
        matches!(self.status, Status::Running(_))
    }

    /// Stops the packaging in progress. It takes little: the compilation stops too.
    pub fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.running() || self.cancel.requested() {
            return false;
        }
        self.cancel.cancel();
        self.log.editor(Level::Warn, tr("Canceling…"));
        self.progress_toast().replace(self.toast, cx);
        cx.notify();
        true
    }

    pub fn to_json(&self) -> Value {
        match &self.status {
            Status::Idle => json!({ "state": "idle" }),
            Status::Running(progress) => json!({
                "state": "running",
                "step": progress.step.as_str(),
                "progress": progress.fraction,
                "seconds": progress.since.elapsed().as_secs(),
                "left": progress.left(),
                "canceling": self.cancel.requested(),
            }),
            Status::Done { dist_dir, summary } => json!({ "state": "done", "path": dist_dir, "summary": summary }),
            Status::Failed(error) => json!({ "state": "failed", "error": error }),
        }
    }

    pub fn start(&mut self, request: Request, cx: &mut Context<Self>) -> Result<()> {
        if self.running() {
            bail!("the project is already being packaged");
        }
        let project = ProjectState::global(cx).read(cx).current.as_ref().context("no project is open")?.project.clone();
        let (sender, receiver) = mpsc::channel();
        self.name = project.config.project.name.clone();
        let names: [(&str, &dyn std::fmt::Display); 2] = [("name", &self.name), ("configuration", &request.configuration.label())];
        self.log.divider(Level::Info, trf("Packaging {name} ({configuration})", &names));
        self.log.editor(Level::Info, trf("Output folder: {path}", &[("path", &request.out_dir.display())]));
        log(Level::Info, trf("Packaging {name}: the details are in the Package log", &[("name", &self.name)]).to_string(), cx);
        self.cancel = Cancel::default();
        let cancel = self.cancel.clone();
        self.status = Status::Running(Progress::new(previous_time(&project.root, request.configuration)));
        self.timing = Some((project.root.clone(), request.configuration));
        self.toast = self.progress_toast().show(cx);
        std::thread::Builder::new()
            .name("packaging".into())
            .spawn(move || {
                let result = run(project, request, cancel, &sender);
                let _ = sender.send(Message::Done(result));
            })
            .context("cannot start the packaging thread")?;
        cx.spawn(async move |this, cx| {
            // The time left updates even when there is nothing else to say.
            let mut told = Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let messages: Vec<Message> = receiver.try_iter().collect();
                let news = !messages.is_empty() || told.elapsed() >= Duration::from_secs(1);
                if news {
                    told = Instant::now();
                }
                let running = this.update(cx, |this, cx| {
                    for message in messages {
                        this.apply(message, cx);
                    }
                    if news && this.running() {
                        this.progress_toast().replace(this.toast, cx);
                        cx.notify();
                    }
                    this.running()
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        Ok(())
    }

    fn progress_toast(&self) -> Toast {
        let Status::Running(progress) = &self.status else { unreachable!("only while working") };
        let canceling = self.cancel.requested();
        let text = match progress.left() {
            _ if canceling => tr("Canceling…"),
            Some(left) => format!("{} {left}", progress.step).into(),
            None => progress.step.clone(),
        };
        let toast = Toast::info(trf("Packaging {name}", &[("name", &self.name)]))
            .text(text)
            .progress((progress.fraction > 0. && !canceling).then_some(progress.fraction))
            .action(tr("Show Log"), |cx| OutputLogPanel::reveal(LogView::Package, cx));
        if canceling { toast } else { toast.cancel(|cx| {
            Packaging::global(cx).update(cx, |packaging, cx| packaging.cancel(cx));
        }) }
    }

    fn apply(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Step(text) => {
                self.log.editor(Level::Info, format!("— {text}"));
                let (label, done) = stage(&text);
                self.advance(Some(label), done);
            }
            Message::Cargo(CargoOutput::Percent(percent)) => self.advance(None, f32::from(percent) / 100. * CRATES),
            Message::Cargo(CargoOutput::Line(text)) => self.log.editor(Level::Info, text),
            Message::Diagnostic(text) => {
                let level = if text.trim_start().starts_with("error") { Level::Error } else { Level::Warn };
                for line in text.lines() {
                    self.log.editor(level, line);
                }
            }
            Message::Done(Ok((dist_dir, summary))) => {
                if let (Status::Running(progress), Some((root, configuration))) = (&self.status, self.timing.take()) {
                    remember_time(&root, configuration, progress.since.elapsed());
                }
                let title = trf("{name} is ready", &[("name", &self.name)]);
                self.log.editor(Level::Info, summary.clone());
                self.log.divider(Level::Info, title.clone());
                log(Level::Info, format!("{title}: {summary}"), cx);
                let folder = dist_dir.clone();
                Toast::success(title)
                    .text(tr("The packaged game is in its folder."))
                    .action(tr("Open Folder"), move |cx| cx.reveal_path(&folder))
                    .action(tr("Show Log"), |cx| OutputLogPanel::reveal(LogView::Package, cx))
                    .replace(self.toast, cx);
                self.status = Status::Done { dist_dir, summary };
            }
            Message::Done(Err(_)) if self.cancel.requested() => {
                let title = trf("Packaging {name} canceled", &[("name", &self.name)]);
                self.log.divider(Level::Warn, title.clone());
                log(Level::Info, title.clone(), cx);
                Toast::info(title).text(tr("What was already compiled is kept: the next one starts from there.")).replace(self.toast, cx);
                self.status = Status::Idle;
            }
            Message::Done(Err(err)) => {
                let text = format!("{err:#}");
                let title = trf("Packaging {name} failed", &[("name", &self.name)]);
                self.log.editor(Level::Error, text.clone());
                self.log.divider(Level::Error, title.clone());
                log(Level::Error, format!("{title}: {text}"), cx);
                Toast::error(title).text(text.clone()).action(tr("Show Log"), |cx| OutputLogPanel::reveal(LogView::Package, cx)).replace(self.toast, cx);
                self.status = Status::Failed(text);
            }
        }
    }

    fn advance(&mut self, label: Option<SharedString>, done: f32) {
        if let Status::Running(progress) = &mut self.status {
            progress.advance(done);
            if let Some(label) = label {
                progress.step = label;
            }
        }
    }
}

fn log(level: Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

fn run(project: oxide_project::Project, request: Request, cancel: Cancel, sender: &mpsc::Sender<Message>) -> Result<(PathBuf, String)> {
    let manifest = project.game_dir()?.join("Cargo.toml");
    let packager = OxpakPackager { project: Some(project.root.clone()), import: ImportOptions::for_project(&project)? };
    let (steps, compiling) = (sender.clone(), sender.clone());
    let report = package(PackageOptions {
        project: Some(project),
        out_dir: Some(request.out_dir),
        zip: request.zip,
        cancel,
        profile: request.configuration.profile().to_owned(),
        assets: Some(Box::new(packager)),
        progress: Some(Box::new(move |text: &str| {
            let message = match text.strip_prefix("[oxide-package] ") {
                Some(step) => Message::Step(step.to_owned()),
                None => Message::Diagnostic(strip_ansi(text)),
            };
            let _ = steps.send(message);
        })),
        on_cargo: Some(Box::new(move |output| {
            let _ = compiling.send(Message::Cargo(output));
        })),
        ..PackageOptions::new(manifest)
    })?;
    let mib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
    let mut summary = format!("{} ({:.0} MiB", report.dist_dir.display(), mib(report.sizes.dist_dir));
    if let Some(zip) = report.sizes.zip {
        summary.push_str(&format!(", zip {:.0} MiB", mib(zip)));
    }
    summary.push_str(&format!(") in {:.0} s", report.timings.total_s));
    Ok((report.dist_dir, summary))
}

/// Removes the ANSI colors of the rustc messages.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The proposed folder: that of `[package] output` of the project.
pub fn default_request(cx: &App) -> Option<Request> {
    let project = ProjectState::global(cx).read(cx);
    let out_dir = project.current.as_ref()?.project.output_dir();
    Some(Request { out_dir, configuration: Configuration::Shipping, zip: true })
}

// ---- Window -----------------------------------------------------------------

struct OpenPackaging(WindowHandle<Root>);
impl Global for OpenPackaging {}

pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenPackaging>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let Some(request) = default_request(cx) else {
        log(Level::Warn, tr("Open a project to package it.").to_string(), cx);
        return;
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(620.), px(340.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(tr("Package Project")), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| {
            let packaging = Packaging::global(cx);
            cx.observe(&packaging, |_, _, cx| cx.notify()).detach();
            PackagingView { request, packaging, error: None }
        });
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenPackaging(handle)),
        Err(err) => log(Level::Error, format!("{err:#}"), cx),
    }
}

struct PackagingView {
    request: Request,
    packaging: Entity<Packaging>,
    error: Option<String>,
}

impl PackagingView {
    fn browse(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("Output Folder")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.request.out_dir = path;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn row(label: SharedString, control: impl IntoElement) -> impl IntoElement {
    div().flex().items_center().gap_3().child(div().w(px(110.)).flex_none().text_sm().child(label)).child(control)
}

impl Render for PackagingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let status = self.packaging.read(cx).status.clone();
        let running = matches!(status, Status::Running(_));
        let canceling = running && self.packaging.read(cx).cancel.requested();
        let configuration = self.request.configuration;
        let zip = self.request.zip;
        let mut configurations = div().flex().gap_1();
        for item in Configuration::ALL {
            configurations = configurations.child(ui::tool_button(item.key(), tr(item.label()), item == configuration, cx.listener(move |this, _, _, cx| {
                this.request.configuration = item;
                cx.notify();
            })));
        }
        let (text, color) = match &status {
            Status::Idle => (tr("The first Shipping build compiles everything and can take many minutes.").to_string(), ui::TEXT_DIM),
            Status::Running(_) if canceling => (tr("Canceling…").to_string(), ui::WARN),
            Status::Running(progress) => {
                let left = progress.left().map(|left| format!(" · {left}")).unwrap_or_default();
                (format!("{} {:.0}%{left}", progress.step, progress.fraction * 100.), ui::ACCENT)
            }
            Status::Done { summary, .. } => (summary.clone(), ui::OK),
            Status::Failed(error) => (trf("Failed: {error}", &[("error", error)]).to_string(), ui::ERROR),
        };
        let done = match &status {
            Status::Done { dist_dir, .. } => Some(dist_dir.clone()),
            _ => None,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().text_sm().child(tr("Package Project")))
                    .child(titlebar::drag_area("package-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .child(row(
                        tr("Output folder"),
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_sm().child(self.request.out_dir.display().to_string()))
                            .child(ui::tool_button("package-browse", tr("Browse…"), false, cx.listener(|this, _, _, cx| this.browse(cx)))),
                    ))
                    .child(row(tr("Configuration"), configurations))
                    .child(row(
                        tr("Zip archive"),
                        ui::tool_button("package-zip", if zip { tr("On") } else { tr("Off") }, zip, cx.listener(|this, _, _, cx| {
                            this.request.zip = !this.request.zip;
                            cx.notify();
                        })),
                    ))
                    .child(
                        div()
                            .id("package-status")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .text_xs()
                            .text_color(rgb(color))
                            .child(self.error.clone().unwrap_or(text)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                ui::icon_button("package-settings", "project-settings", Some(tr("Project Settings…")), false, |_, _, cx| {
                                    crate::project_settings::open_or_explain(Some("game"), cx)
                                })
                                .tooltip(ui::tooltip(tr("The icon, the name and the version of the game"))),
                            )
                            .child(div().flex_1())
                            .children(done.map(|dir| ui::tool_button("package-open", tr("Open Folder"), false, move |_, _, cx| cx.reveal_path(&dir))))
                            .child(
                                ui::tool_button("package-start", if running { tr("Cancel Packaging") } else { tr("Package") }, !running, cx.listener(move |this, _, window, cx| {
                                    if running {
                                        this.packaging.update(cx, |packaging, cx| packaging.cancel(cx));
                                        return;
                                    }
                                    let request = this.request.clone();
                                    this.error = this.packaging.update(cx, |packaging, cx| packaging.start(request, cx)).err().map(|err| format!("{err:#}"));
                                    // From here on the progress is in the notice.
                                    if this.error.is_none() {
                                        window.remove_window();
                                    }
                                    cx.notify();
                                }))
                                .when(canceling, |this| this.opacity(0.5)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{blend, remaining};
    use std::time::Duration;

    #[test]
    fn the_last_package_counts_most_at_the_start() {
        let seconds = Duration::from_secs;
        // Only the last package: 10 minutes, one has passed.
        assert_eq!(blend(None, Some(seconds(600)), seconds(60), 0.), Some(seconds(540)));
        // Halfway they are worth the same.
        assert_eq!(blend(Some(seconds(100)), Some(seconds(600)), seconds(300), 0.5), Some(seconds(200)));
        // This one already lasts longer than the last: only the progress counts.
        assert_eq!(blend(Some(seconds(30)), Some(seconds(600)), seconds(700), 0.2), Some(seconds(30)));
        assert_eq!(blend(None, None, seconds(5), 0.), None);
        // Compilation already cached: at 90% after a few seconds a tenth of the last remains.
        assert_eq!(blend(None, Some(seconds(460)), seconds(4), 0.9).map(|left| left.as_secs()), Some(46));
    }

    #[test]
    fn the_time_left_follows_what_is_done() {
        let seconds = Duration::from_secs;
        assert_eq!(remaining(seconds(60), 0.25), Some(seconds(180)));
        // At the start there is nothing to estimate from.
        assert_eq!(remaining(seconds(2), 0.25), None);
        assert_eq!(remaining(seconds(60), 0.), None);
        assert_eq!(remaining(seconds(60), 1.), Some(seconds(0)));
    }

    #[test]
    fn colors_are_removed_from_compiler_messages() {
        assert_eq!(super::strip_ansi("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: no"), "error: no");
    }
}
