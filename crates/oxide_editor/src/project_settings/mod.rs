//! The Project Settings window (Edit › Project Settings…): what the project file
//! (`.oxideprj`) says about the game, how it is packaged and how its assets are imported.
//!
//! A window of its own, like the Editor Preferences, whose look it shares. What it shows
//! comes from [`catalog`], which the control API reads and writes too (`project.settings`,
//! `project.set`). A change is saved in the project file at once, for everyone who works
//! on the project.

pub mod catalog;

use crate::i18n::{tr, trf};
use crate::preferences::{Card, nav_row};
use crate::project::ProjectState;
use crate::session::Session;
use crate::settings::{self, Settings};
use crate::toasts::Toast;
use crate::ui;
use crate::workspace::titlebar;
use anyhow::{Context as _, Result, bail};
use catalog::{Kind, Setting};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Focusable as _, Global, IntoElement, ObjectFit, PathPromptOptions, Render, RenderImage,
    ScrollHandle, SharedString, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowHandle, WindowOptions, div, img, prelude::*, px, rgb,
    size,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Root, Sizable as _};
use oxide_build::package::icon;
use oxide_project::{AssetKind, Project};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

struct OpenProjectSettings {
    handle: WindowHandle<Root>,
    view: WeakEntity<ProjectSettingsView>,
}

impl Global for OpenProjectSettings {}

/// Edit › Project Settings….
pub fn open(cx: &mut App) {
    open_or_explain(None, cx);
}

/// Opens the window on a page; without a project it says so.
pub fn open_or_explain(section: Option<&str>, cx: &mut App) {
    if let Err(error) = open_at(section, cx) {
        Toast::error(tr("Cannot open the Project Settings")).text(format!("{error:#}")).show(cx);
    }
}

pub fn open_at(section: Option<&str>, cx: &mut App) -> Result<()> {
    project(cx)?;
    let section = match section {
        Some(id) => Some(catalog::section(id).with_context(|| {
            format!("unknown section `{id}`: one of {}", catalog::SECTIONS.iter().map(|section| section.id).collect::<Vec<_>>().join(", "))
        })?),
        None => None,
    };
    let existing = cx.try_global::<OpenProjectSettings>().map(|open| (open.handle, open.view.clone()));
    if let Some((handle, view)) = existing
        && handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                let _ = view.update(cx, |view, cx| {
                    if let Some(section) = section {
                        view.select(section.id, cx);
                    }
                });
            })
            .is_ok()
    {
        return Ok(());
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(940.), px(660.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(tr("Project Settings")), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    };
    let mut created = None;
    let opened = cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| {
            let state = ProjectState::global(cx);
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            ProjectSettingsView { section: section.map_or(catalog::SECTIONS[0].id, |section| section.id), scroll: ScrollHandle::new(), texts: HashMap::new(), icon: None }
        });
        created = Some(view.downgrade());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let handle = opened?;
    if let Some(view) = created {
        cx.set_global(OpenProjectSettings { handle, view });
    }
    Ok(())
}

fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenProjectSettings>().map(|open| open.handle) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// The window, if it is open (for screenshots).
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenProjectSettings>()?.handle;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

fn project(cx: &App) -> Result<Project> {
    let state = ProjectState::global(cx).read(cx);
    Ok(state.current.as_ref().context("no project is open: use project.open or project.new")?.project.clone())
}

/// Changes a setting and saves the project file; `null` puts the default back.
pub fn set(key: &str, value: &Value, cx: &mut App) -> Result<()> {
    let before = Session::wanted_build_config(cx).0;
    let state = ProjectState::global(cx);
    state.update(cx, |state, cx| state.set_setting(key, value, cx))?;
    if Session::wanted_build_config(cx).0 != before {
        Session::global(cx).update(cx, |session, cx| session.compile(cx));
    }
    Ok(())
}

fn set_or_explain(key: &str, value: &Value, cx: &mut App) {
    if let Err(error) = set(key, value, cx) {
        Toast::error(tr("Cannot change the setting")).text(format!("{error:#}")).show(cx);
    }
}

/// The control API (`project.settings`, `project.set`); `None` for other methods.
pub fn control(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    use oxide_protocol::editor_control::methods;
    let mut result = || -> Result<Value> {
        match method {
            methods::PROJECT_SETTINGS => {
                let project = project(cx)?;
                Ok(catalog::SETTINGS.iter().map(|setting| catalog::describe(setting, &project)).collect())
            }
            methods::PROJECT_SET => {
                let key = params.get("key").and_then(Value::as_str).context("missing string parameter \"key\"")?;
                let value = params.get("value").context("missing parameter \"value\" (null puts the default back)")?;
                set(key, value, cx)?;
                let setting = catalog::find(key).context("unknown project setting")?;
                Ok(catalog::describe(setting, &project(cx)?))
            }
            methods::PROJECT_SETTINGS_OPEN => {
                match params.get("open") {
                    Some(Value::Bool(false)) => close(cx),
                    None | Some(Value::Bool(true)) => open_at(params.get("section").and_then(Value::as_str), cx)?,
                    Some(other) => bail!("open must be true or false, not {other}"),
                }
                Ok(Value::Null)
            }
            _ => unreachable!(),
        }
    };
    matches!(method, methods::PROJECT_SETTINGS | methods::PROJECT_SET | methods::PROJECT_SETTINGS_OPEN).then(&mut result)
}

/// The picture of the icon, as it was on disk.
struct IconPicture {
    file: Option<PathBuf>,
    changed: Option<SystemTime>,
    /// Side of the original, in pixels, or why it cannot be read.
    side: Result<u32, String>,
    image: Option<Arc<RenderImage>>,
}

impl IconPicture {
    fn read(file: Option<PathBuf>, changed: Option<SystemTime>) -> Self {
        let picture = match &file {
            Some(file) => icon::load(file),
            None => icon::decode(oxide_project::DEFAULT_GAME_ICON),
        };
        let (side, image) = match picture {
            Ok(picture) => {
                let side = picture.width();
                let mut shown = image::imageops::resize(&picture, 256, 256, image::imageops::FilterType::Lanczos3);
                // GPUI wants BGRA.
                shown.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
                (Ok(side), Some(Arc::new(RenderImage::new(vec![image::Frame::new(shown)]))))
            }
            Err(error) => (Err(format!("{error:#}")), None),
        };
        Self { file, changed, side, image }
    }
}

struct ProjectSettingsView {
    section: &'static str,
    scroll: ScrollHandle,
    /// A box per text, created at the first draw.
    texts: HashMap<&'static str, (Entity<InputState>, Subscription)>,
    icon: Option<IconPicture>,
}

impl ProjectSettingsView {
    fn select(&mut self, section: &'static str, cx: &mut Context<Self>) {
        self.section = section;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Reads the icon again when the project names another file or the file changes.
    fn update_icon(&mut self, project: &Project, window: &mut Window) {
        let file = project.icon_file();
        let changed = file.as_ref().and_then(|file| std::fs::metadata(file).ok()?.modified().ok());
        if self.icon.as_ref().is_some_and(|icon| icon.file == file && icon.changed == changed) {
            return;
        }
        if let Some(image) = self.icon.replace(IconPicture::read(file, changed)).and_then(|icon| icon.image) {
            let _ = window.drop_image(image);
        }
    }

    fn icon_note(&self) -> Option<String> {
        match &self.icon.as_ref()?.side {
            Ok(side) if *side < 256 => Some(trf("This picture is {side}×{side}: it will look soft where Windows shows large icons.", &[("side", side)])),
            Ok(_) => None,
            Err(error) => Some(error.clone()),
        }
    }

    fn icon_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().flex().items_end().gap_3();
        if let Some(image) = self.icon.as_ref().and_then(|icon| icon.image.clone()) {
            // As on the desktop, on the taskbar and in the title bar.
            for side in [64., 32., 16.] {
                row = row.child(img(image.clone()).size(px(side)).object_fit(ObjectFit::Contain));
            }
        }
        row.child(ui::tool_button("project-icon-choose", tr("Choose…"), false, cx.listener(|_, _, _, cx| choose_icon(cx))).px_3().py_1()).into_any_element()
    }

    /// The box of a text: Enter or leaving it saves, empty puts the default back.
    fn text_control(&mut self, setting: &'static Setting, project: &Project, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = setting.key;
        let current = catalog::get(key, &project.config).as_str().unwrap_or_default().to_owned();
        let default = catalog::default_value(key, project).as_str().unwrap_or_default().to_owned();
        let input = match self.texts.get(key) {
            Some((input, _)) => {
                let input = input.clone();
                if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().as_ref() != current {
                    input.update(cx, |input, cx| input.set_value(current.clone(), window, cx));
                }
                input
            }
            None => {
                let input = cx.new(|cx| {
                    let mut input = InputState::new(window, cx);
                    input.set_value(current, window, cx);
                    input
                });
                let subscription = cx.subscribe(&input, move |_, input, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let text = input.read(cx).value().trim().to_owned();
                        let same = project_text(key, cx).is_some_and(|saved| saved == text);
                        if !same {
                            set_or_explain(key, &Value::from(text), cx);
                        }
                        // What was refused goes back to what is saved.
                        cx.notify();
                    }
                });
                self.texts.insert(key, (input.clone(), subscription));
                input
            }
        };
        let variables = setting.kind == Kind::Variables;
        let placeholder = if variables { tr("name = value, name = value") } else { default.into() };
        input.update(cx, |input, cx| input.set_placeholder(placeholder, window, cx));
        div().w(px(if variables { 400. } else { 300. })).child(Input::new(&input).small().bg(rgb(ui::INPUT_BG)).border_color(rgb(0x4a4a4a))).into_any_element()
    }

    fn control(&mut self, setting: &'static Setting, project: &Project, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = setting.key;
        let value = Some(catalog::get(key, &project.config)).filter(|value| !value.is_null()).unwrap_or_else(|| catalog::default_value(key, project));
        let segmented = |options: Vec<(Value, SharedString)>| {
            let mut row = div().flex().gap_1();
            for (index, (option, label)) in options.into_iter().enumerate() {
                let active = option == value;
                row = row.child(ui::tool_button(SharedString::from(format!("{key}-{index}")), label, active, move |_, _, cx| set_or_explain(key, &option, cx)).px_3().py_1());
            }
            row.into_any_element()
        };
        match setting.kind {
            Kind::Text | Kind::Variables => self.text_control(setting, project, window, cx),
            Kind::Toggle => segmented(vec![(json!(true), tr("On")), (json!(false), tr("Off"))]),
            Kind::Choice => segmented(catalog::choices(key).into_iter().map(|(value, label)| (value, tr(label))).collect()),
            Kind::Icon => self.icon_control(cx),
            Kind::Level => {
                let levels: Vec<String> = ProjectState::global(cx)
                    .read(cx)
                    .current
                    .as_ref()
                    .map(|open| open.db.assets.values().filter(|asset| asset.kind == AssetKind::Scene).map(|asset| asset.path.clone()).collect())
                    .unwrap_or_default();
                let label = value.as_str().map_or(tr("None"), |level| SharedString::from(level.to_owned()));
                Button::new("project-start-level")
                    .label(SharedString::from(format!("{label} ▾")))
                    .small()
                    .dropdown_menu(move |mut menu, _, _| {
                        let mut levels = levels.clone();
                        levels.sort();
                        for level in levels {
                            menu = menu.item(PopupMenuItem::new(level.clone()).on_click(move |_, _, cx| set_or_explain(key, &json!(level), cx)));
                        }
                        menu
                    })
                    .into_any_element()
            }
        }
    }
}

/// What the project file says of a text, `""` for nothing.
fn project_text(key: &str, cx: &App) -> Option<String> {
    Some(catalog::get(key, &project(cx).ok()?.config).as_str().unwrap_or_default().to_owned())
}

fn choose_icon(cx: &mut Context<ProjectSettingsView>) {
    let receiver = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Choose the Icon")) });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = receiver.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = this.update(cx, |_, cx| set_or_explain("package.icon", &json!(path.display().to_string()), cx));
        }
    })
    .detach();
}

impl Render for ProjectSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(Settings::global(cx).rem_size()));
        let section = catalog::section(self.section).unwrap_or(&catalog::SECTIONS[0]);
        let mut cards: Vec<AnyElement> = vec![
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pb_2()
                .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).text_color(rgb(0xffffff)).child(tr(section.title)))
                .child(div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr(section.description)))
                .into_any_element(),
        ];
        let project = project(cx).ok();
        if let Some(project) = &project {
            self.update_icon(project, window);
            for setting in catalog::SETTINGS.iter().filter(|setting| setting.section == section.id) {
                let control = self.control(setting, project, window, cx);
                let value = catalog::get(setting.key, &project.config);
                let card = Card {
                    id: format!("project-setting-{}", setting.key),
                    badges: Vec::new(),
                    title: tr(setting.title),
                    description: Some(tr(setting.description)),
                    note: (setting.kind == Kind::Icon).then(|| self.icon_note()).flatten(),
                    // Without a start level a game opens on nothing: no arrow invites to that.
                    modified: !matches!(setting.key, "project.name" | "game.start_level") && !value.is_null() && value != catalog::default_value(setting.key, project),
                    highlighted: false,
                    compact: false,
                };
                cards.push(card.draw(control, |cx| set_or_explain(setting.key, &Value::Null, cx)).into_any_element());
            }
        } else {
            cards.push(div().py_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No project open.")).into_any_element());
        }
        let mut list = div().flex().flex_col().gap(px(2.)).px_2();
        for section in catalog::SECTIONS {
            list = list.child(
                nav_row(SharedString::from(format!("project-section-{}", section.id)), section.icon, tr(section.title), section.id == self.section)
                    .on_click(cx.listener(move |view, _, _, cx| view.select(section.id, cx))),
            );
        }
        let file = project.as_ref().and_then(|project| project.file.file_name()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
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
                    .child(div().pl_3().text_sm().child(tr("Project Settings")))
                    .child(titlebar::drag_area("project-settings-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(div().w(px(220.)).flex_shrink_0().py_3().bg(rgb(0x1d1d1d)).border_r_1().border_color(rgb(ui::BORDER)).child(list))
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(ui::scroll_column("project-settings", &self.scroll, |column| {
                        column.px_5().py_4().flex().flex_col().gap_2().children(cards)
                    }))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(trf("Saved at once in {file}, for everyone who works on this project.", &[("file", &file)])),
            )
    }
}
