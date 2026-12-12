//! The waveform editor of the audio clips: trim, fades, normalisation,
//! markers and loop regions, measures, WAV export (`docs/audio.md`).
//!
//! As for materials and effects, the editors are in a registry by path: a
//! document moved to another window keeps the work in progress.

pub mod document;
pub mod editor;
mod panel;
pub mod view;

pub use editor::WaveformEditor;

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::ui;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window, div, prelude::*, rgb};
use gpui_component::dock::{BasePanel, PanelEvent};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub const PANEL_NAME: &str = "oxide.waveform_editor";

thread_local! {
    static EDITORS: RefCell<HashMap<String, Entity<WaveformEditor>>> = RefCell::new(HashMap::new());
    /// Clips with unsaved edits: the tabs ask without access to the editors.
    static DIRTY: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

pub fn editor_for(path: &str) -> Option<Entity<WaveformEditor>> {
    EDITORS.with(|editors| editors.borrow().get(path).cloned())
}

pub fn open_editors() -> Vec<(String, Entity<WaveformEditor>)> {
    let mut editors: Vec<_> = EDITORS.with(|editors| editors.borrow().iter().map(|(path, editor)| (path.clone(), editor.clone())).collect());
    editors.sort_by(|a, b| a.0.cmp(&b.0));
    editors
}

/// The editor of a clip, made if it is not open yet.
pub fn ensure_editor(path: &str, cx: &mut App) -> Result<Entity<WaveformEditor>, String> {
    if let Some(editor) = editor_for(path) {
        return Ok(editor);
    }
    let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).ok_or_else(|| tr("No project open").to_string())?;
    let doc = document::Document::open(path, &content).map_err(|error| format!("{error:#}"))?;
    let editor = cx.new(|cx| WaveformEditor::new(doc, cx));
    EDITORS.with(|editors| editors.borrow_mut().insert(path.to_owned(), editor.clone()));
    Ok(editor)
}

pub fn is_dirty(path: &str) -> bool {
    DIRTY.with(|dirty| dirty.borrow().contains(path))
}

fn set_dirty(path: &str, dirty: bool) {
    DIRTY.with(|set| {
        if dirty {
            set.borrow_mut().insert(path.to_owned());
        } else {
            set.borrow_mut().remove(path);
        }
    });
}

/// Saves the edits of an open clip (Save All, the question when it closes).
pub fn save(path: &str, cx: &mut App) -> anyhow::Result<()> {
    let Some(editor) = editor_for(path) else { return Ok(()) };
    anyhow::ensure!(editor.update(cx, |editor, cx| editor.save(cx)), "{}", trf("Cannot save {path}", &[("path", &path)]));
    Ok(())
}

/// The document was closed: the sound stops, unsaved edits go.
pub fn closed(path: &str, cx: &mut App) {
    set_dirty(path, false);
    if let Some(editor) = EDITORS.with(|editors| editors.borrow_mut().remove(path)) {
        editor.update(cx, |editor, cx| editor.stop(cx));
    }
}

/// The panel of the document: it hosts the editor of the clip.
pub struct WaveformPanel {
    focus: FocusHandle,
    path: String,
}

impl WaveformPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), path }
    }
}

impl EventEmitter<PanelEvent> for WaveformPanel {}

impl Focusable for WaveformPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        editor_for(&self.path).map_or_else(|| self.focus.clone(), |editor| editor.read(cx).focus_handle(cx))
    }
}

impl gpui_component::dock::Panel for WaveformPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("Waveform"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("Waveform")
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for WaveformPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for WaveformPanel {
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
