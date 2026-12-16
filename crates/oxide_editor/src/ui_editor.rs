//! The state of the UI Editor: an open `.oxui` document, the selection,
//! the preview in the game and undo.
//!
//! Every change (panels or `ui.*` control API):
//! 1. changes the document in memory (with undo and redo);
//! 2. becomes the draft of the document (● in the tab, confirmation on
//!    close, like the other asset editors); Save writes it to the Content,
//!    the watcher reimports it and the game reloads the roots that use it;
//!    Revert goes back to the file;
//! 3. sends it right away to the game preview (`oxide.ui.preview` with the
//!    document), without waiting for the reimport.
//!
//! The preview lives in a game UI root above everything (see
//! `oxide_ui::preview`); in selection mode a click on the preview
//! picks the widget, which the editor reads with `oxide.ui.poll`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, Global};
use oxide_protocol::ui::{UiDocument, UiPreview, UiPreviewPoll, Widget, WidgetKind, format_widget_path, methods, parse_widget_path};
use serde_json::{Value, json};

use crate::project::ProjectState;
use crate::session::Session;

/// How many states undo keeps.
const UNDO_LIMIT: usize = 100;
/// How often the game is asked for the widget clicked in the preview.
const POLL: Duration = Duration::from_millis(250);

/// Simulated resolutions offered by the preview (`None`: the window).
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
    /// Path in the Content.
    pub path: String,
    pub file: PathBuf,
    pub document: UiDocument,
    /// The file cannot be read (syntax): the error is shown and nothing is edited.
    pub load_error: Option<String>,
    /// Last error of a change or of the game.
    pub error: Option<String>,
    pub selected: Vec<usize>,
    /// Language of the preview; `None`: the game's.
    pub language: Option<String>,
    /// Languages the game knows.
    pub languages: Vec<String>,
    pub resolution: Option<[u32; 2]>,
    /// Clicks on the preview select the widgets.
    pub select_mode: bool,
    /// The preview is on screen.
    pub previewing: bool,
    polling: bool,
    undo: Vec<UiDocument>,
    redo: Vec<UiDocument>,
    /// Grows with every change (the panels redo the fields).
    pub revision: u64,
}

#[derive(Default)]
struct UiEditors(HashMap<String, Entity<UiEditorState>>);

impl Global for UiEditors {}

impl UiEditorState {
    /// The state of the document (created on first use).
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

    /// The state of an already open document.
    pub fn get(path: &str, cx: &App) -> Option<Entity<UiEditorState>> {
        cx.try_global::<UiEditors>().and_then(|editors| editors.0.get(path).cloned())
    }

    /// The document is no longer needed (document closed): the preview is removed.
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

    /// A change of the document. `change` returns, if needed, the widget
    /// to select afterwards (for example the one just added).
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

    /// `true` with unsaved changes.
    pub fn is_dirty(&self) -> bool {
        crate::panels::asset_document::is_dirty(&self.path)
    }

    /// Writes the draft to the Content (the game reloads it hot).
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        crate::panels::asset_document::save_draft(&self.path, cx).map_err(|err| err.to_string())?;
        refresh_tabs(cx);
        cx.notify();
        Ok(())
    }

    /// Throws away the draft and rereads the file.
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

    /// The preview appears or disappears (Preview panel visible or not).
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

    /// The parameters of the preview.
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

    /// While the preview is visible: the widget clicked in the game becomes
    /// the selection, and the game errors appear in the panel.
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
                        // The game restarted or the preview was lost: it is put back.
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

    /// A new widget of the given type: inside the selected one if it is a
    /// container, otherwise after it.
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

    /// The tree for the control API.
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

/// The last preview request not yet sent, and whether a send is in
/// progress: requests go one at a time and the last one always wins (two
/// parallel calls could reach the game in reverse order).
static PENDING: std::sync::Mutex<(Option<Value>, bool)> = std::sync::Mutex::new((None, false));

/// The documents bar shows the ● of unsaved changes.
fn refresh_tabs(cx: &mut App) {
    if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
        workspace.update(cx, |_, cx| cx.notify());
    }
}

/// Sends `oxide.ui.preview` to the game, in the background.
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

/// A new, minimal document: a centered screen with a title and a button.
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
