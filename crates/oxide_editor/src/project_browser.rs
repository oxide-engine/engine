//! Il Project Browser, la prima finestra dell'editor come in Unreal:
//! progetti recenti, Apri (un `.oxideprj`) e Nuovo (dal template del gioco).
//!
//! Scelto un progetto la finestra si chiude e si apre l'editor vero e
//! proprio, che compila e lancia il gioco del progetto. Con
//! `--project <cartella>` l'editor salta questa finestra (serve alla CLI e
//! agli agenti AI, che possono anche usare `project.open` e `project.new`
//! dalla control API mentre la finestra è aperta).

use crate::i18n::{tr, trf};
use crate::settings::{self, RecentProject, Settings};
use crate::ui;
use crate::workspace::titlebar;
use crate::workspace::unsaved::{Leaving, confirm_leaving};
use anyhow::{Context as _, Result, bail};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global, IntoElement, PathPromptOptions, Render,
    SharedString, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*,
    px, rgb, size,
};
use gpui_component::Root;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use std::path::{Path, PathBuf};

struct OpenBrowser(WindowHandle<Root>);

impl Global for OpenBrowser {}

/// Apre (o porta in primo piano) il Project Browser.
pub fn open(cx: &mut App) {
    open_with(None, cx);
}

/// Come [`open`], con l'errore del progetto che non si è aperto.
pub fn open_with(error: Option<String>, cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenBrowser>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(980.), px(600.)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some(tr("Oxide Project Browser")),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        // Chiudere il browser senza un progetto aperto chiude l'editor.
        window.on_window_should_close(cx, |_, cx| {
            if crate::workspace::Workspace::try_global(cx).is_none() {
                cx.quit();
            }
            true
        });
        let view = cx.new(|_| ProjectBrowser { name: None, location: None, error, busy: None });
        cx.new(|cx| Root::new(view, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenBrowser(handle)),
        Err(err) => eprintln!("cannot open the Project Browser: {err}"),
    }
}

/// La finestra del browser, se è aperta.
pub fn window(cx: &App) -> Option<AnyWindowHandle> {
    let handle = cx.try_global::<OpenBrowser>()?.0;
    Some(handle.into())
}

/// Chiude il browser (dopo aver aperto un progetto).
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenBrowser>().map(|open| open.0) {
        cx.remove_global::<OpenBrowser>();
        // Rimandata: la chiusura arriva spesso da un click dentro il browser
        // stesso, mentre la sua finestra sta gestendo l'evento.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// La cartella proposta per i progetti nuovi: `Documenti\OxideProjects`.
pub fn default_location() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join("Documents").join("OxideProjects"))
        .unwrap_or_else(|| PathBuf::from("OxideProjects"))
}

/// Crea un progetto dal template (`oxide new`): il crate del gioco più
/// `<nome>.oxideprj` e `Content/` nella cartella `location/name`.
pub fn create_project(location: &Path, name: &str) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        bail!("the project needs a name");
    }
    if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        bail!("the name cannot contain \\ / : * ? \" < > |");
    }
    let dir = location.join(name);
    let engine_root = oxide_devloop::template::engine_root_from_build().context("the OxideEngine folder is unknown")?;
    let project = oxide_devloop::template::create_project(&oxide_devloop::template::NewGame {
        dir,
        name: None,
        title: Some(name.to_owned()),
        engine_root,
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
    /// Operazione in corso (creazione del progetto).
    busy: Option<String>,
}

impl ProjectBrowser {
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
        // Prima si chiede delle modifiche del progetto aperto: con Cancel non
        // resta un progetto nuovo a metà.
        let this = cx.weak_entity();
        let create = move |cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.create_now(cx));
        };
        confirm_leaving(Leaving::Project, create, cx);
    }

    fn create_now(&mut self, cx: &mut Context<Self>) {
        let (name, location) = self.values(cx);
        self.error = None;
        self.busy = Some(trf("Creating {name}…", &[("name", &name)]));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let created = cx.background_executor().spawn(async move { create_project(&location, &name) }).await;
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

    /// Passa al progetto, chiedendo prima delle modifiche non salvate di
    /// quello aperto.
    fn enter(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        confirm_leaving(Leaving::Project, move |cx| enter(&path, &this, cx), cx);
    }

    fn open_from_disk(&mut self, cx: &mut Context<Self>) {
        // Un selettore di file, come per il .uproject di Unreal: si sceglie
        // il `.oxideprj` del progetto. Su Windows lo stesso dialogo non può
        // scegliere sia file sia cartelle (con le cartelle diventa un
        // selettore di sole cartelle).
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
                    // Prima gli errori del dialogo si perdevano: ora si vedono.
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
        let mut list = div().id("recent-projects").flex_1().min_h(px(0.)).overflow_y_scroll().flex().flex_col().gap_1().p_2();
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
                    .child(ui::tool_button(("recent-forget", index), tr("Remove from list"), false, move |_, _, cx| {
                        // Senza, il click aprirebbe anche il progetto della riga.
                        cx.stop_propagation();
                        settings::forget_project(&forget, cx);
                    }))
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
        let name_input = self.name.as_ref().map(|(input, _)| input.clone()).expect("creata sopra");
        let location_input = self.location.as_ref().map(|(input, _)| input.clone()).expect("creata sopra");
        let busy = self.busy.clone();

        div()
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
                            .flex_1()
                            .min_w(px(0.))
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
                    .child(
                        div()
                            .w(px(380.))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(heading(tr("New Project")))
                            .child(
                                div()
                                    .px_3()
                                    .text_xs()
                                    .text_color(rgb(ui::TEXT_DIM))
                                    .child(tr("A small level to start from, with a character, sounds and menus you can change.")),
                            )
                            .child(div().px_3().text_sm().child(tr("Name")))
                            .child(div().px_3().child(Input::new(&name_input).small()))
                            .child(div().px_3().text_sm().child(tr("Location")))
                            .child(div().px_3().child(Input::new(&location_input).small()))
                            .child(
                                div().px_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(match &target {
                                    Some(target) => trf("Folder: {path}", &[("path", &target.display())]),
                                    None => tr("Type a name for the project").to_string(),
                                }),
                            )
                            .child(
                                div().px_3().pt_2().child(
                                    ui::tool_button("browser-create", busy.clone().unwrap_or_else(|| tr("Create Project").to_string()), target.is_some(), cx.listener(|this, _, window, cx| this.create(window, cx)))
                                        .when(target.is_none() || busy.is_some(), |this| this.opacity(0.5)),
                                ),
                            ),
                    ),
            )
            .children(self.error.clone().map(|error| {
                div().px_3().py_2().border_t_1().border_color(rgb(ui::BORDER)).text_sm().text_color(rgb(ui::ERROR)).child(error)
            }))
    }
}
