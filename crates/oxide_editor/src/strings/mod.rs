//! L'editor delle string table (`.oxloc`): le lingue di una cartella in una
//! tabella sola, con i testi mancanti, le chiavi inutilizzate e dove si usa
//! ogni chiave. Aprire un'altra lingua della stessa cartella porta allo
//! stesso documento.

pub mod csv;
pub mod document;
pub mod editor;
pub mod references;

pub use editor::StringsEditor;

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::ui;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window, div, prelude::*, rgb};
use gpui_component::dock::{BasePanel, PanelEvent};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub const PANEL_NAME: &str = "oxide.strings_editor";

thread_local! {
    /// Per cartella delle tabelle.
    static EDITORS: RefCell<HashMap<String, Entity<StringsEditor>>> = RefCell::new(HashMap::new());
    /// Le cartelle con modifiche non salvate: si leggono senza contesto.
    static DIRTY: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

pub(crate) fn set_dirty(folder: &str, dirty: bool) {
    DIRTY.with(|set| {
        let mut set = set.borrow_mut();
        if dirty {
            set.insert(folder.to_owned());
        } else {
            set.remove(folder);
        }
    });
}

pub fn is_table(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".oxloc")
}

/// La cartella delle tabelle di un `.oxloc`.
pub fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Due tabelle della stessa cartella: lo stesso documento.
pub fn same_document(a: &str, b: &str) -> bool {
    is_table(a) && is_table(b) && folder_of(a) == folder_of(b)
}

pub fn editor_for(path: &str) -> Option<Entity<StringsEditor>> {
    if !is_table(path) {
        return None;
    }
    EDITORS.with(|editors| editors.borrow().get(folder_of(path)).cloned())
}

pub fn open_editors() -> Vec<(String, Entity<StringsEditor>)> {
    let mut editors: Vec<_> = EDITORS.with(|editors| editors.borrow().iter().map(|(folder, editor)| (folder.clone(), editor.clone())).collect());
    editors.sort_by(|a, b| a.0.cmp(&b.0));
    editors
}

/// L'editor della cartella di `path`, creato leggendo le tabelle se manca.
pub fn ensure_editor(path: &str, cx: &mut App) -> Result<Entity<StringsEditor>, String> {
    if let Some(editor) = editor_for(path) {
        return Ok(editor);
    }
    let content = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).ok_or_else(|| tr("No project open").to_string())?;
    let doc = document::Document::open(path, &content).map_err(|error| format!("{error:#}"))?;
    let editor = cx.new(|cx| StringsEditor::new(doc, cx));
    EDITORS.with(|editors| editors.borrow_mut().insert(folder_of(path).to_owned(), editor.clone()));
    Ok(editor)
}

/// Le tabelle hanno modifiche non salvate (pallino della scheda, conferme).
pub fn is_dirty(path: &str) -> bool {
    is_table(path) && DIRTY.with(|set| set.borrow().contains(folder_of(path)))
}

/// Salva tutte le lingue della cartella di `path`.
pub fn save(path: &str, cx: &mut App) -> anyhow::Result<()> {
    let editor = editor_for(path).ok_or_else(|| anyhow::anyhow!("{path} is not open"))?;
    let saved = editor.update(cx, |editor, cx| editor.save(cx));
    anyhow::ensure!(saved, "cannot save the strings of {}", folder_of(path));
    Ok(())
}

/// Il documento è stato chiuso: le modifiche non salvate si buttano.
pub fn closed(path: &str) {
    if is_table(path) {
        EDITORS.with(|editors| editors.borrow_mut().remove(folder_of(path)));
        set_dirty(folder_of(path), false);
    }
}

/// Il pannello del documento: ospita l'editor della cartella.
pub struct StringsPanel {
    focus: FocusHandle,
    path: String,
}

impl StringsPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), path }
    }
}

impl EventEmitter<PanelEvent> for StringsPanel {}

impl Focusable for StringsPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        editor_for(&self.path).map_or_else(|| self.focus.clone(), |editor| editor.read(cx).focus_handle(cx))
    }
}

impl gpui_component::dock::Panel for StringsPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("String Table"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("String Table")
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for StringsPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for StringsPanel {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_of_a_folder_are_one_document() {
        assert!(same_document("ui/locale/en.oxloc", "ui/locale/it.oxloc"));
        assert!(!same_document("ui/locale/en.oxloc", "other/it.oxloc"));
        assert!(!same_document("ui/locale/en.oxloc", "ui/locale/menu.oxui"));
        assert_eq!(folder_of("en.oxloc"), "");
    }
}
