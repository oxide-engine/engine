//! File › Package Project…: la build di distribuzione del progetto aperto
//! (`oxide_build`), come `oxide package` da riga di comando.
//!
//! La finestra sceglie cartella, configurazione e zip; il lavoro gira in un
//! thread a parte. L'avanzamento è in un avviso (e nella finestra, se la si
//! riapre), il log completo nell'Output Log, sotto Package.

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
use oxide_build::package::{PackageOptions, package};
use oxide_import::{ImportOptions, OxpakPackager};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Configuration {
    /// Profilo `dist`: ottimizzazione completa, il gioco da distribuire.
    Shipping,
    /// Profilo `development`: si compila molto prima, per provare il pacchetto.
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
    Running { step: SharedString, fraction: f32, since: Instant },
    Done { dist_dir: PathBuf, summary: String },
    Failed(String),
}

enum Message {
    Step(String),
    Cargo(CargoOutput),
    Diagnostic(String),
    Done(Result<(PathBuf, String)>),
}

/// Il packaging in corso o l'ultimo finito.
pub struct Packaging {
    status: Status,
    /// Tutto quello che il packaging dice, separato dal log dell'editor.
    pub log: LogBuffer,
    /// Il nome del progetto in corso e il suo avviso.
    name: String,
    toast: ToastId,
}

/// Quanta parte del lavoro è la compilazione.
const COMPILING: f32 = 0.9;

/// Un passo di `oxide_build`, detto a chi guarda, e quanto è già fatto.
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
        let packaging = cx.new(|_| Packaging { status: Status::Idle, log: LogBuffer::default(), name: String::new(), toast: 0 });
        cx.set_global(GlobalPackaging(packaging.clone()));
        packaging
    }

    pub fn running(&self) -> bool {
        matches!(self.status, Status::Running { .. })
    }

    pub fn to_json(&self) -> Value {
        match &self.status {
            Status::Idle => json!({ "state": "idle" }),
            Status::Running { step, fraction, since } => {
                json!({ "state": "running", "step": step.as_str(), "progress": fraction, "seconds": since.elapsed().as_secs() })
            }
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
        self.status = Status::Running { step: tr("Starting…"), fraction: 0., since: Instant::now() };
        self.toast = self.progress_toast().show(cx);
        std::thread::Builder::new()
            .name("packaging".into())
            .spawn(move || {
                let result = run(project, request, &sender);
                let _ = sender.send(Message::Done(result));
            })
            .context("cannot start the packaging thread")?;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let messages: Vec<Message> = receiver.try_iter().collect();
                let running = this.update(cx, |this, cx| {
                    let news = !messages.is_empty();
                    for message in messages {
                        this.apply(message, cx);
                    }
                    if news && this.running() {
                        this.progress_toast().replace(this.toast, cx);
                    }
                    cx.notify();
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
        let Status::Running { step, fraction, .. } = &self.status else { unreachable!("solo mentre lavora") };
        Toast::info(trf("Packaging {name}", &[("name", &self.name)]))
            .text(step.clone())
            .progress((*fraction > 0.).then_some(*fraction))
            .action(tr("Show Log"), |cx| OutputLogPanel::reveal(LogView::Package, cx))
    }

    fn apply(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Step(text) => {
                self.log.editor(Level::Info, format!("— {text}"));
                let (label, done) = stage(&text);
                self.advance(Some(label), done);
            }
            Message::Cargo(CargoOutput::Percent(percent)) => self.advance(None, f32::from(percent) / 100. * COMPILING),
            Message::Cargo(CargoOutput::Line(text)) => self.log.editor(Level::Info, text),
            Message::Diagnostic(text) => {
                let level = if text.trim_start().starts_with("error") { Level::Error } else { Level::Warn };
                for line in text.lines() {
                    self.log.editor(level, line);
                }
            }
            Message::Done(Ok((dist_dir, summary))) => {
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
        if let Status::Running { step, fraction, .. } = &mut self.status {
            *fraction = fraction.max(done);
            if let Some(label) = label {
                *step = label;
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

fn run(project: oxide_project::Project, request: Request, sender: &mpsc::Sender<Message>) -> Result<(PathBuf, String)> {
    let manifest = project.game_dir()?.join("Cargo.toml");
    let packager = OxpakPackager { project: Some(project.root.clone()), import: ImportOptions::for_project(&project)? };
    let (steps, compiling) = (sender.clone(), sender.clone());
    let report = package(PackageOptions {
        out_dir: Some(request.out_dir),
        zip: request.zip,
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

/// Toglie i colori ANSI dei messaggi di rustc.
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

/// La cartella proposta: quella di `[package] output` del progetto.
pub fn default_request(cx: &App) -> Option<Request> {
    let project = ProjectState::global(cx).read(cx);
    let out_dir = project.current.as_ref()?.project.output_dir();
    Some(Request { out_dir, configuration: Configuration::Shipping, zip: true })
}

// ---- Finestra ---------------------------------------------------------------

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
        let running = matches!(status, Status::Running { .. });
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
            Status::Running { step, fraction, since } => (format!("{step} {:.0}% · {} s", fraction * 100., since.elapsed().as_secs()), ui::ACCENT),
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
            .font_family(crate::settings::UI_FONT)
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
                            .overflow_y_scroll()
                            .text_xs()
                            .text_color(rgb(color))
                            .child(self.error.clone().unwrap_or(text)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .children(done.map(|dir| ui::tool_button("package-open", tr("Open Folder"), false, move |_, _, cx| cx.reveal_path(&dir))))
                            .child(
                                ui::tool_button("package-start", if running { tr("Packaging…") } else { tr("Package") }, !running, cx.listener(move |this, _, window, cx| {
                                    if running {
                                        return;
                                    }
                                    let request = this.request.clone();
                                    this.error = this.packaging.update(cx, |packaging, cx| packaging.start(request, cx)).err().map(|err| format!("{err:#}"));
                                    // Da qui in poi l'avanzamento è nell'avviso.
                                    if this.error.is_none() {
                                        window.remove_window();
                                    }
                                    cx.notify();
                                }))
                                .when(running, |this| this.opacity(0.5)),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn colors_are_removed_from_compiler_messages() {
        assert_eq!(super::strip_ansi("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: no"), "error: no");
    }
}
