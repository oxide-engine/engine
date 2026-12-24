//! The project's `README.md`, shown rendered in a window of its own: when the
//! project opens, if its project file asks for it (`[project]
//! show_readme_on_open`), and any time from Help › Project README.
//!
//! The Markdown is drawn by gpui-component's `TextView`. What is ours is where
//! links and images lead: files of the project open in the editor, the web in
//! the browser, and nothing outside the project folder is touched.

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result};
use gpui::{App, Context, Global, IntoElement, Render, SharedString, Window, WindowHandle, div, prelude::*, px, rgb};
use gpui_component::Root;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::text::TextView;
use oxide_project::AssetKind;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

pub const FILE: &str = "README.md";

struct OpenReadme(WindowHandle<Root>);
impl Global for OpenReadme {}

/// The project waits for the editor windows to show its README.
struct Waiting;
impl Global for Waiting {}

fn root(cx: &App) -> Option<PathBuf> {
    ProjectState::global(cx).read(cx).root().map(Path::to_path_buf)
}

/// The README of the open project, if it has one.
pub fn file(cx: &App) -> Option<PathBuf> {
    root(cx).map(|root| root.join(FILE)).filter(|file| file.is_file())
}

// ---- when the project opens -------------------------------------------------

/// A project was opened: its README shows by itself if the project asks for
/// it, as soon as the editor is on screen (the splash comes first).
pub fn project_opened(cx: &mut App) {
    // The one of the previous project.
    close(cx);
    if file(cx).is_some() && ProjectState::global(cx).read(cx).show_readme_on_open() {
        cx.set_global(Waiting);
        if Workspace::try_global(cx).is_some_and(|workspace| workspace.read(cx).is_revealed()) {
            editor_shown(cx);
        }
    }
}

/// The editor windows are on screen.
pub fn editor_shown(cx: &mut App) {
    // What is new in this version comes first; the README when it closes.
    if crate::changelog::open_if_new(cx) {
        return;
    }
    if cx.has_global::<Waiting>() {
        cx.remove_global::<Waiting>();
        // Outside the event: a window may be drawing.
        cx.defer(|cx| {
            if let Err(error) = open(cx) {
                Session::global(cx).update(cx, |session, _| session.log.editor(crate::log::Level::Warn, format!("{error:#}")));
            }
        });
    }
}

// ---- the window ---------------------------------------------------------------

/// Help › Project README.
pub fn open_or_explain(cx: &mut App) {
    if let Err(error) = open(cx) {
        Toast::info(format!("{error:#}")).show(cx);
    }
}

pub fn open(cx: &mut App) -> Result<()> {
    let root = root(cx).context(tr("No project is open"))?;
    anyhow::ensure!(root.join(FILE).is_file(), tr("This project has no README.md in its folder"));
    if let Some(handle) = cx.try_global::<OpenReadme>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return Ok(());
    }
    let title = tr("Project README");
    let handle = cx
        .open_window(crate::help::window_options(title, 860., 760., cx), |window, cx| {
            let view = cx.new(|cx| {
                cx.observe(&ProjectState::global(cx), |_, _, cx| cx.notify()).detach();
                // Edited in another program meanwhile.
                cx.observe_window_activation(window, |this: &mut ReadmeView, _, cx| this.read(cx)).detach();
                let mut view = ReadmeView { root, text: SharedString::default() };
                view.read(cx);
                view
            });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .context("cannot open the README window")?;
    cx.set_global(OpenReadme(handle));
    Ok(())
}

/// Closes the window, if it is open.
pub fn close(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenReadme>().map(|open| open.0) {
        cx.remove_global::<OpenReadme>();
        // Deferred: the click may come from the window itself.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// The window, if it is open (for screenshots).
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenReadme>()?.0;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

/// `project.readme`.
pub fn to_json(cx: &mut App) -> Result<Value> {
    anyhow::ensure!(root(cx).is_some(), "no project is open");
    let file = file(cx);
    let text = file.as_ref().map(std::fs::read_to_string).transpose()?;
    let open = hwnd(cx).is_some();
    Ok(json!({ "path": file, "text": text, "show_on_open": ProjectState::global(cx).read(cx).show_readme_on_open(), "open": open }))
}

struct ReadmeView {
    root: PathBuf,
    text: SharedString,
}

impl ReadmeView {
    fn read(&mut self, cx: &mut Context<Self>) {
        // Deleted meanwhile: what was read stays on screen.
        if let Ok(text) = std::fs::read_to_string(self.root.join(FILE))
            && self.text != text
        {
            self.text = text.into();
            cx.notify();
        }
    }
}

impl Render for ReadmeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let show = ProjectState::global(cx).read(cx).show_readme_on_open();
        let (images, links) = (self.root.clone(), self.root.clone());
        let document = TextView::markdown("project-readme", self.text.clone())
            .selectable(true)
            .image_source(move |url| match resolve(&images, url) {
                Target::File(path) => path.into(),
                _ => url.clone().into(),
            })
            .on_link_click(move |url, _, _, cx| follow(resolve(&links, url), cx));
        let toggle = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| set_show_on_open(!show, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(crate::help::header("readme", tr("Project README"), "readme-drag", window))
            .child(div().id("readme-body").flex_1().min_h(px(0.)).overflow_y_scrollbar().px_6().py_4().text_sm().child(document))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .bg(rgb(ui::HEADER_BG))
                    .child(ui::checkbox("readme-hide", !show).on_click(toggle))
                    .child(div().id("readme-hide-label").text_sm().cursor_pointer().child(tr("Don't show this again")).on_click(toggle))
                    .child(div().flex_1().min_w(px(0.)).pl_2().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("Help › Project README opens it at any time.")))
                    .child(
                        ui::icon_button("readme-edit", "rename", Some(tr("Edit")), false, |_, _, cx| {
                            if let Some(file) = file(cx) {
                                cx.open_with_system(&file);
                            }
                        })
                        .px_3()
                        .py_1()
                        .tooltip(ui::tooltip(tr("Open README.md in your text editor; this window shows the changes when you come back"))),
                    )
                    .child(ui::tool_button("readme-close", tr("Close"), false, |_, _, cx| close(cx)).px_3().py_1()),
            )
    }
}

/// Writes `show_readme_on_open` in the project file.
pub fn set_show_on_open(show: bool, cx: &mut App) {
    if let Err(error) = ProjectState::global(cx).update(cx, |state, cx| state.set_show_readme_on_open(show, cx)) {
        Toast::error(tr("The project file was not saved")).text(format!("{error:#}")).show(cx);
    }
}

// ---- links ----------------------------------------------------------------------

/// Where a link or an image of the README leads.
#[derive(Debug, PartialEq)]
enum Target {
    Web(String),
    File(PathBuf),
    Folder(PathBuf),
    /// A heading of the README itself.
    Heading,
    /// Not in the project folder, or nothing there.
    Missing(String),
}

fn resolve(root: &Path, url: &str) -> Target {
    let url = url.trim();
    if url.starts_with('#') {
        return Target::Heading;
    }
    let lower = url.to_ascii_lowercase();
    if ["https://", "http://", "mailto:"].iter().any(|scheme| lower.starts_with(scheme)) {
        return Target::Web(url.to_owned());
    }
    let missing = || Target::Missing(url.to_owned());
    // `src/main.rs#L10`: the file.
    let path = percent_decode(url.split(['#', '?']).next().unwrap_or_default());
    // Relative to the README, with a leading `/` too, as on GitHub.
    let path = path.trim_start_matches(['/', '\\']);
    let mut inside = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            // `file:///C:/…`: joined to a folder, a drive takes its place.
            Component::Normal(part) if part.to_string_lossy().contains(':') => return missing(),
            Component::Normal(part) => inside.push(part),
            Component::CurDir => {}
            Component::ParentDir if inside.pop() => {}
            // Out of the project, or on another disk.
            _ => return missing(),
        }
    }
    let file = root.join(&inside);
    match std::fs::metadata(&file) {
        Ok(data) if data.is_dir() => Target::Folder(file),
        Ok(_) => Target::File(file),
        Err(_) => missing(),
    }
}

/// `My%20Game` → `My Game`; anything malformed stays as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = (bytes[at] == b'%').then(|| text.get(at + 1..at + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(code.unwrap_or(bytes[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// Files a click may open with the program Windows has for them. Anything else
/// (an executable, a script) is only shown in Explorer: a README that came
/// with someone else's project must not start programs.
const READABLE: &[&str] = &[
    "bmp", "csv", "gif", "glsl", "jpeg", "jpg", "json", "log", "md", "ox", "oxideprj", "pdf", "png", "rs", "ron", "svg", "toml", "txt", "webp", "wesl", "wgsl", "yaml", "yml",
];

fn follow(target: Target, cx: &mut App) {
    match target {
        Target::Web(url) => cx.open_url(&url),
        Target::Heading => {}
        Target::Missing(link) => {
            Toast::warning(trf("{link} is not in the project", &[("link", &link)])).show(cx);
            show_editor(cx);
        }
        Target::Folder(path) => match content_path(&path, cx) {
            Some(folder) => {
                // A name inside the folder: the Content Browser opens where it is.
                crate::asset_actions::show_in_content_browser(&format!("{folder}/"), cx);
                show_editor(cx);
            }
            None => cx.open_with_system(&path),
        },
        Target::File(path) => {
            let asset = content_path(&path, cx).filter(|path| {
                AssetKind::from_path(path).is_some() && ProjectState::global(cx).read(cx).current.as_ref().is_some_and(|open| open.record(path).is_some())
            });
            let readable = path.extension().is_some_and(|extension| READABLE.iter().any(|known| extension.eq_ignore_ascii_case(known)));
            match asset {
                Some(asset) => {
                    show_editor(cx);
                    crate::asset_actions::open_asset(&asset, cx);
                }
                None if readable => cx.open_with_system(&path),
                None => cx.reveal_path(&path),
            }
        }
    }
}

/// The path in `Content` (`levels/main.scn.ron`) of a file or folder of the project.
fn content_path(path: &Path, cx: &App) -> Option<String> {
    let content = ProjectState::global(cx).read(cx).current.as_ref()?.content_dir();
    Some(path.strip_prefix(content).ok()?.to_string_lossy().replace('\\', "/"))
}

/// The editor in front of the README, to see what the link opened.
fn show_editor(cx: &mut App) {
    cx.defer(|cx| {
        let main = Workspace::try_global(cx).and_then(|workspace| workspace.read(cx).main_entry().map(|entry| entry.handle));
        if let Some(main) = main {
            let _ = main.update(cx, |_, window, _| window.activate_window());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_stay_in_the_project() {
        let root = std::env::temp_dir().join(format!("oxide-readme-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Content/levels")).unwrap();
        std::fs::write(root.join("Content/levels/my level.scn.ron"), "").unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();
        let level = Target::File(root.join("Content").join("levels").join("my level.scn.ron"));
        assert_eq!(resolve(&root, "Content/levels/my%20level.scn.ron"), level);
        assert_eq!(resolve(&root, "./Content/../Content/levels/my level.scn.ron#L3"), level);
        assert_eq!(resolve(&root, "/README.md"), Target::File(root.join("README.md")));
        assert_eq!(resolve(&root, "Content/levels/"), Target::Folder(root.join("Content").join("levels")));
        assert_eq!(resolve(&root, "https://bevy.org"), Target::Web("https://bevy.org".into()));
        assert_eq!(resolve(&root, "#controls"), Target::Heading);
        for outside in ["../other", "Content/../../x", "C:/Windows/notepad.exe", "file:///C:/Windows/notepad.exe", "nothing.md", "ms-settings:display"] {
            assert_eq!(resolve(&root, outside), Target::Missing(outside.into()), "{outside}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The links of the templates' READMEs lead somewhere.
    #[test]
    fn template_links_exist() {
        let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates");
        let mut links = 0;
        for template in std::fs::read_dir(&templates).unwrap().flatten().map(|entry| entry.path()) {
            let Ok(text) = std::fs::read_to_string(template.join(FILE)) else { continue };
            for link in text.split("](").skip(1).filter_map(|rest| rest.split(')').next()) {
                assert!(!matches!(resolve(&template, link), Target::Missing(_)), "{}: {link}", template.display());
                links += 1;
            }
        }
        assert!(links > 0);
    }

    #[test]
    fn percent_signs() {
        assert_eq!(percent_decode("My%20Game/100%"), "My Game/100%");
        assert_eq!(percent_decode("caff%C3%A8"), "caffè");
        assert_eq!(percent_decode("%zz%è"), "%zz%è");
    }
}
