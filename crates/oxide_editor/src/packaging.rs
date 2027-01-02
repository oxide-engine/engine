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

mod estimate;
use estimate::{COMPILING, Estimate, Left, Times};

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
    configuration: Configuration,
    fraction: f32,
    since: Instant,
    estimate: Estimate,
}

impl Progress {
    fn new(configuration: Configuration, previous: Option<Times>) -> Self {
        let estimate = Estimate::new(configuration == Configuration::Shipping, previous);
        Self { step: tr("Starting…"), configuration, fraction: 0., since: Instant::now(), estimate }
    }

    /// Seconds from the start.
    fn now(&self) -> f32 {
        self.since.elapsed().as_secs_f32()
    }

    /// What `oxide_build` and cargo say.
    fn step(&mut self, step: &str) {
        let (label, done) = stage(step);
        self.step = label;
        let now = self.now();
        if done >= COMPILING {
            self.estimate.rest(done, now);
        } else if step.starts_with("building") {
            self.estimate.compile(now);
        }
    }

    fn cargo(&mut self, output: &CargoOutput) {
        let now = self.now();
        match output {
            CargoOutput::Units { done, total } => self.estimate.units(*done, *total, now),
            CargoOutput::Line(text) => {
                if let Some(name) = text.trim_start().strip_prefix("Compiling ").and_then(|rest| rest.split_whitespace().next()) {
                    self.estimate.starts(name, now);
                }
            }
        }
        if self.estimate.in_program() {
            self.step = match self.configuration {
                Configuration::Shipping => tr("Optimizing the whole game…"),
                Configuration::Development => tr("Linking the game…"),
            };
        }
    }

    /// The time passes: the bar goes on inside a step too.
    fn tick(&mut self) {
        self.fraction = self.estimate.fraction(self.now());
    }

    /// "about 4 min left", when there is something to estimate it from; for a long step without
    /// an end in sight, for how long it has been going on.
    fn left(&self) -> Option<String> {
        let minutes = |time: Duration| time.as_secs().div_ceil(60);
        Some(match self.estimate.left(self.now()) {
            Left::About(left) if left.as_secs() == 0 => return (self.fraction > COMPILING).then(|| tr("almost done").to_string()),
            Left::About(left) if left.as_secs() <= 60 => tr("less than a minute left").to_string(),
            Left::About(left) => trf("about {minutes} min left", &[("minutes", &minutes(left))]),
            Left::SoFar(time) if time.as_secs() < 60 && self.configuration == Configuration::Shipping => tr("it is the longest step").to_string(),
            Left::SoFar(time) if time.as_secs() >= 60 => trf("{minutes} min so far", &[("minutes", &(time.as_secs() / 60))]),
            Left::SoFar(_) | Left::Unknown => return None,
        })
    }
}

/// The durations of a project's packages, per configuration, in
/// `.oxide/package-times.json`: they are used to estimate the next one.
fn times_file(root: &std::path::Path) -> PathBuf {
    root.join(".oxide").join("package-times.json")
}

fn previous_times(root: &std::path::Path, configuration: Configuration) -> Option<Times> {
    let text = std::fs::read_to_string(times_file(root)).ok()?;
    let times: serde_json::Map<String, Value> = serde_json::from_str(&text).ok()?;
    serde_json::from_value(times.get(configuration.key())?.clone()).ok()
}

fn remember_times(root: &std::path::Path, configuration: Configuration, took: Times) {
    let file = times_file(root);
    let mut times: serde_json::Map<String, Value> =
        std::fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    times.insert(configuration.key().to_owned(), json!(took));
    let written = std::fs::create_dir_all(root.join(".oxide")).and_then(|()| std::fs::write(&file, Value::Object(times).to_string()));
    if let Err(error) = written {
        eprintln!("cannot write {}: {error}", file.display());
    }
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

/// A step of `oxide_build`, told to whoever is watching, and how much of the bar comes before it.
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
        self.status = Status::Running(Progress::new(request.configuration, previous_times(&project.root, request.configuration)));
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
                    if let Status::Running(progress) = &mut this.status {
                        progress.tick();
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
                if let Status::Running(progress) = &mut self.status {
                    progress.step(&text);
                }
            }
            Message::Cargo(output) => {
                if let Status::Running(progress) = &mut self.status {
                    progress.cargo(&output);
                }
                if let CargoOutput::Line(text) = output {
                    self.log.editor(Level::Info, text);
                }
            }
            Message::Diagnostic(text) => {
                let level = if text.trim_start().starts_with("error") { Level::Error } else { Level::Warn };
                for line in text.lines() {
                    self.log.editor(level, line);
                }
            }
            Message::Done(Ok((dist_dir, summary))) => {
                if let (Status::Running(progress), Some((root, configuration))) = (&self.status, self.timing.take()) {
                    remember_times(&root, configuration, progress.estimate.times(progress.now()));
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
    use super::*;

    fn cargo(line: &str) -> CargoOutput {
        CargoOutput::Line(line.to_owned())
    }

    #[test]
    fn the_last_crate_is_a_step_of_its_own() {
        let mut progress = Progress::new(Configuration::Shipping, None);
        progress.step("building game/game");
        progress.cargo(&CargoOutput::Units { done: 3, total: 1190 });
        progress.cargo(&cargo("   Compiling bevy_ecs v0.20.1"));
        progress.tick();
        assert_eq!((progress.step.clone(), progress.left()), (tr("Compiling the game…"), None));
        progress.cargo(&CargoOutput::Units { done: 1189, total: 1190 });
        progress.tick();
        assert_eq!(progress.step, tr("Optimizing the whole game…"));
        assert!(progress.fraction < COMPILING);
        progress.step("distribution folder");
        progress.tick();
        assert_eq!((progress.step.clone(), progress.fraction, progress.left()), (tr("Copying the game…"), COMPILING, None));
    }

    #[test]
    fn a_step_without_an_end_says_how_long_it_has_been() {
        let mut progress = Progress::new(Configuration::Shipping, None);
        progress.step("building game/game");
        progress.cargo(&CargoOutput::Units { done: 1189, total: 1190 });
        assert_eq!(progress.left().as_deref(), Some("it is the longest step"));
        progress.since = Instant::now().checked_sub(Duration::from_secs(390)).unwrap();
        assert_eq!(progress.left().as_deref(), Some("6 min so far"));
        // With the last package, when it ends.
        let mut progress = Progress::new(Configuration::Shipping, Some(Times { total: 1118., program: Some(1110.), rest: 4. }));
        progress.step("building game/game");
        assert_eq!(progress.left().as_deref(), Some("about 19 min left"));
        progress.cargo(&CargoOutput::Units { done: 1189, total: 1190 });
        progress.since = Instant::now().checked_sub(Duration::from_secs(600)).unwrap();
        assert_eq!(progress.left().as_deref(), Some("about 9 min left"));
    }

    #[test]
    fn the_times_of_a_package_are_for_the_next_one() {
        let root = std::env::temp_dir().join(format!("oxide-package-times-{}", std::process::id()));
        let times = Times { total: 1970., program: Some(1125.), rest: 17. };
        remember_times(&root, Configuration::Shipping, times);
        assert_eq!((previous_times(&root, Configuration::Shipping), previous_times(&root, Configuration::Development)), (Some(times), None));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn colors_are_removed_from_compiler_messages() {
        assert_eq!(super::strip_ansi("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: no"), "error: no");
    }
}
