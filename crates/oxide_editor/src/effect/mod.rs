//! The visual editor of particle effects (`.oxfx`): the preview rendered
//! by the game and the modules with their parameters, in order of the
//! particle's life. Why modules and not a graph: `docs/vfx.md`.
//!
//! As with materials, the editors live in a registry keyed by path:
//! detaching the document recreates the panel, not the work in progress.

pub mod document;
pub mod editor;
pub mod modules;
pub mod preview;
pub mod widgets;

pub use editor::EffectEditor;

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::ui;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window, div, prelude::*, rgb};
use gpui_component::dock::{BasePanel, PanelEvent};
use std::cell::RefCell;
use std::collections::HashMap;

pub const PANEL_NAME: &str = "oxide.effect_editor";

thread_local! {
    static EDITORS: RefCell<HashMap<String, Entity<EffectEditor>>> = RefCell::new(HashMap::new());
}

pub fn editor_for(path: &str) -> Option<Entity<EffectEditor>> {
    EDITORS.with(|editors| editors.borrow().get(path).cloned())
}

pub fn open_editors() -> Vec<(String, Entity<EffectEditor>)> {
    let mut editors: Vec<_> = EDITORS.with(|editors| editors.borrow().iter().map(|(path, editor)| (path.clone(), editor.clone())).collect());
    editors.sort_by(|a, b| a.0.cmp(&b.0));
    editors
}

/// The editor of the path, created by reading the file if it is not already open.
pub fn ensure_editor(path: &str, cx: &mut App) -> Result<Entity<EffectEditor>, String> {
    if let Some(editor) = editor_for(path) {
        return Ok(editor);
    }
    let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).ok_or_else(|| tr("No project open").to_string())?;
    let doc = document::Document::open(path, &content).map_err(|error| format!("{error:#}"))?;
    let editor = cx.new(|cx| EffectEditor::new(doc, cx));
    EDITORS.with(|editors| editors.borrow_mut().insert(path.to_owned(), editor.clone()));
    Ok(editor)
}

/// The document has been closed: the preview in the game tears itself down.
pub fn closed(path: &str) {
    EDITORS.with(|editors| editors.borrow_mut().remove(path));
}

/// The document's panel: it hosts the editor of the path.
pub struct EffectPanel {
    focus: FocusHandle,
    path: String,
}

impl EffectPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), path }
    }
}

impl EventEmitter<PanelEvent> for EffectPanel {}

impl Focusable for EffectPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        editor_for(&self.path).map_or_else(|| self.focus.clone(), |editor| editor.read(cx).focus_handle(cx))
    }
}

impl gpui_component::dock::Panel for EffectPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("Effect"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("Effect")
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for EffectPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for EffectPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match ensure_editor(&self.path, cx) {
            Ok(editor) => div().size_full().child(editor),
            Err(error) => div()
                .track_focus(&self.focus)
                .size_full()
                .bg(rgb(ui::PANEL_BG))
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().text_color(rgb(ui::ERROR)).child(trf("Cannot open {path}", &[("path", &self.path)])))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(error)),
        }
    }
}
