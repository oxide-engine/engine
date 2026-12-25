//! The window of an actor (`docs/actors.md`): its objects in a tree, seen by themselves in a
//! studio, with their Details. It is the document of a `.oxactor` file: a tab of the main
//! window, or a window of its own.
//!
//! As with materials and effects, the editors live in a registry by path: detaching the
//! document makes the panel again, not the work in progress.

pub mod document;
pub mod editor;
pub mod gizmo;
mod view;

pub use editor::ActorEditor;

use crate::i18n::tr;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window, div, prelude::*};
use gpui_component::dock::{BasePanel, PanelEvent};
use std::cell::RefCell;
use std::collections::HashMap;

pub const PANEL_NAME: &str = "oxide.actor_editor";

thread_local! {
    static EDITORS: RefCell<HashMap<String, Entity<ActorEditor>>> = RefCell::new(HashMap::new());
}

pub fn editor_for(path: &str) -> Option<Entity<ActorEditor>> {
    EDITORS.with(|editors| editors.borrow().get(path).cloned())
}

pub fn open_editors() -> Vec<(String, Entity<ActorEditor>)> {
    let mut editors: Vec<_> = EDITORS.with(|editors| editors.borrow().iter().map(|(path, editor)| (path.clone(), editor.clone())).collect());
    editors.sort_by(|a, b| a.0.cmp(&b.0));
    editors
}

/// The editor of the path, made if it is not open.
pub fn ensure_editor(path: &str, cx: &mut App) -> Entity<ActorEditor> {
    if let Some(editor) = editor_for(path) {
        return editor;
    }
    let editor = cx.new(|cx| ActorEditor::new(path, cx));
    EDITORS.with(|editors| editors.borrow_mut().insert(path.to_owned(), editor.clone()));
    editor
}

/// The document has been closed: the game lets go of the objects.
pub fn closed(path: &str, cx: &mut App) {
    if let Some(editor) = EDITORS.with(|editors| editors.borrow_mut().remove(path)) {
        editor.update(cx, |editor, cx| editor.close(cx));
    }
}

/// Writes what the open window has; `None` if the actor has no window.
pub fn save(path: &str, cx: &mut App) -> Option<anyhow::Result<()>> {
    editor_for(path).map(|editor| editor.update(cx, |editor, cx| editor.write(cx)))
}

/// The game read these files again: the open actors that have one of them inside show it.
pub fn reloaded(paths: &[String], cx: &mut App) {
    for (path, editor) in open_editors() {
        editor.update(cx, |editor, cx| {
            if editor.tree.objects.iter().any(|object| object.actor.as_ref().is_some_and(|actor| *actor != path && paths.contains(actor))) {
                editor.reopen(cx);
            }
        });
    }
}

/// The panel of the document: it hosts the editor of the path.
pub struct ActorPanel {
    focus: FocusHandle,
    path: String,
}

impl ActorPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), path }
    }
}

impl EventEmitter<PanelEvent> for ActorPanel {}

impl Focusable for ActorPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        editor_for(&self.path).map_or_else(|| self.focus.clone(), |editor| editor.read(cx).focus_handle(cx))
    }
}

impl gpui_component::dock::Panel for ActorPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr(oxide_protocol::actors::LABEL))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr(oxide_protocol::actors::LABEL)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for ActorPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for ActorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(ensure_editor(&self.path, cx))
    }
}
