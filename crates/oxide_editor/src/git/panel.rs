//! The git button of the status bar and the panel over it: what is not committed, what to
//! put in the next commit, its message. When something is missing (git, a repository, a name,
//! the lines of `.gitignore`) it says so first, with the button that solves it.

use super::{ProjectGit, add_suggested_lines, ask_discard, describe, save_everything, start, unsaved};
use crate::i18n::{tr, trf};
use crate::icons;
use crate::panels::content_browser::kind_icon_small;
use crate::project::{self, ProjectState};
use crate::ui;
use gpui::{AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global, Render, SharedString, Subscription, Window, div, prelude::*, px, rgb};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::scroll::ScrollableElement as _;
use oxide_project::AssetKind;
use oxide_project::git::{Change, ChangedFile, GitState, Status};

const WIDTH: f32 = 460.;
/// The files listed; the others are counted, and committed all the same.
const LISTED: usize = 400;

/// The button of the status bar: the branch, and how many files are not committed.
pub fn button(cx: &mut App) -> Option<impl IntoElement + use<>> {
    let git = ProjectGit::global(cx);
    let state = git.read(cx);
    let open = state.open;
    let (label, count, tip): (SharedString, usize, SharedString) = match &state.state {
        GitState::Unknown => return None,
        GitState::NoGit | GitState::NoRepository => (tr("No Version Control"), 0, tr("Git: keep every version of the project, and go back to any of them")),
        GitState::Failed { .. } => (tr("Git"), 0, tr("Git does not answer: click to see why")),
        GitState::Repository(status) => {
            let branch = status.branch.clone().unwrap_or_else(|| tr("No Branch").to_string());
            let count = status.files.len();
            let tip = if count == 0 { tr("Git: everything is committed").to_string() } else if count == 1 { tr("Git: 1 file is not committed").to_string() } else { trf("Git: {count} files are not committed", &[("count", &count)]) };
            let tip = match status.not_pushed {
                Some(ahead) if ahead > 0 => format!("{tip}\n{}", trf("{count} commits are only on this machine", &[("count", &ahead)])),
                _ => tip,
            };
            (branch.into(), count, tip.into())
        }
    };
    let conflict = state.status().is_some_and(|status| status.files.iter().any(|file| file.change == Change::Conflict));
    let busy = state.busy;
    Some(
        div()
            .id("git-status")
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .h(px(20.))
            .max_w(px(260.))
            .px_2()
            .rounded(px(3.))
            .cursor_pointer()
            .border_1()
            .border_color(rgb(if open { ui::ACCENT } else { 0x3a3a3a }))
            .bg(rgb(if open { 0x1d3d5e } else { 0x262626 }))
            .hover(|this| this.bg(rgb(0x3a3a3a)))
            .child(icons::icon("git-branch", if busy { ui::ACCENT } else { 0xc8c8c8 }, 12.))
            .child(div().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(rgb(ui::TEXT)).child(label))
            .when(count > 0, |this| {
                let color = if conflict { ui::ERROR } else { 0xe0b040 };
                this.child(div().flex_none().px_1().rounded(px(7.)).bg(ui::with_alpha(color, 0.25)).text_color(rgb(color)).child(count.to_string()))
            })
            .when(!open, |this| this.tooltip(ui::tooltip(tip)))
            .on_click(move |_, _, cx| git.update(cx, |git, cx| git.toggle(cx))),
    )
}

struct GlobalView(Entity<GitView>);
impl Global for GlobalView {}

/// The panel, if it is open.
pub fn render_visible(bottom: f32, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let git = ProjectGit::global(cx);
    if !git.read(cx).open {
        return None;
    }
    if cx.try_global::<GlobalView>().is_none() {
        let view = cx.new(|cx| GitView::new(window, cx));
        cx.set_global(GlobalView(view));
    }
    let view = cx.global::<GlobalView>().0.clone();
    let panel = div()
        .id("git-panel")
        .absolute()
        .right(px(12.))
        .bottom(px(bottom + 10.))
        .occlude()
        .w(px(WIDTH))
        .bg(rgb(0x262626))
        .border_1()
        .border_color(rgb(0x4a4a4a))
        .text_color(rgb(ui::TEXT))
        .on_mouse_down_out(move |_, _, cx| git.update(cx, |git, cx| git.close_by_click(cx)))
        .child(view);
    Some(panel.into_any_element())
}

pub struct GitView {
    focus: FocusHandle,
    message: Entity<TextareaState>,
    name: Entity<InputState>,
    email: Entity<InputState>,
    /// Why the name and the email were not taken.
    refused: Option<String>,
    _subscriptions: [Subscription; 2],
}

impl GitView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| {
            let mut message = TextareaState::new(window, cx).auto_grow(2, 6);
            message.set_placeholder(tr("What changed, in a few words"), window, cx);
            message
        });
        let field = |placeholder: SharedString, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(placeholder, window, cx);
                input
            })
        };
        let name = field(tr("Your Name"), window, cx);
        let email = field("you@example.com".into(), window, cx);
        let git = ProjectGit::global(cx);
        // The button is lit when there is a message.
        let subscriptions = [cx.observe(&git, |_, _, cx| cx.notify()), cx.observe(&message, |_, _, cx| cx.notify())];
        Self { focus: cx.focus_handle(), message, name, email, refused: None, _subscriptions: subscriptions }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx).value().to_string();
        if message.trim().is_empty() || ProjectGit::global(cx).read(cx).busy {
            self.message.update(cx, |message, cx| message.focus(window, cx));
            return;
        }
        let (view, handle) = (cx.entity().downgrade(), window.window_handle());
        super::control::commit_chosen(
            message,
            move |result, cx| {
                // After an error the message is still there to try again.
                if result.is_ok() {
                    let _ = handle.update(cx, |_, window, cx| view.update(cx, |this, cx| this.message.update(cx, |message, cx| message.set_value("", window, cx))));
                }
            },
            cx,
        );
    }

    fn set_identity(&mut self, cx: &mut Context<Self>) {
        let (name, email) = (self.name.read(cx).value().to_string(), self.email.read(cx).value().to_string());
        let view = cx.entity().downgrade();
        ProjectGit::global(cx).update(cx, |git, cx| {
            git.work(
                cx,
                move |git| git.set_identity(&name, &email),
                move |_, result, cx| {
                    view.update(cx, |this, cx| {
                        this.refused = result.err().map(|error| format!("{error:#}"));
                        cx.notify();
                    })
                    .ok();
                },
            );
        });
    }

    /// What is missing before one can commit, each with what solves it.
    fn notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let git = ProjectGit::global(cx).read(cx);
        let mut notices = Vec::new();
        let unsaved = unsaved(cx);
        if !unsaved.is_empty() {
            let text = trf("Not saved: {names}. The commit takes what is on the disk.", &[("names", &unsaved.join(", "))]);
            notices.push(notice(text, Some(ui::tool_button("git-save", tr("Save All"), true, |_, _, cx| save_everything(cx)).into_any_element())));
        }
        if let Some(status) = git.status() {
            let big: Vec<&ChangedFile> = status.files.iter().filter(|file| file.too_big).collect();
            if let Some(first) = big.first() {
                let size = format!("{:.0}", first.size as f64 / (1024. * 1024.));
                let more = big.len() - 1;
                let mut text = trf("{name} is {size} MB and not in Git LFS: the project becomes heavy for ever, and GitHub refuses files over 100 MB.", &[("name", &project::file_name(&first.path)), ("size", &size)]);
                if more > 0 {
                    text = format!("{text} {}", trf("There are {count} more.", &[("count", &more)]));
                }
                notices.push(notice(text, None));
            }
            if status.merging {
                notices.push(notice(tr("A merge is not finished: put the files in conflict right, then commit.").to_string(), None));
            }
        }
        if !git.advice.lines.is_empty() {
            let mut lines = div().id("git-suggested").max_h(px(96.)).overflow_y_scrollbar().p_1().rounded(px(3.)).bg(rgb(ui::INPUT_BG)).text_xs().text_color(rgb(ui::TEXT_DIM));
            for suggestion in &git.advice.lines {
                lines = lines.child(div().text_color(rgb(ui::TEXT)).child(suggestion.file.clone()));
                lines = lines.children(suggestion.lines.iter().map(|line| div().pl_2().child(line.clone())));
            }
            let add = ui::tool_button("git-add-lines", tr("Add These Lines"), true, |_, _, cx| add_suggested_lines(cx))
                .tooltip(ui::tooltip(tr("Adds them at the end of the two files: what is there stays as it is")));
            notices.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(notice(tr("Some files should stay out of git, or be kept in Git LFS because they are large:").to_string(), Some(add.into_any_element())))
                    .child(lines)
                    .into_any_element(),
            );
        }
        notices
    }

    fn file_row(&self, index: usize, file: &ChangedFile, chosen: bool, cx: &mut Context<Self>) -> AnyElement {
        let (words, letter, color) = describe(file.change);
        let kind = AssetKind::from_path(&file.path);
        let icon = kind.map_or_else(|| icons::icon("document", 0x9a9a9a, 14.).into_any_element(), kind_icon_small);
        let what = kind.map_or_else(|| tr("File"), |kind| tr(project::kind_label(kind)));
        let tip = match &file.from {
            Some(from) => trf("{path}\nIt was {from}\n{kind} · {what}", &[("path", &file.path), ("from", from), ("kind", &what), ("what", &words)]),
            None => trf("{path}\n{kind} · {what}", &[("path", &file.path), ("kind", &what), ("what", &words)]),
        };
        let (path, discarded, asset) = (file.path.clone(), file.path.clone(), file.path.strip_prefix("Content/").filter(|_| kind.is_some()).map(str::to_owned));
        let is_there = file.change != Change::Deleted;
        div()
            .id(("git-file", index))
            .group("git-file")
            .flex()
            .items_center()
            .gap_2()
            .h(px(22.))
            .pl(px(22.))
            .pr_2()
            .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
            .child(ui::checkbox(("git-choose", index), chosen).on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                ProjectGit::global(cx).update(cx, |git, cx| {
                    if !git.left_out.remove(&path) {
                        git.left_out.insert(path.clone());
                    }
                    cx.notify();
                });
            })))
            .child(icon)
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_sm().when(!is_there, |this| this.line_through()).child(project::file_name(&file.path).to_owned()))
            .child(
                div().invisible().group_hover("git-file", |this| this.visible()).child(
                    ui::icon_button(("git-discard", index), "reset-default", None, false, move |_, window, cx| {
                        cx.stop_propagation();
                        ask_discard(vec![discarded.clone()], window, cx);
                    })
                    .tooltip(ui::tooltip(tr("Discard Changes: back to the last commit"))),
                ),
            )
            .child(div().w(px(12.)).flex_none().text_xs().text_color(rgb(color)).child(letter))
            .tooltip(ui::tooltip(tip))
            .when_some(asset.filter(|_| is_there), |this, asset| {
                this.cursor_pointer().on_click(move |_, _, cx| {
                    ProjectState::global(cx).update(cx, |state, cx| state.reveal(&asset, cx));
                    crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(crate::panels::PanelKind::ContentBrowser, cx));
                })
            })
            .into_any_element()
    }

    fn files(&self, status: &Status, cx: &mut Context<Self>) -> AnyElement {
        let left_out = ProjectGit::global(cx).read(cx).left_out.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut folder = None;
        // Folder by folder; inside of one, by name.
        let mut files: Vec<(&str, &ChangedFile)> = status.files.iter().map(|file| (project::parent_folder(&file.path).unwrap_or(""), file)).collect();
        files.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
        for (index, (parent, file)) in files.iter().take(LISTED).enumerate() {
            if folder != Some(*parent) {
                folder = Some(*parent);
                rows.push(self.folder_row(parent, &files, &left_out, cx));
            }
            rows.push(self.file_row(index, file, !left_out.contains(&file.path), cx));
        }
        let more = files.len().saturating_sub(LISTED);
        div()
            .id("git-files")
            .max_h(px(320.))
            .overflow_y_scrollbar()
            .py_1()
            .children(rows)
            .when(more > 0, |this| this.child(div().px_3().py_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("and {count} more, in the commit too", &[("count", &more)]))))
            .into_any_element()
    }

    /// A folder: its box chooses all its files.
    fn folder_row(&self, folder: &str, files: &[(&str, &ChangedFile)], left_out: &std::collections::HashSet<String>, cx: &mut Context<Self>) -> AnyElement {
        let inside: Vec<String> = files.iter().filter(|(parent, _)| *parent == folder).map(|(_, file)| file.path.clone()).collect();
        let all = inside.iter().all(|path| !left_out.contains(path));
        let name: SharedString = if folder.is_empty() { tr("Project") } else { folder.to_owned().into() };
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(22.))
            .px_2()
            .child(ui::checkbox(SharedString::from(format!("git-folder-{folder}")), all).on_click(cx.listener(move |_, _, _, cx| {
                ProjectGit::global(cx).update(cx, |git, cx| {
                    for path in &inside {
                        if all {
                            git.left_out.insert(path.clone());
                        } else {
                            git.left_out.remove(path);
                        }
                    }
                    cx.notify();
                });
            })))
            .child(icons::icon("folder", 0xc9a55c, 13.))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(name))
            .into_any_element()
    }

    fn repository(&self, status: &Status, cx: &mut Context<Self>) -> AnyElement {
        let git = ProjectGit::global(cx).read(cx);
        let (chosen, busy, has_identity) = (git.chosen().len(), git.busy, git.advice.has_identity());
        let total = status.files.len();
        let mut body = div().flex().flex_col().gap_2().p_2().children(self.notices(cx));
        if total == 0 {
            let text = if status.empty { tr("Nothing to commit yet.") } else { tr("Everything is committed.") };
            return body.child(div().p_1().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)).into_any_element();
        }
        if !has_identity {
            // Git signs each commit: without a name it refuses.
            let save = ui::tool_button("git-identity", tr("Save"), true, cx.listener(|this, _, _, cx| this.set_identity(cx)));
            return body
                .child(notice(tr("Git writes your name and email in every commit, and does not know them yet. They are saved in the settings of git on this machine.").to_string(), None))
                .child(div().flex().items_center().gap_1().child(div().flex_1().child(Input::new(&self.name).xsmall())).child(div().flex_1().child(Input::new(&self.email).xsmall())).child(save))
                .children(self.refused.clone().map(|why| div().text_xs().text_color(rgb(ui::ERROR)).child(why)))
                .into_any_element();
        }
        let ready = chosen > 0 && !busy && !self.message.read(cx).value().trim().is_empty();
        let label = if busy { tr("Committing…").to_string() } else { trf("Commit {count} Files", &[("count", &chosen)]) };
        let commit = div()
            .id("git-commit")
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .h(px(26.))
            .rounded(px(3.))
            .text_sm()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(0xffffff))
            .bg(rgb(crate::create_asset::GREEN))
            .when(!ready, |this| this.opacity(0.5))
            .when(ready, |this| this.cursor_pointer().hover(|this| this.bg(rgb(0x3aa75d))))
            .child(icons::icon("git-commit", 0xffffff, 13.))
            .child(label)
            .tooltip(ui::tooltip(tr("Keeps the chosen files as they are now, with this message (Ctrl+Enter)")))
            .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx)));
        let all = chosen == total;
        let choose = ui::tool_button("git-choose-all", if all { tr("Choose None") } else { tr("Choose All") }, false, move |_, _, cx| {
            ProjectGit::global(cx).update(cx, |git, cx| {
                git.left_out = if all { git.status().map(|status| status.files.iter().map(|file| file.path.clone()).collect()).unwrap_or_default() } else { Default::default() };
                cx.notify();
            });
        });
        body = body.child(Textarea::new(&self.message).small());
        body = body.child(div().flex().items_center().justify_between().child(choose).child(commit));
        div().flex().flex_col().child(div().border_b_1().border_color(rgb(ui::BORDER)).child(self.files(status, cx))).child(body).into_any_element()
    }
}

/// A line that says what is missing, and the button that solves it.
fn notice(text: String, action: Option<AnyElement>) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .p_2()
        .rounded(px(3.))
        .bg(rgb(0x3a3320))
        .text_xs()
        .child(icons::icon("warning", ui::WARN, 13.))
        .child(div().flex_1().min_w(px(0.)).child(text))
        .children(action)
        .into_any_element()
}

impl Focusable for GitView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (state, busy) = {
            let git = ProjectGit::global(cx).read(cx);
            (git.state.clone(), git.busy)
        };
        let title: SharedString = match state.status().and_then(|status| status.branch.clone()) {
            Some(branch) => trf("Git: {branch}", &[("branch", &branch)]).into(),
            None => tr("Git"),
        };
        let ahead = state.status().and_then(|status| status.not_pushed).filter(|ahead| *ahead > 0);
        let quiet = |text: SharedString| div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text);
        let content = match &state {
            GitState::Unknown => div().p_3().child(quiet(tr("Looking at the project…"))).into_any_element(),
            GitState::NoGit => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(quiet(tr("Git is not installed. With it every version of the project is kept, and one can go back to any of them.")))
                .child(div().flex().child(ui::tool_button("git-get", tr("Get Git"), true, |_, _, cx| cx.open_url("https://git-scm.com/download/win"))))
                .into_any_element(),
            GitState::NoRepository => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(quiet(tr("This project is not in git yet. With it every version is kept, and one can go back to any of them.")))
                .child(div().flex().child(ui::tool_button("git-start", if busy { tr("Starting…") } else { tr("Start Version Control") }, true, |_, _, cx| start(cx))))
                .into_any_element(),
            GitState::Failed { error } => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(quiet(tr("Git does not answer for this project:")))
                .child(div().text_xs().text_color(rgb(ui::ERROR)).child(error.clone()))
                .into_any_element(),
            GitState::Repository(status) => self.repository(status, cx),
        };
        div()
            .track_focus(&self.focus)
            .key_context("GitPanel")
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && event.keystroke.modifiers.control {
                    cx.stop_propagation();
                    this.commit(window, cx);
                }
            }))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    ProjectGit::global(cx).update(cx, |git, cx| git.set_open(false, cx));
                }
            }))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(30.))
                    .bg(rgb(ui::HEADER_BG))
                    .text_sm()
                    .child(icons::icon("git-branch", 0xc8c8c8, 13.))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(title))
                    .children(ahead.map(|ahead| {
                        div()
                            .id("git-ahead")
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .child(icons::icon("export", ui::TEXT_DIM, 12.))
                            .child(ahead.to_string())
                            .tooltip(ui::tooltip(tr("Commits that are only on this machine: push them with your git program")))
                    }))
                    .child(
                        ui::icon_button("git-refresh", "restart", None, false, |_, _, cx| ProjectGit::global(cx).update(cx, |git, _| git.refresh(true)))
                            .tooltip(ui::tooltip(tr("Look again"))),
                    ),
            )
            .child(content)
    }
}
