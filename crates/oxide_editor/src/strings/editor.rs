//! L'editor delle string table: una riga per chiave, una colonna per lingua,
//! come un foglio di calcolo. Accanto, dove si usa la chiave scelta.

use super::csv;
use super::document::{Document, FALLBACK, builtin};
use super::references::{self, Place, References};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::Toast;
use crate::workspace::Workspace;
use crate::{actions, icons, ui};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyDownEvent, PathPromptOptions, Render, SharedString, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, rgb, uniform_list,
};
use gpui_component::Sizable as _;
use gpui_component::input::{IndentInline, Input, InputEvent, InputState, OutdentInline};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

const ROW: f32 = 28.;
const KEY_WIDTH: f32 = 250.;
const STATUS_WIDTH: f32 = 26.;
const SIDE_WIDTH: f32 = 300.;

/// I nomi delle lingue più comuni, scritti nella lingua stessa.
const KNOWN_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("it", "Italiano"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("pt", "Português"),
    ("pt-BR", "Português (Brasil)"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("tr", "Türkçe"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁體中文"),
    ("ar", "العربية"),
    ("sv", "Svenska"),
    ("cs", "Čeština"),
];

pub fn language_name(code: &str) -> String {
    KNOWN_LANGUAGES.iter().find(|(known, _)| known.eq_ignore_ascii_case(code)).map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Missing,
    Unused,
}

impl Filter {
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Missing => "missing",
            Self::Unused => "unused",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        [Self::All, Self::Missing, Self::Unused].into_iter().find(|filter| filter.key() == key)
    }
}

/// Cosa si sta scrivendo in una casella.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Text { key: String, language: String },
    Key(String),
    NewKey,
    NewLanguage,
}

/// Il testo di una cella e da dove viene.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    /// Scritto nella tabella del progetto.
    Own(String),
    /// Non scritto: il gioco mostra quello standard di Oxide.
    Inherited(String),
    /// Non c'è: il gioco mostra la lingua di riserva, se c'è, o la chiave.
    Missing(Option<String>),
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub cells: Vec<Cell>,
    /// Scritta in una tabella del progetto.
    pub own: bool,
    pub unused: bool,
}

impl Row {
    pub fn missing(&self) -> bool {
        self.cells.iter().any(|cell| matches!(cell, Cell::Missing(_)))
    }
}

pub struct StringsEditor {
    focus: FocusHandle,
    pub doc: Document,
    pub refs: Option<Arc<References>>,
    pub scanning: bool,
    rescan: bool,
    pub filter: Filter,
    pub search: String,
    search_input: Option<(Entity<InputState>, Subscription)>,
    pub selected: Option<String>,
    pub editing: Option<Target>,
    /// La casella da aprire dopo l'Invio che ha aggiunto una chiave.
    pending: Option<Target>,
    cell: Option<(Entity<InputState>, Subscription)>,
    scroll: UniformListScrollHandle,
    /// L'ultimo errore, sotto la tabella.
    pub message: Option<String>,
}

impl StringsEditor {
    pub fn new(doc: Document, cx: &mut Context<Self>) -> Self {
        // Dopo un import (un file salvato altrove, un rename) i riferimenti e
        // le tabelle si rileggono.
        cx.observe(&ProjectState::global(cx), |this, _, cx| {
            if this.doc.follow_files() {
                this.editing = None;
                this.tab_changed(cx);
            }
            this.scan(cx);
            cx.notify();
        })
        .detach();
        let mut editor = Self {
            focus: cx.focus_handle(),
            doc,
            refs: None,
            scanning: false,
            rescan: false,
            filter: Filter::All,
            search: String::new(),
            search_input: None,
            selected: None,
            editing: None,
            pending: None,
            cell: None,
            scroll: UniformListScrollHandle::new(),
            message: None,
        };
        editor.scan(cx);
        editor
    }

    /// Rilegge i riferimenti in un thread di lavoro.
    pub fn scan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            self.rescan = true;
            return;
        }
        let game = ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.game_dir.clone().ok());
        let content = self.doc.content().to_path_buf();
        self.scanning = true;
        let task = cx.background_spawn(async move { references::collect(&content, game.as_deref()) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.refs = Some(Arc::new(found));
                this.scanning = false;
                if std::mem::take(&mut this.rescan) {
                    this.scan(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----- righe

    /// Tutte le righe: le chiavi del progetto e quelle usate, in ordine.
    pub fn rows(&self) -> Vec<Row> {
        let languages = self.doc.languages();
        let own = self.doc.keys();
        let mut keys: BTreeSet<String> = own.clone();
        if let Some(refs) = &self.refs {
            keys.extend(refs.keys.keys().cloned());
        }
        keys.into_iter()
            .map(|key| {
                let cells = languages
                    .iter()
                    .map(|language| {
                        if let Some(text) = self.doc.get(&key, language) {
                            Cell::Own(text.to_owned())
                        } else if let Some(text) = Document::inherited(&key, language) {
                            Cell::Inherited(text.to_owned())
                        } else {
                            // Il gioco cerca nella lingua di riserva, poi mostra la chiave.
                            let shown = (language != FALLBACK)
                                .then(|| self.doc.get(&key, FALLBACK).or_else(|| Document::inherited(&key, FALLBACK)).map(str::to_owned))
                                .flatten()
                                .filter(|text| !text.is_empty());
                            Cell::Missing(shown)
                        }
                    })
                    .collect();
                let standard = builtin().values().any(|table| table.strings.contains_key(&key));
                let unused = own.contains(&key) && !standard && self.refs.as_ref().is_some_and(|refs| !refs.is_used(&key));
                Row { own: own.contains(&key), key, cells, unused }
            })
            .collect()
    }

    /// Le righe che si vedono con filtro e ricerca.
    pub fn visible(&self, rows: Vec<Row>) -> Vec<Row> {
        let needle = self.search.trim().to_lowercase();
        rows.into_iter()
            .filter(|row| match self.filter {
                Filter::All => true,
                Filter::Missing => row.missing(),
                Filter::Unused => row.unused,
            })
            .filter(|row| {
                needle.is_empty()
                    || row.key.to_lowercase().contains(&needle)
                    || row.cells.iter().any(|cell| match cell {
                        Cell::Own(text) | Cell::Inherited(text) => text.to_lowercase().contains(&needle),
                        Cell::Missing(_) => false,
                    })
            })
            .collect()
    }

    // ----- modifiche

    fn changed(&mut self, result: Result<(), String>, cx: &mut Context<Self>) -> bool {
        let done = result.is_ok();
        self.message = result.err();
        self.tab_changed(cx);
        cx.notify();
        done
    }

    pub fn apply(&mut self, edit: impl FnOnce(&mut Document) -> Result<(), String>, cx: &mut Context<Self>) -> bool {
        let result = edit(&mut self.doc);
        self.changed(result, cx)
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> bool {
        self.editing = None;
        let done = self.doc.undo();
        self.changed(Ok(()), cx);
        done
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> bool {
        self.editing = None;
        let done = self.doc.redo();
        self.changed(Ok(()), cx);
        done
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.doc.revert();
        self.changed(Ok(()), cx);
    }

    /// Le chiavi che nessuno usa.
    pub fn unused_keys(&self) -> Vec<String> {
        self.rows().into_iter().filter(|row| row.unused).map(|row| row.key).collect()
    }

    pub fn remove_unused(&mut self, cx: &mut Context<Self>) -> usize {
        let keys = self.unused_keys();
        let count = keys.len();
        if count > 0 {
            self.apply(|doc| doc.remove(&keys), cx);
        }
        count
    }

    fn game_dir(cx: &App) -> Option<PathBuf> {
        ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.game_dir.clone().ok())
    }

    /// Scrive le tabelle cambiate e, se si sono rinominate chiavi, i file che
    /// le usano. Un asset aperto con modifiche non salvate non si tocca.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        self.commit_editing(cx);
        let content = self.doc.content().to_path_buf();
        let files = self.doc.changed_files();
        let mut written = Vec::new();
        for (path, text) in &files {
            let file = content.join(path);
            let result = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, text));
            if let Err(error) = result {
                let error = format!("{error:#}");
                self.message = Some(trf("Cannot save {path}: {error}", &[("path", path), ("error", &error)]));
                Toast::error(trf("Cannot save {path}", &[("path", path)])).text(error).show(cx);
                cx.notify();
                return false;
            }
            written.push((path.clone(), text.clone()));
        }
        let renames = self.doc.renames().to_vec();
        let mut touched: Vec<String> = written.iter().map(|(path, _)| path.clone()).collect();
        let mut skipped = Vec::new();
        let mut code = 0;
        if !renames.is_empty() {
            let game = Self::game_dir(cx);
            for (place, file) in references::files(&content, game.as_deref()) {
                if let Place::Content(path) = &place
                    && crate::panels::asset_document::is_dirty(path)
                {
                    skipped.push(path.clone());
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&file) else { continue };
                let Some(updated) = references::rename_in(&text, &renames) else { continue };
                if std::fs::write(&file, updated).is_err() {
                    skipped.push(file.display().to_string());
                    continue;
                }
                match place {
                    Place::Content(path) => touched.push(path),
                    Place::Code(_) => code += 1,
                }
            }
        }
        self.doc.mark_saved(&written);
        let log: Vec<String> = written.iter().map(|(path, _)| trf("Saved {path}", &[("path", path)])).collect();
        let updated = touched.len().saturating_sub(written.len()) + code;
        Session::global(cx).update(cx, |session, _| {
            for line in log {
                session.log.editor(crate::log::Level::Info, line);
            }
            if updated > 0 {
                session.log.editor(crate::log::Level::Info, trf("Renamed keys updated in {count} files", &[("count", &updated)]));
            }
        });
        if !skipped.is_empty() {
            Toast::warning(tr("Some files still use the old key names"))
                .text(trf("They have unsaved changes or cannot be written: {files}", &[("files", &skipped.join(", "))]))
                .show(cx);
        }
        if !touched.is_empty() {
            ProjectState::global(cx).update(cx, |state, cx| state.reimport(touched, cx));
        }
        self.message = None;
        self.tab_changed(cx);
        self.scan(cx);
        cx.notify();
        true
    }

    /// Il pallino della scheda segue le modifiche.
    fn tab_changed(&self, cx: &mut Context<Self>) {
        super::set_dirty(&self.doc.folder, self.doc.is_dirty());
        let workspace = Workspace::global(cx);
        cx.defer(move |cx| workspace.update(cx, |_, cx| cx.notify()));
    }

    // ----- foglio dei traduttori

    pub fn export_to(&mut self, file: &std::path::Path) -> Result<usize, String> {
        let used: BTreeSet<String> = self.rows().into_iter().map(|row| row.key).collect();
        let sheet = self.doc.export(&used);
        std::fs::write(file, csv::write(&sheet)).map_err(|error| format!("{}: {error}", file.display()))?;
        Ok(sheet.rows.len())
    }

    pub fn import_from(&mut self, file: &std::path::Path, cx: &mut Context<Self>) -> Result<usize, String> {
        let text = std::fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()))?;
        let sheet = csv::read(&text)?;
        let changed = self.doc.import(&sheet);
        let count = changed.clone().unwrap_or(0);
        self.changed(changed.map(|_| ()), cx);
        Ok(count)
    }

    fn export_dialog(&mut self, cx: &mut Context<Self>) {
        let dir = ProjectState::global(cx).read(cx).root().map_or_else(|| self.doc.content().to_path_buf(), std::path::Path::to_path_buf);
        let receiver = cx.prompt_for_new_path(&dir, Some("strings.csv"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(file))) = receiver.await else { return };
            let _ = this.update(cx, |this, cx| match this.export_to(&file) {
                Ok(count) => {
                    Toast::success(tr("Strings exported")).text(trf("{count} keys in {file}", &[("count", &count), ("file", &file.display())])).show(cx);
                }
                Err(error) => {
                    Toast::error(tr("Cannot export the strings")).text(error).show(cx);
                }
            });
        })
        .detach();
    }

    fn import_dialog(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("Import Translations")) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(files))) = receiver.await else { return };
            let Some(file) = files.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| match this.import_from(&file, cx) {
                Ok(count) => {
                    Toast::success(tr("Translations imported")).text(trf("{count} texts changed: save to keep them", &[("count", &count)])).show(cx);
                }
                Err(error) => {
                    Toast::error(tr("Cannot import the translations")).text(error).show(cx);
                }
            });
        })
        .detach();
    }

    // ----- caselle

    /// Comincia a scrivere in una cella, con il testo che ha.
    pub fn start_edit(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_editing(cx);
        let text = match &target {
            Target::Text { key, language } => {
                self.selected = Some(key.clone());
                self.doc.get(key, language).map(str::to_owned).or_else(|| Document::inherited(key, language).map(str::to_owned)).unwrap_or_default()
            }
            Target::Key(key) => {
                self.selected = Some(key.clone());
                key.clone()
            }
            Target::NewKey | Target::NewLanguage => String::new(),
        };
        let placeholder = match &target {
            Target::NewKey => tr("new.key"),
            Target::NewLanguage => tr("Language code, e.g. fr"),
            _ => SharedString::default(),
        };
        let input = match &self.cell {
            Some((input, _)) => input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx));
                let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        this.commit_editing(cx);
                        // Una chiave appena aggiunta: subito il suo testo.
                        if let Some(target) = this.pending.take() {
                            this.start_edit(target, window, cx);
                        }
                    }
                    InputEvent::Blur => {
                        this.commit_editing(cx);
                        this.pending = None;
                    }
                    _ => {}
                });
                self.cell = Some((input.clone(), subscription));
                input
            }
        };
        input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        // La casella riceve le azioni solo dopo il suo primo disegno.
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx));
        });
        self.editing = Some(target);
        cx.notify();
    }

    /// Tab e Maiusc+Tab: alla lingua accanto, o alla riga dopo/prima.
    /// `false` se non si sta scrivendo un testo.
    fn tab_move(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Target::Text { key, language }) = self.editing.clone() else { return false };
        self.commit_editing(cx);
        let languages = self.doc.languages();
        let rows = self.visible(self.rows());
        let column = languages.iter().position(|l| *l == language).unwrap_or(0);
        let row = rows.iter().position(|row| row.key == key).unwrap_or(0);
        let (row, column) = if back {
            if column > 0 { (row, column - 1) } else { (row.saturating_sub(1), languages.len().saturating_sub(1)) }
        } else if column + 1 < languages.len() {
            (row, column + 1)
        } else {
            (row + 1, 0)
        };
        if let (Some(next), Some(language)) = (rows.get(row), languages.get(column)) {
            let target = Target::Text { key: next.key.clone(), language: language.clone() };
            self.scroll.scroll_to_item(row, gpui::ScrollStrategy::Nearest);
            self.start_edit(target, window, cx);
        }
        true
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        cx.notify();
    }

    /// Ciò che si è scritto entra nel documento.
    pub fn commit_editing(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.editing.take() else { return };
        let Some((input, _)) = &self.cell else { return };
        let text = input.read(cx).value().to_string();
        self.commit(target, text, cx);
    }

    pub fn commit(&mut self, target: Target, text: String, cx: &mut Context<Self>) -> bool {
        match target {
            Target::Text { key, language } => {
                let current = self.doc.get(&key, &language).map(str::to_owned);
                let inherited = Document::inherited(&key, &language);
                let unchanged = current.as_deref() == Some(text.as_str()) || (current.is_none() && (text.is_empty() || inherited == Some(text.as_str())));
                if unchanged {
                    cx.notify();
                    return true;
                }
                self.apply(|doc| doc.set(&key, &language, Some(text)), cx)
            }
            Target::Key(old) => {
                let new = text.trim().to_owned();
                if new.is_empty() || new == old {
                    cx.notify();
                    return true;
                }
                let done = self.apply(|doc| doc.rename(&old, &new), cx);
                if done {
                    self.selected = Some(new);
                }
                done
            }
            Target::NewKey => {
                let key = text.trim().to_owned();
                if key.is_empty() {
                    cx.notify();
                    return true;
                }
                let done = self.apply(|doc| doc.add_key(&key, ""), cx);
                if done {
                    self.selected = Some(key.clone());
                    self.filter = Filter::All;
                    self.reveal(&key);
                    // Subito il testo nella lingua principale.
                    let languages = self.doc.languages();
                    if let Some(language) = languages.iter().find(|code| *code == FALLBACK).or(languages.first()) {
                        self.pending = Some(Target::Text { key: key.clone(), language: language.clone() });
                    }
                }
                done
            }
            Target::NewLanguage => {
                let code = text.trim().to_owned();
                if code.is_empty() {
                    cx.notify();
                    return true;
                }
                let name = language_name(&code);
                self.apply(|doc| doc.add_language(&code, &name), cx)
            }
        }
    }

    /// Porta la chiave in vista.
    pub fn reveal(&mut self, key: &str) {
        if let Some(index) = self.visible(self.rows()).iter().position(|row| row.key == key) {
            self.scroll.scroll_to_item(index, gpui::ScrollStrategy::Center);
        }
    }

    fn search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _)) = &self.search_input {
            // La ricerca cambiata da fuori (Control API) si vede nella casella.
            let input = input.clone();
            if input.read(cx).value().as_ref() != self.search.as_str() {
                let search = self.search.clone();
                input.update(cx, |input, cx| input.set_value(search, window, cx));
            }
            return input;
        }
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_placeholder(tr("Search keys and texts…"), window, cx);
            input
        });
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        self.search_input = Some((input.clone(), subscription));
        input
    }

    /// Apre il punto in cui si usa la chiave: l'asset nell'editor, il codice
    /// nell'editor di testo del sistema (VS Code alla riga, se c'è).
    fn open_reference(reference: &references::Reference, cx: &mut App) {
        match &reference.place {
            Place::Content(path) => {
                let path = path.clone();
                Workspace::global(cx).update(cx, |workspace, cx| {
                    workspace.open_asset_document(path, cx);
                });
            }
            Place::Code(file) => {
                let at = format!("{}:{}", file.display(), reference.line);
                use std::os::windows::process::CommandExt as _;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let opened = std::process::Command::new("cmd")
                    .args(["/C", "code", "-g", at.as_str()])
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn().is_ok_and(|mut child| child.wait().is_ok_and(|status| status.success()));
                if !opened {
                    cx.open_with_system(file);
                }
            }
        }
    }

    // ----- disegno

    fn toolbar(&mut self, rows: &[Row], window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let dirty = self.doc.is_dirty();
        let unused = rows.iter().filter(|row| row.unused).count();
        let missing = rows.iter().filter(|row| row.missing()).count();
        let search = self.search_input(window, cx);
        let chip = |filter: Filter, label: SharedString, count: Option<usize>, cx: &mut Context<Self>| {
            let active = self.filter == filter;
            let label: SharedString = match count {
                Some(count) => format!("{label} ({count})").into(),
                None => label,
            };
            ui::tool_button(SharedString::from(format!("strings-filter-{}", filter.key())), label, active, cx.listener(move |this, _, _, cx| {
                this.filter = filter;
                cx.notify();
            }))
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                ui::tool_button("strings-save", tr("Save"), dirty, cx.listener(|this, _, _, cx| {
                    this.save(cx);
                }))
                .tooltip(ui::tooltip(tr("Save all the languages (Ctrl+S)"))),
            )
            .child(ui::tool_button("strings-revert", tr("Revert"), false, cx.listener(|this, _, _, cx| this.revert(cx))).when(!dirty, |this| this.opacity(0.5)))
            .child(
                ui::tool_button("strings-undo", tr("Undo"), false, cx.listener(|this, _, _, cx| {
                    this.undo(cx);
                }))
                .when(!self.doc.can_undo(), |this| this.opacity(0.5))
                .tooltip(ui::tooltip(tr("Undo (Ctrl+Z)"))),
            )
            .child(
                ui::tool_button("strings-redo", tr("Redo"), false, cx.listener(|this, _, _, cx| {
                    this.redo(cx);
                }))
                .when(!self.doc.can_redo(), |this| this.opacity(0.5))
                .tooltip(ui::tooltip(tr("Redo (Ctrl+Y)"))),
            )
            .child(div().w(px(10.)))
            .child(
                ui::icon_button("strings-add-key", "create", Some(tr("Add Key")), false, cx.listener(|this, _, window, cx| this.start_edit(Target::NewKey, window, cx)))
                    .tooltip(ui::tooltip(tr("A new text for the game, written first in the main language"))),
            )
            .child(
                ui::icon_button("strings-add-language", "language", Some(tr("Add Language")), false, cx.listener(|this, _, window, cx| this.start_edit(Target::NewLanguage, window, cx)))
                    .tooltip(ui::tooltip(tr("A new column: the game offers the language in its settings"))),
            )
            .child(
                ui::icon_button("strings-remove-unused", "trash", Some(SharedString::from(format!("{} ({unused})", tr("Remove Unused")))), false, cx.listener(|this, _, _, cx| {
                    this.remove_unused(cx);
                }))
                .when(unused == 0, |this| this.opacity(0.5))
                .tooltip(ui::tooltip(tr("Remove the keys that no level, interface, script or game code uses (Undo brings them back)"))),
            )
            .child(div().w(px(10.)))
            .child(
                ui::icon_button("strings-export", "export", Some(tr("Export…")), false, cx.listener(|this, _, _, cx| this.export_dialog(cx)))
                    .tooltip(ui::tooltip(tr("A spreadsheet for translators: one row per key, one column per language"))),
            )
            .child(
                ui::icon_button("strings-import", "import", Some(tr("Import…")), false, cx.listener(|this, _, _, cx| this.import_dialog(cx)))
                    .tooltip(ui::tooltip(tr("Read back a translated spreadsheet: new columns become new languages"))),
            )
            .child(div().flex_1())
            .child(div().w(px(220.)).child(Input::new(&search).xsmall().prefix(icons::icon("search", ui::TEXT_DIM, 12.)).cleanable(true)))
            .child(chip(Filter::All, tr("All"), None, cx))
            .child(chip(Filter::Missing, tr("Missing"), Some(missing), cx).tooltip(ui::tooltip(tr("Keys without a text in some language"))))
            .child(chip(Filter::Unused, tr("Unused"), Some(unused), cx).tooltip(ui::tooltip(tr("Keys that nothing in the project uses"))))
            .into_any_element()
    }

    fn header_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut header = div()
            .flex()
            .h(px(ROW))
            .flex_none()
            .items_center()
            .bg(rgb(0x2a2a2a))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(div().w(px(STATUS_WIDTH)).flex_none())
            .child(div().w(px(KEY_WIDTH)).flex_none().px_2().child(tr("Key")));
        for table in self.doc.tables() {
            let name = if table.name.is_empty() { table.language.clone() } else { format!("{} · {}", table.name, table.language) };
            let fallback = self.doc.tables().first().is_some_and(|first| first.language == table.language);
            header = header.child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_l_1()
                    .border_color(rgb(0x333333))
                    .child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .when(fallback, |this| {
                        this.child(
                            div()
                                .id("strings-fallback")
                                .text_color(rgb(ui::ACCENT))
                                .child(tr("main"))
                                .tooltip(ui::tooltip(tr("A text missing in another language is shown in this one"))),
                        )
                    }),
            );
        }
        if self.editing == Some(Target::NewLanguage)
            && let Some((input, _)) = &self.cell
        {
            header = header.child(div().w(px(180.)).flex_none().px_1().child(Input::new(input).xsmall()));
        }
        let _ = cx;
        header.into_any_element()
    }

    fn side(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut side = div()
            .w(px(SIDE_WIDTH))
            .flex_none()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .bg(rgb(ui::PANEL_BG))
            .border_l_1()
            .border_color(rgb(ui::BORDER))
            .text_xs();
        let Some(key) = self.selected.clone() else {
            return side.child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Select a key to see where it is used."))).into_any_element();
        };
        side = side.child(div().text_sm().text_color(rgb(ui::TEXT)).child(key.clone())).child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Used in")));
        let Some(refs) = &self.refs else {
            return side.child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Looking through the project…"))).into_any_element();
        };
        let found = refs.of(&key);
        let standard = builtin().values().any(|table| table.strings.contains_key(&key));
        if found.is_empty() && !standard {
            side = side.child(div().text_color(rgb(ui::WARN)).child(tr(
                "Nothing in the project uses this key. Code that builds key names while the game runs is not seen here.",
            )));
        }
        if standard {
            side = side.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .py(px(3.))
                    .child(icons::icon("ui", ui::TEXT_DIM, 13.))
                    .child(div().flex_1().min_w(px(0.)).text_color(rgb(ui::TEXT_DIM)).child(tr("OxideEngine standard screens (menus, settings, saves)"))),
            );
        }
        let game = refs.game.clone();
        for (index, reference) in found.into_iter().enumerate() {
            let icon = match &reference.place {
                Place::Content(path) if path.ends_with(".oxui") => "ui",
                Place::Content(path) if path.ends_with(".scn.ron") => "scene",
                Place::Content(path) if path.ends_with(".oxfx") => "particles",
                Place::Content(path) if path.ends_with(".oxanim") => "animation",
                Place::Content(_) => "document",
                Place::Code(_) => "compile",
            };
            let label = reference.label(game.as_deref());
            let reference = reference.clone();
            side = side.child(
                div()
                    .id(("strings-reference", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .py(px(3.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::ROW_HOVER)))
                    .child(icons::icon(icon, 0xc8c8c8, 13.))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
                    .tooltip(ui::tooltip(tr("Open it")))
                    .on_click(move |_, _, cx| Self::open_reference(&reference, cx)),
            );
        }
        let _ = cx;
        side.into_any_element()
    }
}

/// Una riga della tabella. Fuori da `Render` perché la disegna la lista
/// virtuale, che non ha l'editor a portata di mano.
fn row_element(index: usize, row: &Row, languages: &[String], view: &RowView, this: WeakEntity<StringsEditor>) -> AnyElement {
    let selected = view.selected.as_deref() == Some(row.key.as_str());
    let editing_key = view.editing == Some(Target::Key(row.key.clone()));
    let mut line = div()
        .id(("strings-row", index))
        .group("strings-row")
        .flex()
        .h(px(ROW))
        .w_full()
        .items_center()
        .text_xs()
        .border_b_1()
        .border_color(rgb(0x2c2c2c))
        .when(selected, |this| this.bg(rgb(0x1f3550)))
        .when(!selected, |this| this.hover(|this| this.bg(rgb(0x2b2b2b))));
    // Stato: manca qualcosa, nessuno la usa.
    let status: AnyElement = if row.missing() {
        div().id(("strings-status", index)).child(icons::icon("warning", ui::WARN, 13.)).tooltip(ui::tooltip(tr("Missing in some language: the game shows the main language, or the key itself"))).into_any_element()
    } else if row.unused {
        div().id(("strings-status", index)).child(icons::icon("info", ui::TEXT_DIM, 13.)).tooltip(ui::tooltip(tr("Nothing in the project uses this key"))).into_any_element()
    } else {
        div().into_any_element()
    };
    line = line.child(div().w(px(STATUS_WIDTH)).flex_none().flex().justify_center().child(status));
    // La chiave.
    let key_cell: AnyElement = if editing_key && let Some(input) = &view.input {
        div().w(px(KEY_WIDTH)).flex_none().px_1().child(Input::new(input).xsmall()).into_any_element()
    } else {
        let (select, rename, remove) = (this.clone(), this.clone(), this.clone());
        let (key, rename_key, remove_key) = (row.key.clone(), row.key.clone(), row.key.clone());
        div()
            .id(("strings-key", index))
            .w(px(KEY_WIDTH))
            .flex_none()
            .h_full()
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(rgb(if row.own { ui::TEXT } else { ui::TEXT_DIM }))
                    .child(row.key.clone()),
            )
            .when(row.own, |this| {
                this.child(
                    div()
                        .id(("strings-rename", index))
                        .invisible()
                        .group_hover("strings-row", |this| this.visible())
                        .child(icons::icon("rename", 0xb0b0b0, 12.))
                        .tooltip(ui::tooltip(tr("Rename the key, here and where it is used (on save)")))
                        .on_click(move |_: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            let _ = rename.update(cx, |this, cx| this.start_edit(Target::Key(rename_key.clone()), window, cx));
                        }),
                )
                .child(
                    div()
                        .id(("strings-remove", index))
                        .invisible()
                        .group_hover("strings-row", |this| this.visible())
                        .child(icons::icon("trash", 0xb0b0b0, 12.))
                        .tooltip(ui::tooltip(tr("Remove the key from every language")))
                        .on_click(move |_: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            let _ = remove.update(cx, |this, cx| this.apply(|doc| doc.remove(std::slice::from_ref(&remove_key)), cx));
                        }),
                )
            })
            .on_click(move |_, _, cx| {
                let _ = select.update(cx, |this, cx| {
                    this.commit_editing(cx);
                    this.selected = Some(key.clone());
                    cx.notify();
                });
            })
            .into_any_element()
    };
    line = line.child(key_cell);
    for (column, (cell, language)) in row.cells.iter().zip(languages).enumerate() {
        let target = Target::Text { key: row.key.clone(), language: language.clone() };
        let editing = view.editing.as_ref() == Some(&target);
        let base = div().flex_1().min_w(px(140.)).h_full().border_l_1().border_color(rgb(0x2c2c2c));
        if editing && let Some(input) = &view.input {
            line = line.child(base.px_1().flex().items_center().child(Input::new(input).xsmall()));
            continue;
        }
        let (text, color, tip): (SharedString, u32, Option<SharedString>) = match cell {
            Cell::Own(text) if text.is_empty() => (tr("(empty)"), 0x6a6a6a, None),
            Cell::Own(text) => (text.clone().into(), ui::TEXT, None),
            Cell::Inherited(text) => (text.clone().into(), 0x7d8a99, Some(tr("The OxideEngine text: write here to change it in this game"))),
            Cell::Missing(Some(shown)) => (trf("Missing · shows \"{text}\"", &[("text", shown)]).into(), ui::WARN, None),
            Cell::Missing(None) => (tr("Missing"), ui::WARN, None),
        };
        let (edit, clear) = (this.clone(), this.clone());
        let (edit_target, clear_key, clear_language) = (target.clone(), row.key.clone(), language.clone());
        let own = matches!(cell, Cell::Own(_));
        let cell_id = index * 64 + column;
        line = line.child(
            base.id(("strings-cell", cell_id))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .cursor_text()
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().text_color(rgb(color)).child(text))
                .when(own, |this| {
                    this.child(
                        div()
                            .id(("strings-clear", cell_id))
                            .invisible()
                            .group_hover("strings-row", |this| this.visible())
                            .child(icons::icon("reset", 0xa0a0a0, 11.))
                            .tooltip(ui::tooltip(tr("Remove this translation")))
                            .on_click(move |_: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                let _ = clear.update(cx, |this, cx| this.apply(|doc| doc.set(&clear_key, &clear_language, None), cx));
                            }),
                    )
                })
                .when_some(tip, |this, tip| this.tooltip(ui::tooltip(tip)))
                .on_click(move |_, window, cx| {
                    let _ = edit.update(cx, |this, cx| this.start_edit(edit_target.clone(), window, cx));
                }),
        );
    }
    line.into_any_element()
}

/// Ciò che serve alla lista per disegnare le righe.
struct RowView {
    selected: Option<String>,
    editing: Option<Target>,
    input: Option<Entity<InputState>>,
}

impl Focusable for StringsEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for StringsEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all = self.rows();
        let languages = self.doc.languages();
        let toolbar = self.toolbar(&all, window, cx);
        let header = self.header_row(cx);
        let total = all.len();
        let missing = all.iter().filter(|row| row.missing()).count();
        let unused = all.iter().filter(|row| row.unused).count();
        let rows = Rc::new(self.visible(all));
        let view = Rc::new(RowView { selected: self.selected.clone(), editing: self.editing.clone(), input: self.cell.as_ref().map(|(input, _)| input.clone()) });
        let this = cx.entity().downgrade();
        let count = rows.len();
        let list = {
            let (rows, languages, view) = (rows.clone(), Rc::new(languages.clone()), view.clone());
            uniform_list("strings-rows", count, move |range, _, _| {
                range.map(|index| row_element(index, &rows[index], &languages, &view, this.clone())).collect::<Vec<_>>()
            })
            .flex_1()
            .track_scroll(&self.scroll)
        };
        let new_key = (self.editing == Some(Target::NewKey)).then(|| self.cell.as_ref().map(|(input, _)| input.clone())).flatten().map(|input| {
            div()
                .flex()
                .h(px(ROW + 4.))
                .items_center()
                .gap_2()
                .px_2()
                .bg(rgb(0x1f3550))
                .text_xs()
                .child(tr("New key"))
                .child(div().w(px(KEY_WIDTH)).child(Input::new(&input).xsmall()))
                .child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("Enter to add, Esc to cancel")))
        });
        let empty = (count == 0).then(|| {
            let text = if self.doc.tables().is_empty() {
                tr("No language yet: Add Language to start.")
            } else if total == 0 {
                tr("No keys yet: Add Key, or write \"@key\" in an interface or level.")
            } else {
                tr("Nothing matches the filter.")
            };
            div().p_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text)
        });
        let status = {
            let mut parts = vec![
                trf("{count} keys", &[("count", &total)]),
                trf("{count} languages", &[("count", &languages.len())]),
            ];
            if missing > 0 {
                parts.push(trf("{count} missing", &[("count", &missing)]));
            }
            if unused > 0 {
                parts.push(trf("{count} unused", &[("count", &unused)]));
            }
            if !self.doc.renames().is_empty() {
                parts.push(trf("{count} renamed keys: their uses are updated on save", &[("count", &self.doc.renames().len())]));
            }
            if self.scanning && self.refs.is_none() {
                parts.push(tr("looking through the project…").to_string());
            }
            parts.join(" · ")
        };
        let errors = self.doc.errors.clone();
        div()
            .key_context("StringsEditor")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| {
                this.undo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| {
                this.redo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                "escape" if this.editing.is_some() => {
                    this.cancel_edit(cx);
                    cx.stop_propagation();
                }
                _ => {}
            }))
            // Tab nella casella: la casella lo manda su come azione (e la
            // radice sposterebbe il focus altrove).
            .on_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if !this.tab_move(false, window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                if !this.tab_move(true, window, cx) {
                    cx.propagate();
                }
            }))
            .child(toolbar)
            .children(errors.into_iter().map(|error| div().px_2().py_1().text_xs().text_color(rgb(ui::ERROR)).child(trf("Not read: {error}", &[("error", &error)]))))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(header).children(new_key).children(empty).child(list))
                    .child(self.side(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(24.))
                    .bg(rgb(ui::HEADER_BG))
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(status)
                    .children(self.message.clone().map(|message| div().text_color(rgb(ui::ERROR)).child(message))),
            )
    }
}
