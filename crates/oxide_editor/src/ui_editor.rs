//! Lo stato del UI Editor: un documento `.oxui` aperto, la selezione,
//! l'anteprima nel gioco e l'annulla.
//!
//! Ogni modifica (pannelli o control API `ui.*`):
//! 1. cambia il documento in memoria (con annulla e ripeti);
//! 2. diventa la bozza del documento (● nella scheda, conferma alla
//!    chiusura, come gli altri editor di asset); Save la scrive nel Content,
//!    il watcher la reimporta e il gioco ricarica le radici che la usano;
//!    Revert torna al file;
//! 3. lo manda subito all'anteprima del gioco (`oxide.ui.preview` col
//!    documento), senza aspettare il reimport.
//!
//! L'anteprima vive in una radice UI del gioco sopra tutto (vedi
//! `oxide_ui::preview`); in modalità selezione un click sull'anteprima
//! sceglie il widget, che l'editor legge con `oxide.ui.poll`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Global};
use oxide_protocol::ui::{UiDocument, UiPreview, UiPreviewPoll, Widget, WidgetKind, format_widget_path, methods, parse_widget_path};
use serde_json::{Value, json};

use crate::project::ProjectState;
use crate::session::Session;

/// Quanti stati tiene l'annulla.
const UNDO_LIMIT: usize = 100;
/// Ogni quanto si chiede al gioco il widget cliccato nell'anteprima.
const POLL: Duration = Duration::from_millis(250);

/// Risoluzioni simulate proposte dall'anteprima (`None`: la finestra).
pub const RESOLUTIONS: &[(Option<[u32; 2]>, &str)] = &[
    (None, "Window"),
    (Some([1280, 720]), "1280×720"),
    (Some([1920, 1080]), "1920×1080"),
    (Some([2560, 1440]), "2560×1440"),
    (Some([3840, 2160]), "3840×2160"),
    (Some([2560, 1080]), "2560×1080 (21:9)"),
    (Some([1280, 800]), "1280×800 (16:10)"),
    (Some([1080, 1920]), "1080×1920 (portrait)"),
];

pub struct UiEditorState {
    /// Percorso nel Content.
    pub path: String,
    pub file: PathBuf,
    pub document: UiDocument,
    /// Il file non si legge (sintassi): si mostra l'errore e non si modifica.
    pub load_error: Option<String>,
    /// Ultimo errore di una modifica o del gioco.
    pub error: Option<String>,
    pub selected: Vec<usize>,
    /// Lingua dell'anteprima; `None`: quella del gioco.
    pub language: Option<String>,
    /// Lingue che il gioco conosce.
    pub languages: Vec<String>,
    pub resolution: Option<[u32; 2]>,
    /// I click sull'anteprima selezionano i widget.
    pub select_mode: bool,
    /// L'anteprima è sullo schermo.
    pub previewing: bool,
    polling: bool,
    undo: Vec<UiDocument>,
    redo: Vec<UiDocument>,
    /// Cresce a ogni modifica (i pannelli rifanno i campi).
    pub revision: u64,
}

#[derive(Default)]
struct UiEditors(HashMap<String, Entity<UiEditorState>>);

impl Global for UiEditors {}

impl UiEditorState {
    /// Lo stato del documento (creato al primo uso).
    pub fn open(path: &str, cx: &mut App) -> Entity<UiEditorState> {
        if let Some(existing) = cx.try_global::<UiEditors>().and_then(|editors| editors.0.get(path).cloned()) {
            return existing;
        }
        let file = ProjectState::global(cx)
            .read(cx)
            .current
            .as_ref()
            .map(|open| open.content_dir().join(path))
            .unwrap_or_else(|| PathBuf::from(path));
        let (document, load_error) = match std::fs::read_to_string(&file) {
            Ok(text) => match UiDocument::from_ron(&text) {
                Ok(document) => (document, None),
                Err(err) => (UiDocument::default(), Some(err)),
            },
            Err(err) => (UiDocument::default(), Some(err.to_string())),
        };
        let state = cx.new(|_| UiEditorState {
            path: path.to_owned(),
            file,
            document,
            load_error,
            error: None,
            selected: Vec::new(),
            language: None,
            languages: Vec::new(),
            resolution: None,
            select_mode: false,
            previewing: false,
            polling: false,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
        });
        cx.default_global::<UiEditors>().0.insert(path.to_owned(), state.clone());
        state
    }

    /// Lo stato di un documento già aperto.
    pub fn get(path: &str, cx: &App) -> Option<Entity<UiEditorState>> {
        cx.try_global::<UiEditors>().and_then(|editors| editors.0.get(path).cloned())
    }

    /// Il documento non serve più (documento chiuso): l'anteprima si toglie.
    pub fn close(path: &str, cx: &mut App) {
        let removed = cx.try_global::<UiEditors>().is_some() && cx.global_mut::<UiEditors>().0.remove(path).is_some();
        if removed {
            send(json!({ "path": null }), cx);
        }
    }

    pub fn selected_widget(&self) -> Option<&Widget> {
        self.document.widget(&self.selected)
    }

    pub fn select(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        if self.document.widget(&path).is_none() || self.selected == path {
            return;
        }
        self.selected = path;
        self.revision += 1;
        self.push_preview(cx);
        cx.notify();
    }

    /// Una modifica del documento. `change` restituisce, se serve, il widget
    /// da selezionare dopo (per esempio quello appena aggiunto).
    pub fn edit(
        &mut self,
        change: impl FnOnce(&mut UiDocument) -> Result<Option<Vec<usize>>, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(err) = &self.load_error {
            return Err(format!("the file does not parse, fix it first: {err}"));
        }
        let before = self.document.clone();
        match change(&mut self.document) {
            Ok(select) => {
                if self.document == before {
                    return Ok(());
                }
                self.undo.push(before);
                if self.undo.len() > UNDO_LIMIT {
                    self.undo.remove(0);
                }
                self.redo.clear();
                if let Some(path) = select {
                    self.selected = path;
                }
                self.after_change(cx)
            }
            Err(err) => {
                self.document = before;
                self.error = Some(err.clone());
                cx.notify();
                Err(err)
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let previous = self.undo.pop().ok_or("nothing to undo")?;
        self.redo.push(std::mem::replace(&mut self.document, previous));
        self.after_change(cx)
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let next = self.redo.pop().ok_or("nothing to redo")?;
        self.undo.push(std::mem::replace(&mut self.document, next));
        self.after_change(cx)
    }

    fn after_change(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.document.widget(&self.selected).is_none() {
            self.selected.clear();
        }
        self.revision += 1;
        self.error = None;
        let mut text = self.document.to_ron();
        text.push('\n');
        crate::panels::asset_document::set_draft(&self.path, text);
        self.push_preview(cx);
        refresh_tabs(cx);
        cx.notify();
        Ok(())
    }

    /// `true` con modifiche non salvate.
    pub fn is_dirty(&self) -> bool {
        crate::panels::asset_document::is_dirty(&self.path)
    }

    /// Scrive la bozza nel Content (il gioco la ricarica a caldo).
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        crate::panels::asset_document::save_draft(&self.path, cx).map_err(|err| err.to_string())?;
        refresh_tabs(cx);
        cx.notify();
        Ok(())
    }

    /// Butta la bozza e rilegge il file.
    pub fn revert(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        crate::panels::asset_document::discard_draft(&self.path);
        let text = std::fs::read_to_string(&self.file).map_err(|err| err.to_string())?;
        match UiDocument::from_ron(&text) {
            Ok(document) => {
                self.document = document;
                self.load_error = None;
            }
            Err(err) => self.load_error = Some(err),
        }
        self.undo.clear();
        self.redo.clear();
        if self.document.widget(&self.selected).is_none() {
            self.selected.clear();
        }
        self.revision += 1;
        self.push_preview(cx);
        refresh_tabs(cx);
        cx.notify();
        Ok(())
    }

    pub fn set_language(&mut self, language: Option<String>, cx: &mut Context<Self>) {
        self.language = language;
        self.push_preview(cx);
        cx.notify();
    }

    pub fn set_resolution(&mut self, resolution: Option<[u32; 2]>, cx: &mut Context<Self>) {
        self.resolution = resolution;
        self.push_preview(cx);
        cx.notify();
    }

    pub fn set_select_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.select_mode = on;
        self.push_preview(cx);
        cx.notify();
    }

    /// L'anteprima compare o sparisce (pannello Preview visibile o no).
    pub fn set_previewing(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.previewing == on {
            return;
        }
        self.previewing = on;
        if on {
            self.push_preview(cx);
            self.refresh_languages(cx);
            self.start_polling(cx);
        } else {
            send(json!({ "path": null }), cx);
        }
    }

    /// I parametri dell'anteprima.
    pub fn preview_request(&self) -> UiPreview {
        UiPreview {
            path: Some(self.path.clone()),
            document: self.load_error.is_none().then(|| self.document.clone()),
            language: self.language.clone(),
            resolution: self.resolution,
            selected: Some(format_widget_path(&self.selected)),
            solo: Some(true),
            select_mode: Some(self.select_mode),
        }
    }

    pub fn push_preview(&self, cx: &mut App) {
        if self.previewing {
            send(serde_json::to_value(self.preview_request()).unwrap_or(Value::Null), cx);
        }
    }

    fn refresh_languages(&self, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(methods::UI_LANGUAGE, None) }).await;
            let languages: Vec<String> = result
                .ok()
                .and_then(|value| value.get("languages").cloned())
                .and_then(|list| list.as_array().cloned())
                .map(|list| list.iter().filter_map(|l| l.get("code").and_then(Value::as_str).map(str::to_owned)).collect())
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.languages = languages;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Finché l'anteprima è visibile: il widget cliccato nel gioco diventa
    /// la selezione, e gli errori del gioco compaiono nel pannello.
    fn start_polling(&mut self, cx: &mut Context<Self>) {
        if self.polling {
            return;
        }
        self.polling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Ok(Some(client)) = this.update(cx, |this, cx| {
                    if !this.previewing {
                        this.polling = false;
                        return None;
                    }
                    Session::global(cx).read(cx).client()
                }) else {
                    return;
                };
                let result = cx.background_executor().spawn(async move { client.call(methods::UI_POLL, None) }).await;
                let Ok(poll) = result.and_then(|value| Ok(serde_json::from_value::<UiPreviewPoll>(value)?)) else { continue };
                let keep = this
                    .update(cx, |this, cx| {
                        if let Some(path) = poll.picked.as_deref().and_then(parse_widget_path) {
                            this.selected = path;
                            this.revision += 1;
                            cx.notify();
                        }
                        // Il gioco è ripartito o l'anteprima si è persa: la si rimette.
                        if !poll.active && this.previewing {
                            this.push_preview(cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
            }
        })
        .detach();
    }

    /// Un widget nuovo del tipo indicato: dentro il selezionato se è un
    /// contenitore, altrimenti dopo di lui.
    pub fn add_widget(&mut self, kind: WidgetKind, cx: &mut Context<Self>) -> Result<(), String> {
        let selected = self.selected.clone();
        self.edit(
            move |doc| {
                let container = doc.widget(&selected).is_some_and(|w| {
                    matches!(w.kind, WidgetKind::Panel | WidgetKind::List { .. } | WidgetKind::Tabs { .. } | WidgetKind::Window { .. })
                });
                let (parent, index) = if container || selected.is_empty() {
                    (selected.clone(), None)
                } else {
                    let (last, parent) = selected.split_last().expect("not the root");
                    (parent.to_vec(), Some(last + 1))
                };
                doc.insert(&parent, index, Widget::new(kind)).map(Some)
            },
            cx,
        )
    }

    pub fn remove_selected(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let selected = self.selected.clone();
        self.edit(
            move |doc| {
                doc.remove(&selected)?;
                let mut parent = selected.clone();
                parent.pop();
                Ok(Some(parent))
            },
            cx,
        )
    }

    pub fn move_selected(&mut self, delta: isize, cx: &mut Context<Self>) -> Result<(), String> {
        let selected = self.selected.clone();
        self.edit(move |doc| doc.move_by(&selected, delta).map(Some), cx)
    }

    /// L'albero per la control API.
    pub fn tree_json(&self) -> Value {
        let widgets: Vec<Value> = self
            .document
            .flatten()
            .into_iter()
            .map(|(path, widget)| {
                json!({
                    "path": format_widget_path(&path),
                    "depth": path.len(),
                    "id": widget.id,
                    "kind": widget.kind.class(),
                    "class": widget.class,
                    "children": widget.children.len(),
                })
            })
            .collect();
        json!({
            "path": self.path,
            "file": self.file,
            "selected": format_widget_path(&self.selected),
            "load_error": self.load_error,
            "error": self.error,
            "language": self.language,
            "resolution": self.resolution,
            "select_mode": self.select_mode,
            "previewing": self.previewing,
            "can_undo": self.can_undo(),
            "can_redo": self.can_redo(),
            "dirty": self.is_dirty(),
            "widgets": widgets,
        })
    }
}

/// L'ultima richiesta di anteprima non ancora mandata, e se un invio è in
/// corso: le richieste partono una alla volta e vale sempre l'ultima (due
/// chiamate in parallelo potrebbero arrivare al gioco in ordine inverso).
static PENDING: std::sync::Mutex<(Option<Value>, bool)> = std::sync::Mutex::new((None, false));

/// La barra dei documenti mostra il ● delle modifiche non salvate.
fn refresh_tabs(cx: &mut App) {
    if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
        workspace.update(cx, |_, cx| cx.notify());
    }
}

/// Manda `oxide.ui.preview` al gioco, in background.
fn send(params: Value, cx: &mut App) {
    let Some(client) = Session::global(cx).read(cx).client() else { return };
    {
        let mut pending = PENDING.lock().unwrap();
        pending.0 = Some(params);
        if pending.1 {
            return;
        }
        pending.1 = true;
    }
    cx.background_executor()
        .spawn(async move {
            loop {
                let next = {
                    let mut pending = PENDING.lock().unwrap();
                    let next = pending.0.take();
                    if next.is_none() {
                        pending.1 = false;
                    }
                    next
                };
                let Some(params) = next else { return };
                if let Err(err) = client.call(methods::UI_PREVIEW, Some(params)) {
                    eprintln!("oxide.ui.preview: {err:#}");
                }
            }
        })
        .detach();
}

/// Un documento nuovo, minimo: una schermata centrata con un titolo e un bottone.
pub fn new_document() -> UiDocument {
    UiDocument::from_ron(
        r#"(
    root: (
        id: "screen",
        class: ["screen"],
        children: [(
            id: "card",
            class: ["card"],
            children: [
                (id: "title", kind: Text(text: "Title"), class: ["title"]),
                (id: "button", kind: Button(text: "Button"), class: ["menu_button"], focus: true),
            ],
        )],
    ),
)"#,
    )
    .expect("valid document")
}
