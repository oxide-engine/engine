//! The text of a `.ox` file as the patch graph edits it (`docs/live.md`,
//! "Phase 2 decisions").
//!
//! The graph is a view of the text: every graph edit
//! ([`oxide_tarsia::patch_graph::apply`]) rewrites only the spans it changes,
//! and the result becomes the draft of the file, exactly as if it had been
//! typed in the Tarsia editor. The text editor, the graph view and the
//! control API (`live.graph.*`) all go through here, so they share one
//! undo history of graph edits per file: an undo puts back the text before
//! the edit, as long as nobody changed the text since (typing in between
//! clears the history: the text editor has its own undo).

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{App, Entity, WeakEntity};
use oxide_tarsia::patch_graph::{self, EditOutcome, GraphEdit};

use crate::panels::asset_document::{discard_draft, set_draft};
use crate::project::ProjectState;
use crate::tarsia_editor::TarsiaEditorPanel;
use crate::workspace::Workspace;

/// How many graph edits a file remembers.
const HISTORY_LIMIT: usize = 200;

struct Step {
    label: &'static str,
    before: String,
    after: String,
}

#[derive(Default)]
struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
}

thread_local! {
    static HISTORY: RefCell<HashMap<String, History>> = RefCell::new(HashMap::new());
    /// The open Tarsia editors, by Content path.
    static PANELS: RefCell<HashMap<String, WeakEntity<TarsiaEditorPanel>>> = RefCell::new(HashMap::new());
}

pub fn register_panel(path: &str, panel: WeakEntity<TarsiaEditorPanel>) {
    PANELS.with(|panels| panels.borrow_mut().insert(path.to_owned(), panel));
}

/// The open Tarsia editor of a file.
pub fn panel_for(path: &str, cx: &App) -> Option<Entity<TarsiaEditorPanel>> {
    let panel = PANELS.with(|panels| panels.borrow().get(path).cloned())?.upgrade();
    if panel.is_none() {
        PANELS.with(|panels| panels.borrow_mut().remove(path));
    }
    let _ = cx;
    panel
}

/// The file as saved.
pub fn saved_text(path: &str, cx: &App) -> Option<String> {
    let file = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(path))?;
    std::fs::read_to_string(file).ok()
}

/// The text being edited: the draft, or the file.
pub fn text(path: &str, cx: &App) -> Option<String> {
    let saved = saved_text(path, cx);
    match crate::panels::asset_document::draft_text(path) {
        Some(draft) => Some(draft),
        None => saved,
    }
}

/// Makes `text` the text of the file being edited (its draft) and tells the
/// open editor.
pub fn store(path: &str, text: String, cx: &mut App) {
    let saved = saved_text(path, cx).unwrap_or_default();
    if text == saved {
        discard_draft(path);
    } else {
        set_draft(path, text.clone());
    }
    if let Some(panel) = panel_for(path, cx) {
        panel.update(cx, |panel, cx| panel.text_from_graph(text, cx));
    }
    if let Some(workspace) = Workspace::try_global(cx) {
        workspace.update(cx, |_, cx| cx.notify());
    }
}

fn label_of(edit: &GraphEdit) -> &'static str {
    match edit {
        GraphEdit::Move { .. } => "Move Node",
        GraphEdit::SetValue { .. } => "Set Value",
        GraphEdit::Connect { .. } => "Connect",
        GraphEdit::Disconnect { .. } => "Disconnect",
        GraphEdit::Add { .. } => "Add Node",
        GraphEdit::Remove { .. } => "Remove Node",
        GraphEdit::Rename { .. } => "Rename",
    }
}

/// Applies graph edits in order to the text of `path` (patch `patch`, the
/// first of the file if `None`) as one undo step. Nothing changes if one
/// of them fails. The outcome is the last edit's.
pub fn edit(path: &str, patch: Option<&str>, edits: &[GraphEdit], cx: &mut App) -> Result<EditOutcome, String> {
    let before = text(path, cx).ok_or_else(|| format!("cannot read {path}"))?;
    let mut current = before.clone();
    let mut outcome = EditOutcome { text: current.clone(), node: None };
    for edit in edits {
        outcome = patch_graph::apply(&current, patch, edit)?;
        current = outcome.text.clone();
    }
    if current != before {
        let label = edits.first().map_or("Edit", label_of);
        HISTORY.with(|history| {
            let mut history = history.borrow_mut();
            let entry = history.entry(path.to_owned()).or_default();
            entry.undo.push(Step { label, before, after: current.clone() });
            if entry.undo.len() > HISTORY_LIMIT {
                entry.undo.remove(0);
            }
            entry.redo.clear();
        });
        store(path, current, cx);
    }
    Ok(outcome)
}

/// Undoes (or redoes) the last graph edit of the file. `Ok(None)`: nothing
/// to undo; the label of the edit otherwise.
pub fn undo(path: &str, redo: bool, cx: &mut App) -> Result<Option<&'static str>, String> {
    let current = text(path, cx).unwrap_or_default();
    let step = HISTORY.with(|history| {
        let mut history = history.borrow_mut();
        let entry = history.entry(path.to_owned()).or_default();
        let stack = if redo { &mut entry.redo } else { &mut entry.undo };
        let step = stack.pop()?;
        let expected = if redo { &step.before } else { &step.after };
        if *expected != current {
            // The text changed since (typed by hand): the history no longer fits it.
            entry.undo.clear();
            entry.redo.clear();
            return Some(Err("the text changed since the last graph edit: use the undo of the text editor".to_owned()));
        }
        Some(Ok(step))
    });
    let Some(step) = step else { return Ok(None) };
    let step = step?;
    let label = step.label;
    let target = if redo { step.after.clone() } else { step.before.clone() };
    HISTORY.with(|history| {
        let mut history = history.borrow_mut();
        let entry = history.entry(path.to_owned()).or_default();
        if redo { entry.undo.push(step) } else { entry.redo.push(step) }
    });
    store(path, target, cx);
    Ok(Some(label))
}

pub fn can_undo(path: &str, redo: bool) -> bool {
    HISTORY.with(|history| history.borrow().get(path).is_some_and(|entry| !if redo { &entry.redo } else { &entry.undo }.is_empty()))
}

/// `true` if the text has at least one `patch`.
pub fn has_patch(text: &str) -> bool {
    text.contains("patch") && !patch_graph::PatchGraph::build_all(text).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_every_edit() {
        let edits = [
            GraphEdit::Move { node: "s:a".into(), x: 0., y: 0. },
            GraphEdit::Remove { node: "s:a".into() },
            GraphEdit::Rename { node: "s:a".into(), name: "b".into() },
        ];
        assert_eq!(edits.iter().map(label_of).collect::<Vec<_>>(), ["Move Node", "Remove Node", "Rename"]);
        assert!(has_patch("patch P { signal a = 1.0 }"));
        assert!(!has_patch("component C { speed: float = 1.0 }"));
    }
}
