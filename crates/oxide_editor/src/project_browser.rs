//! The Project Browser, the editor's first window as in Unreal: recent
//! projects, Open (a `.oxideprj`) and New Project from a template.
//!
//! New Project shows the engine's templates (`templates/<id>/`, see
//! `oxide_devloop::template`) as cards with their preview; the default one
//! (Blank) is selected. Once a project is chosen the window closes and the
//! editor proper opens, builds and starts the project's game. With
//! `--project <folder>` the editor skips this window (for the CLI and AI
//! agents, which can also use `project.templates`, `project.browser`,
//! `project.open` and `project.new` from the control API while it is open).
//! The bar at the bottom shows the version and the updates, with About, so
//! neither needs an open project.

use gpui_component::scroll::ScrollableElement as _;
use crate::i18n::{tr, trf};
use crate::settings::{self, RecentProject, Settings};
use crate::ui;
use crate::workspace::titlebar;
use crate::workspace::unsaved::{Leaving, confirm_leaving};
use anyhow::{Context as _, Result, bail};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, IntoElement, ObjectFit, PathPromptOptions, Render,
    SharedString, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, img,
    prelude::*, px, rgb, size,
};
use gpui_component::Root;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_devloop::template::{self, TemplateInfo};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct OpenBrowser(WindowHandle<Root>, Entity<ProjectBrowser>);

impl Global for OpenBrowser {}

/// Opens the Project Browser (or brings it to the front).
pub fn open(cx: &mut App) {
    open_with(None, cx);
}

/// Like [`open`], with the error of the project that did not open.
pub fn open_with(error: Option<String>, cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenBrowser>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1180.), px(680.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(tr("Oxide Project Browser")),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut browser = None;
    let opened = cx.open_window(options, |window, cx| {
        // Closing the browser without an open project closes the editor.
        window.on_window_should_close(cx, |_, cx| {
            if crate::workspace::Workspace::try_global(cx).is_none() {
                cx.quit();
            }
            true
        });
        let view = cx.new(|cx| {
            // The footer shows the updates, and the toasts are drawn here too.
            cx.observe(&crate::updates::Updates::global(cx), |_, _, cx| cx.notify()).detach();
            let toasts = crate::toasts::Toasts::global(cx);
            cx.observe(&toasts, |_, _, cx| cx.notify()).detach();
            ProjectBrowser::new(error)
        });
        // Kept, so the control API can fill in the form.
        browser = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    match (opened, browser) {
        (Ok(handle), Some(view)) => {
            cx.set_global(OpenBrowser(handle, view));
            // Over the browser, once it is on screen.
            cx.defer(|cx| {
                crate::changelog::open_if_new(cx);
            });
        }
        (Ok(_), None) => eprintln!("cannot open the Project Browser"),
        (Err(err), _) => eprintln!("cannot open the Project Browser: {err}"),
    }
}

/// The engine's project templates, in display order.
pub fn templates() -> Result<Vec<TemplateInfo>> {
    let engine_root = template::engine_root().context("the OxideEngine folder is unknown")?;
    template::engine_templates(&engine_root)
}

/// `project.templates`: the templates and the default one.
pub fn templates_json() -> Result<Value> {
    let templates = templates()?;
    let default = template::find_template(&templates, None)?.id.clone();
    Ok(json!({ "templates": templates, "default": default }))
}

/// `project.browser`: opens the browser and fills in the New Project form
/// as if typed. Answers with the form.
pub fn fill_form(template: Option<&str>, name: Option<&str>, location: Option<&str>, cx: &mut App) -> Result<Value> {
    open(cx);
    let (handle, view) = cx.try_global::<OpenBrowser>().map(|open| (open.0, open.1.clone())).context("the Project Browser did not open")?;
    handle
        .update(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                this.ensure_inputs(window, cx);
                if let Some(id) = template {
                    anyhow::ensure!(this.templates.iter().any(|t| t.id == id), "there is no template `{id}`");
                    this.selected = Some(id.to_owned());
                }
                for (input, value) in [(&this.name, name), (&this.location, location)] {
                    if let (Some((input, _)), Some(value)) = (input, value) {
                        input.update(cx, |input, cx| input.set_value(value.to_owned(), window, cx));
                    }
                }
                cx.notify();
                let (name, location) = this.values(cx);
                Ok(json!({ "template": this.selected, "name": name, "location": location }))
            })
        })
        .map_err(|err| anyhow::anyhow!("the Project Browser window is closed: {err}"))?
}

/// The browser window, if it is open.
pub fn window(cx: &App) -> Option<AnyWindowHandle> {
    let handle = cx.try_global::<OpenBrowser>()?.0;
    Some(handle.into())
}

/// Closes the browser (after opening a project).
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenBrowser>().map(|open| open.0) {
        cx.remove_global::<OpenBrowser>();
        // Deferred: the close often comes from a click inside the browser
        // itself, while its window is handling the event.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// The folder proposed for new projects: `Documents\OxideProjects`.
pub fn default_location() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join("Documents").join("OxideProjects"))
        .unwrap_or_else(|| PathBuf::from("OxideProjects"))
}

/// Creates a project from a template (`oxide new`): the game crate plus
/// `<name>.oxideprj` and `Content/` in the folder `location/name`. Without
/// `template`, the default one.
pub fn create_project(location: &Path, name: &str, template: Option<&str>) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        bail!("the project needs a name");
    }
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        bail!("the name cannot contain \\ / : * ? \" < > |");
    }
    let dir = location.join(name);
    let engine_root = template::engine_root().context("the OxideEngine folder is unknown")?;
    let project = template::create_project(&template::NewGame {
        dir,
        name: None,
        title: Some(name.to_owned()),
        engine_root,
        template: template.map(str::to_owned),
    })?;
    Ok(project.root)
}

fn enter(path: &Path, browser: &WeakEntity<ProjectBrowser>, cx: &mut App) {
    if let Err(err) = crate::enter_project(path, None, cx) {
        let _ = browser.update(cx, |this, cx| {
            this.error = Some(format!("{err:#}"));
            cx.notify();
        });
    }
}

struct ProjectBrowser {
    name: Option<(Entity<InputState>, Subscription)>,
    location: Option<(Entity<InputState>, Subscription)>,
    error: Option<String>,
    /// What is being done (creating the project).
    busy: Option<String>,
    /// The engine's templates; empty if they could not be read (`error` says why).
    templates: Vec<TemplateInfo>,
    /// The id of the chosen template.
    selected: Option<String>,
}

impl ProjectBrowser {
    fn new(error: Option<String>) -> Self {
        let (templates, template_error) = match templates() {
            Ok(templates) => (templates, None),
            Err(err) => (Vec::new(), Some(trf("Cannot read the project templates: {error}", &[("error", &format!("{err:#}"))]))),
        };
        let selected = template::find_template(&templates, None).ok().map(|template| template.id.clone());
        Self { name: None, location: None, error: error.or(template_error), busy: None, templates, selected }
    }

    fn selected_template(&self) -> Option<&TemplateInfo> {
        self.templates.iter().find(|template| Some(&template.id) == self.selected.as_ref())
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("MyGame"), window, cx);
                input
            });
            let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.create(window, cx);
                }
                cx.notify();
            });
            self.name = Some((input, subscription));
        }
        if self.location.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(default_location().display().to_string(), window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify());
            self.location = Some((input, subscription));
        }
    }

    fn values(&self, cx: &App) -> (String, PathBuf) {
        let name = self.name.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default();
        let location = self.location.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default();
        (name.trim().to_owned(), PathBuf::from(location.trim()))
    }

    fn create(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        // First it asks about the changes of the open project: with Cancel no
        // half-made new project is left.
        let this = cx.weak_entity();
        let create = move |cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.create_now(cx));
        };
        confirm_leaving(Leaving::Project, create, cx);
    }

    fn create_now(&mut self, cx: &mut Context<Self>) {
        let (name, location) = self.values(cx);
        let template = self.selected.clone();
        self.error = None;
        self.busy = Some(trf("Creating {name}…", &[("name", &name)]));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let created = cx.background_executor().spawn(async move { create_project(&location, &name, template.as_deref()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match created {
                    Ok(root) => {
                        let this = cx.weak_entity();
                        cx.defer(move |cx| enter(&root, &this, cx));
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves to the project, first asking about the unsaved changes of
    /// the open one.
    fn enter(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        confirm_leaving(Leaving::Project, move |cx| enter(&path, &this, cx), cx);
    }

    fn open_from_disk(&mut self, cx: &mut Context<Self>) {
        // A file picker, as for Unreal's .uproject: the project's
        // `.oxideprj` is chosen. On Windows the same dialog cannot
        // choose both files and folders (with folders it becomes a
        // folders-only picker).
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Open Project")),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let path = match result {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    Ok(Ok(None)) => None,
                    // Before, the dialog errors were lost: now they are seen.
                    Ok(Err(err)) => {
                        this.error = Some(trf("Cannot show the file picker: {error}", &[("error", &format!("{err:#}"))]));
                        None
                    }
                    Err(_) => None,
                };
                if let Some(path) = path {
                    this.enter(path, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_recent(&self, recent: &[RecentProject], cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().id("recent-projects").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_col().gap_1().p_2();
        if recent.is_empty() {
            list = list.child(
                div().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No recent projects. Create a new one, or open one from disk.")),
            );
        }
        for (index, project) in recent.iter().enumerate() {
            let exists = oxide_project::project::project_file_in(&project.path).is_some();
            let path = project.path.clone();
            let forget = project.path.clone();
            let initial: String = project.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            list = list.child(
                div()
                    .id(("recent", index))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded(px(4.))
                    .bg(rgb(0x2a2a2a))
                    .when(exists, |row| row.cursor_pointer().hover(|row| row.bg(rgb(ui::ROW_HOVER))))
                    .when(!exists, |row| row.opacity(0.5))
                    .child(
                        div()
                            .w(px(44.))
                            .h(px(44.))
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .bg(rgb(0x1d3d5e))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_lg()
                            .text_color(rgb(0xffffff))
                            .child(initial),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(div().text_sm().child(project.name.clone()))
                            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(project.path.display().to_string()))
                            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if exists {
                                trf("Last opened {when}", &[("when", &ago(project.opened))])
                            } else {
                                tr("Missing: the project folder was moved or deleted").to_string()
                            })),
                    )
                    .child(
                        // An icon, so the narrow column keeps the name and the path on one line.
                        ui::icon_button(("recent-forget", index), "trash", None, false, move |_, _, cx| {
                            // Without this the click would also open the row's project.
                            cx.stop_propagation();
                            settings::forget_project(&forget, cx);
                        })
                        .flex_shrink_0()
                        .tooltip(ui::tooltip(tr("Remove from the list (the project folder stays on disk)"))),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !exists {
                            return;
                        }
                        this.enter(path.clone(), cx);
                    })),
            );
        }
        list
    }

    /// The template cards, like the template grid of Unreal's New Project
    /// dialog: preview and name; the chosen one is outlined.
    fn render_templates(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut grid = div().id("template-grid").flex_1().min_h(px(0.)).overflow_y_scrollbar().flex().flex_wrap().content_start().gap_3().p_3();
        for (index, template) in self.templates.iter().enumerate() {
            let selected = self.selected.as_ref() == Some(&template.id);
            let id = template.id.clone();
            grid = grid.child(
                div()
                    .id(("template", index))
                    .w(px(CARD_WIDTH))
                    .flex()
                    .flex_col()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .border_2()
                    .border_color(rgb(if selected { ui::ACCENT } else { 0x2a2a2a }))
                    .bg(rgb(if selected { 0x1d3d5e } else { 0x2a2a2a }))
                    .cursor_pointer()
                    .when(!selected, |card| card.hover(|card| card.bg(rgb(ui::ROW_HOVER))))
                    .child(preview(template, CARD_WIDTH - 4.))
                    .child(div().px_2().py_1p5().text_sm().child(template.name.clone()))
                    .tooltip(ui::tooltip(template.description.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id.clone());
                        cx.notify();
                    })),
            );
        }
        div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().pl_3().pt_3().pb_1().child(crate::icons::icon("project-template", ui::TEXT_DIM, 14.)))
                    .child(heading(tr("New Project"))),
            )
            .child(div().px_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Choose a template: the project starts from its level and its code.")))
            .child(grid)
    }

    /// The chosen template (large preview, description) and the form that
    /// creates the project.
    fn render_details(
        &self,
        target: Option<PathBuf>,
        name_input: Entity<InputState>,
        location_input: Entity<InputState>,
        busy: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let template = self.selected_template();
        let can_create = target.is_some() && template.is_some();
        div()
            .w(px(DETAILS_WIDTH))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .children(template.map(|template| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().rounded(px(4.)).overflow_hidden().child(preview(template, DETAILS_WIDTH - 24.)))
                    .child(div().text_base().font_weight(gpui::FontWeight::MEDIUM).child(template.name.clone()))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(template.description.clone()))
            }))
            .child(div().flex_1())
            .child(div().px_3().text_sm().child(tr("Name")))
            .child(div().px_3().child(Input::new(&name_input).small()))
            .child(div().px_3().text_sm().child(tr("Location")))
            .child(div().px_3().child(Input::new(&location_input).small()))
            .child(div().px_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(match &target {
                Some(target) => trf("Folder: {path}", &[("path", &target.display())]),
                None => tr("Type a name for the project").to_string(),
            }))
            .child(
                div().px_3().pt_1().pb_3().child(
                    ui::tool_button("browser-create", busy.clone().unwrap_or_else(|| tr("Create Project").to_string()), can_create, cx.listener(|this, _, window, cx| this.create(window, cx)))
                        .tooltip(ui::tooltip(tr("Create the project from the chosen template and open it (Enter)")))
                        .when(!can_create || busy.is_some(), |this| this.opacity(0.5)),
                ),
            )
    }
}

/// Width of a template card.
const CARD_WIDTH: f32 = 200.;
/// Width of the column with the chosen template and the form.
const DETAILS_WIDTH: f32 = 340.;

/// A template's preview at `width`, 16:9; its icon when it has no image.
fn preview(template: &TemplateInfo, width: f32) -> impl IntoElement {
    let height = (width * 9. / 16.).round();
    div()
        .w(px(width))
        .h(px(height))
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(0x1a1a1a))
        .child(match template.preview_path() {
            Some(file) => img(file).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => crate::icons::icon("project-template", ui::TEXT_DIM, 32.).into_any_element(),
        })
}

/// "3 minutes ago", "2 days ago".
fn ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let elapsed = now.saturating_sub(seconds);
    match elapsed {
        0..60 => tr("just now").to_string(),
        60..3600 => trf("{n} min ago", &[("n", &(elapsed / 60))]),
        3600..86400 => trf("{n} h ago", &[("n", &(elapsed / 3600))]),
        _ => trf("{n} days ago", &[("n", &(elapsed / 86400))]),
    }
}

/// Height of the bar at the bottom of the window.
const FOOTER_HEIGHT: f32 = 34.;

/// The bar at the bottom: the version, what is known about updates with the
/// button for the next step, and About. Also reachable from the CLI:
/// `update.status`, `update.check`, `update.install`, `command.run help.about`.
fn footer(cx: &App) -> impl IntoElement {
    let state = &crate::updates::Updates::global(cx).read(cx).state;
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_3()
        .h(px(FOOTER_HEIGHT))
        .px_3()
        .border_t_1()
        .border_color(rgb(ui::BORDER))
        .bg(rgb(0x151515))
        .text_xs()
        .text_color(rgb(ui::TEXT_DIM))
        .child(crate::help::version_label())
        .children(crate::updates::status_text(state).map(|text| div().child(text)))
        .children(crate::updates::status_action(state).map(|(label, run)| {
            ui::icon_button("browser-update", "update", Some(label.clone()), false, move |_, _, cx| run(cx)).tooltip(ui::tooltip(label))
        }))
        .child(div().flex_1())
        .child(
            ui::icon_button("browser-about", "info", Some(tr("About OxideEngine")), false, |_, _, cx| crate::help::open_about(cx))
                .tooltip(ui::tooltip(tr("About OxideEngine"))),
        )
}

fn heading(text: SharedString) -> impl IntoElement {
    div()
        .px_3()
        .pt_3()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(ui::TEXT_DIM))
        .child(text.to_uppercase())
}

impl Render for ProjectBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(Settings::global(cx).rem_size()));
        self.ensure_inputs(window, cx);
        let recent = Settings::global(cx).recent_projects.clone();
        let (name, location) = self.values(cx);
        let target = if name.is_empty() { None } else { Some(location.join(&name)) };
        let name_input = self.name.as_ref().map(|(input, _)| input.clone()).expect("created above");
        let location_input = self.location.as_ref().map(|(input, _)| input.clone()).expect("created above");
        let busy = self.busy.clone();

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(settings::ui_font(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().flex().items_center().child(crate::icons::icon("project-browser", 0xdb4316, 15.)))
                    .child(div().pl_2().text_sm().child(tr("Oxide Project Browser")))
                    .child(titlebar::drag_area("browser-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .w(px(330.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(rgb(ui::BORDER))
                            .child(heading(tr("Recent Projects")))
                            .child(self.render_recent(&recent, cx))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .p_3()
                                    .border_t_1()
                                    .border_color(rgb(ui::BORDER))
                                    .child(ui::tool_button("browser-open", tr("Open Project…"), false, cx.listener(|this, _, _, cx| this.open_from_disk(cx)))),
                            ),
                    )
                    .child(self.render_templates(cx))
                    .child(self.render_details(target, name_input, location_input, busy, cx)),
            )
            .children(self.error.clone().map(|error| {
                div().px_3().py_2().border_t_1().border_color(rgb(ui::BORDER)).text_sm().text_color(rgb(ui::ERROR)).child(error)
            }))
            .child(footer(cx))
            .children(crate::toasts::render_visible(FOOTER_HEIGHT, cx))
    }
}
