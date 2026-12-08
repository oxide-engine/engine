//! Find in Project: a search over the whole project, like Unreal's "Find in
//! Blueprints" or an IDE's "Find in Files". It looks at asset names, folders
//! and the text of the engine's formats (levels, materials, scripts, UI,
//! string tables…) through the project's search index, and shows where the
//! words are. A click selects the asset in the Content Browser, a double
//! click opens it.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::panels::content_browser::kind_icon_small;
use crate::project::{ProjectState, file_name, kind_label, parent_folder};
use crate::ui;
use gpui::{AnyElement, App, Context, Entity, FocusHandle, Render, ScrollHandle, SharedString, Subscription, Window, WindowId, div, prelude::*, px, rgb};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use oxide_project::{AssetDatabase, SearchHit};
use std::time::Duration;

/// Typing pause before a search starts.
const DEBOUNCE: Duration = Duration::from_millis(120);
/// The most results shown.
pub const MAX_RESULTS: usize = 200;

pub struct FindInProjectPanel {
    focus: FocusHandle,
    search: Option<(Entity<InputState>, Subscription)>,
    inputs_window: Option<WindowId>,
    /// Text to put in the search box at the next draw (from the control API).
    pending_query: Option<String>,
    query: String,
    hits: Vec<SearchHit>,
    /// The query the hits belong to.
    searched: Option<String>,
    /// Grows with every search: a slow result for an older query is dropped.
    generation: u64,
    /// The index the hits came from: a new scan searches again.
    index_version: usize,
    selected: Option<String>,
    scroll: ScrollHandle,
}

impl FindInProjectPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |this, state, cx| {
            let version = index_version(state.read(cx));
            if version != this.index_version {
                this.index_version = version;
                this.run_search(cx);
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            search: None,
            inputs_window: None,
            pending_query: None,
            query: String::new(),
            hits: Vec::new(),
            searched: None,
            generation: 0,
            index_version: 0,
            selected: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// Searches for `text` and shows it in the search box.
    pub fn set_query(&mut self, text: String, cx: &mut Context<Self>) {
        self.pending_query = Some(text.clone());
        self.query = text.trim().to_owned();
        self.run_search(cx);
        cx.notify();
    }

    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let window_id = window.window_handle().window_id();
        if self.inputs_window != Some(window_id) {
            self.inputs_window = Some(window_id);
            self.search = None;
        }
        if self.search.is_none() {
            let query = self.query.clone();
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("Search names, folders and content…"), window, cx);
                input.set_value(query, window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().trim().to_owned();
                    if text != this.query {
                        this.query = text;
                        this.run_search(cx);
                    }
                }
            });
            self.search = Some((input, subscription));
        }
        let input = self.search.as_ref().map(|(input, _)| input.clone()).expect("created above");
        if let Some(text) = self.pending_query.take() {
            input.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.focus(window, cx);
            });
        }
        input
    }

    /// Searches the index away from the UI thread, after a short pause.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let query = self.query.clone();
        let project = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.project.clone());
        let (Some(project), false) = (project, query.is_empty()) else {
            self.hits.clear();
            self.searched = None;
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            if this.update(cx, |this, _| this.generation != generation).unwrap_or(true) {
                return;
            }
            let found = cx
                .background_executor()
                .spawn({
                    let query = query.clone();
                    async move { AssetDatabase::search(&project, &query, &[], MAX_RESULTS) }
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.hits = found.unwrap_or_default();
                this.searched = Some(query);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn row(&self, index: usize, hit: &SearchHit, cx: &mut Context<Self>) -> AnyElement {
        let path = hit.path.clone();
        let selected = self.selected.as_deref() == Some(hit.path.as_str());
        let folder = parent_folder(&hit.path).filter(|folder| !folder.is_empty()).map_or_else(|| "Content".to_owned(), |folder| format!("Content/{folder}"));
        div()
            .id(("find-hit", index))
            .flex()
            .flex_col()
            .gap(px(1.))
            .px_2()
            .py(px(3.))
            .cursor_pointer()
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .when(selected, |this| this.bg(rgb(ui::SELECTED)))
            .when(!selected, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(kind_icon_small(hit.kind))
                    .child(div().flex_none().child(file_name(&hit.path).to_owned()))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(folder))
                    .child(div().flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr(kind_label(hit.kind)))),
            )
            .when(!hit.snippet.is_empty(), |this| this.child(snippet(hit)))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.selected = Some(path.clone());
                cx.notify();
                if event.click_count() >= 2 {
                    crate::asset_actions::open_asset(&path, cx);
                } else {
                    crate::asset_actions::show_in_content_browser(&path, cx);
                }
            }))
            .into_any_element()
    }
}

/// The version of the index the project shows: changes after every scan.
fn index_version(state: &ProjectState) -> usize {
    state.current.as_ref().map_or(0, |open| std::sync::Arc::as_ptr(&open.db) as usize)
}

/// The text around the match, the matching words highlighted.
fn snippet(hit: &SearchHit) -> AnyElement {
    let text = &hit.snippet;
    let mut line = div().pl(px(22.)).flex().overflow_hidden().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM));
    let mut at = 0;
    for range in &hit.highlights {
        let (Some(before), Some(word)) = (text.get(at..range.start), text.get(range.clone())) else { break };
        if !before.is_empty() {
            line = line.child(div().flex_none().child(before.to_owned()));
        }
        line = line.child(div().flex_none().text_color(rgb(ui::TEXT)).font_weight(gpui::FontWeight::BOLD).child(word.to_owned()));
        at = range.end;
    }
    if let Some(rest) = text.get(at..).filter(|rest| !rest.is_empty()) {
        line = line.child(div().flex_none().child(rest.to_owned()));
    }
    line.into_any_element()
}

/// Opens Find in Project, with `query` in the search box when given.
pub fn show(query: Option<String>, cx: &mut App) {
    let panel = cx.global::<crate::panels::Panels>().find_in_project.clone();
    if let Some(query) = query {
        panel.update(cx, |panel, cx| panel.set_query(query, cx));
    }
    crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(PanelKind::FindInProject, cx));
}

panel_presentation!(FindInProjectPanel, PanelKind::FindInProject);

impl BasePanel for FindInProjectPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::FindInProject.name()
    }
}

impl Render for FindInProjectPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search = self.ensure_search(window, cx);
        let has_project = ProjectState::global(cx).read(cx).current.is_some();
        let count = self.hits.len();
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(34.))
            .flex_none()
            .px_2()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(div().flex_1().max_w(px(420.)).child(Input::new(&search).xsmall()))
            .child(div().flex_1())
            .when(self.searched.is_some(), |this| {
                let text = if count >= MAX_RESULTS { trf("First {count} results", &[("count", &count)]) } else { trf("{count} results", &[("count", &count)]) };
                this.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text))
            });
        let empty = if !has_project {
            Some(tr("Open a project to search it.").to_string())
        } else if self.query.is_empty() {
            Some(tr("Type to search the whole project: asset names, folders, and the text of levels, materials, scripts, UI and string tables.").to_string())
        } else if self.searched.as_deref() == Some(self.query.as_str()) && self.hits.is_empty() {
            Some(trf("Nothing in the project matches \"{query}\".", &[("query", &self.query)]))
        } else {
            None
        };
        let rows: Vec<AnyElement> = self.hits.clone().iter().enumerate().map(|(index, hit)| self.row(index, hit, cx)).collect();
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::FindInProject))
            .child(toolbar)
            .when_some(empty, |this, text| this.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(SharedString::from(text))))
            .child(ui::scroll_column("find-in-project-results", &self.scroll, |list| list.flex().flex_col().children(rows)))
    }
}
