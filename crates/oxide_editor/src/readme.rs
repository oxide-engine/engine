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
use gpui::{App, Context, Global, IntoElement, Render, ScrollHandle, SharedString, Window, WindowHandle, div, prelude::*, px, rgb};
use gpui_component::Root;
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
                let mut view = ReadmeView { root, text: String::new(), sections: Vec::new(), scroll: ScrollHandle::new() };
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
    text: String,
    sections: Vec<Section>,
    scroll: ScrollHandle,
}

impl ReadmeView {
    fn read(&mut self, cx: &mut Context<Self>) {
        // Deleted meanwhile: what was read stays on screen.
        if let Ok(text) = std::fs::read_to_string(self.root.join(FILE))
            && self.text != text
        {
            self.sections = sections(&text);
            self.text = text;
            cx.notify();
        }
    }
}

impl ReadmeView {
    fn go_to(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.sections.iter().position(|section| section.anchor == anchor) {
            self.scroll.scroll_to_top_of_item(index);
            cx.notify();
        }
    }
}

impl Render for ReadmeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let show = ProjectState::global(cx).read(cx).show_readme_on_open();
        let view = cx.weak_entity();
        let document = self.sections.iter().enumerate().map(|(index, section)| {
            let (images, links, view) = (self.root.clone(), self.root.clone(), view.clone());
            let text = TextView::markdown(("project-readme", index), section.text.clone())
                .selectable(true)
                .image_source(move |url| match resolve(&images, url) {
                    Target::File(path) => path.into(),
                    _ => url.clone().into(),
                })
                .on_link_click(move |url, _, _, cx| match resolve(&links, url) {
                    Target::Heading(anchor) => {
                        let _ = view.update(cx, |this, cx| this.go_to(&anchor, cx));
                    }
                    target => follow(target, cx),
                });
            div().pb_3().child(text)
        });
        let toggle = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| set_show_on_open(!show, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .child(crate::help::header("readme", tr("Project README"), "readme-drag", window))
            .child(ui::scroll_column("readme-body", &self.scroll, |body| body.px_6().py_4().text_sm().children(document)))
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
    if let Err(error) = crate::project_settings::set("project.show_readme_on_open", &json!(show), cx) {
        Toast::error(tr("The project file was not saved")).text(format!("{error:#}")).show(cx);
    }
}

// ---- links ----------------------------------------------------------------------

/// A heading with what is under it: a link to a heading scrolls to its section.
#[derive(Debug, PartialEq)]
struct Section {
    /// As GitHub writes it: `Getting started!` → `getting-started`. Empty before the first heading.
    anchor: String,
    text: SharedString,
}

fn sections(text: &str) -> Vec<Section> {
    let mut parts: Vec<(String, String)> = vec![Default::default()];
    // `[docs]: https://…`: written once, used by any section.
    let mut references = String::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let start = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|mark| start.starts_with(mark));
        match (fence, mark) {
            (None, Some(_)) => fence = mark,
            (Some(open), Some(mark)) if open == mark => fence = None,
            _ => {}
        }
        if fence.is_none() && mark.is_none() {
            if start.starts_with('[') && start.contains("]: ") {
                references.push_str(start);
                references.push('\n');
                continue;
            }
            let title = line.trim_start_matches('#');
            if (1..=6).contains(&(line.len() - title.len())) && title.starts_with(' ') {
                let anchor = anchor(title);
                let same = parts.iter().filter(|(known, _)| *known == anchor || known.strip_prefix(&format!("{anchor}-")).is_some_and(|n| n.parse::<u32>().is_ok())).count();
                parts.push((if same == 0 { anchor } else { format!("{anchor}-{same}") }, String::new()));
            }
        }
        let (_, body) = parts.last_mut().expect("starts with one");
        body.push_str(line);
        body.push('\n');
    }
    parts
        .into_iter()
        .filter(|(_, body)| !body.trim().is_empty())
        .map(|(anchor, body)| Section { anchor, text: if references.is_empty() { body } else { format!("{body}\n{references}") }.into() })
        .collect()
}

fn anchor(title: &str) -> String {
    // `[Text](link)`: only the text shows.
    let mut shown = String::new();
    let mut rest = title.trim().trim_end_matches('#').trim_end();
    while let Some((before, after)) = rest.split_once("](") {
        shown.push_str(before);
        rest = after.split_once(')').map_or("", |(_, after)| after);
    }
    shown.push_str(rest);
    shown.to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).map(|c| if c == ' ' { '-' } else { c }).collect()
}

/// Where a link or an image of the README leads.
#[derive(Debug, PartialEq)]
enum Target {
    Web(String),
    File(PathBuf),
    Folder(PathBuf),
    /// A heading of the README itself.
    Heading(String),
    /// Not in the project folder, or nothing there.
    Missing(String),
}

fn resolve(root: &Path, url: &str) -> Target {
    let url = url.trim();
    if let Some(anchor) = url.strip_prefix('#') {
        return Target::Heading(percent_decode(anchor).to_lowercase());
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
        // The window scrolls to it by itself.
        Target::Heading(_) => {}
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
        assert_eq!(resolve(&root, "#Controls"), Target::Heading("controls".into()));
        for outside in ["../other", "Content/../../x", "C:/Windows/notepad.exe", "file:///C:/Windows/notepad.exe", "nothing.md", "ms-settings:display"] {
            assert_eq!(resolve(&root, outside), Target::Missing(outside.into()), "{outside}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The links of the templates' READMEs lead somewhere: in the template, or in the one from
    /// which a new project takes the rest.
    #[test]
    fn template_links_exist() {
        let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates");
        let mut links = 0;
        for template in std::fs::read_dir(&templates).unwrap().flatten().map(|entry| entry.path()) {
            let Ok(text) = std::fs::read_to_string(template.join(FILE)) else { continue };
            let about: toml::Table = std::fs::read_to_string(template.join("template.toml")).unwrap_or_default().parse().unwrap();
            let shares = about.get("shares").and_then(toml::Value::as_array).into_iter().flatten();
            let others: Vec<_> = shares.filter_map(|share| Some(templates.join(share.get("template")?.as_str()?))).collect();
            for link in text.split("](").skip(1).filter_map(|rest| rest.split(')').next()) {
                let is_there = std::iter::once(&template).chain(&others).any(|folder| !matches!(resolve(folder, link), Target::Missing(_)));
                assert!(is_there, "{}: {link}", template.display());
                links += 1;
            }
        }
        assert!(links > 0);
    }

    #[test]
    fn a_section_for_each_heading() {
        let text = "Intro [docs]\n\n# My `Game`!\n\n```sh\n# not a heading\n```\n## [Controls](keys.md)\nWASD\n## Controls\n#hashtag\n\n[docs]: https://bevy.org\n";
        let sections = sections(text);
        let anchors: Vec<&str> = sections.iter().map(|section| section.anchor.as_str()).collect();
        assert_eq!(anchors, ["", "my-game", "controls", "controls-1"]);
        assert!(sections[1].text.contains("# not a heading"));
        assert!(sections[3].text.contains("#hashtag"));
        // The addresses at the end of the file serve every section.
        assert!(sections.iter().all(|section| section.text.contains("[docs]: https://bevy.org")));
    }

    #[test]
    fn percent_signs() {
        assert_eq!(percent_decode("My%20Game/100%"), "My Game/100%");
        assert_eq!(percent_decode("caff%C3%A8"), "caffè");
        assert_eq!(percent_decode("%zz%è"), "%zz%è");
    }
}
