//! The actions the graph answers to. The desktop editor lists them among its commands and
//! gives them the shortcuts of the preferences; the page in the browser has its own.

use crate::host;
use gpui::{App, actions};

actions!(
    oxide_editor,
    [
        Undo,
        Redo,
        SaveScene,
        Duplicate,
        Delete,
        Copy,
        Paste,
        SelectAll,
        SelectNone,
        GizmoTranslate,
        GizmoRotate,
        GizmoScale,
        ToggleGameView,
        GraphAddNode,
        GraphFrame,
        GraphComment,
        GraphNodePreview,
    ]
);

/// A tooltip with the shortcut of `command`, if it has one.
pub fn tip(text: &str, command: &str, cx: &App) -> String {
    match host::get(cx).shortcut(command, cx) {
        Some(key) => format!("{text} ({key})"),
        None => text.to_owned(),
    }
}
