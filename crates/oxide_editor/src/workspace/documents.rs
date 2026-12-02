//! I documenti, come in Unreal: la barra in alto nella finestra principale
//! ha una scheda per la scena (il level editor, con il dock di sempre) e una
//! per ogni documento aperto:
//!
//! - gli editor di asset, aperti con il doppio click nel Content Browser:
//!   ognuno ha il suo dock (Preview, Details), con il layout ricordato per
//!   tipo di asset;
//! - gli strumenti "nomadi" (Output Log, Content Browser, Audio Mixer…)
//!   portati nella barra trascinando la loro scheda: diventano un documento
//!   a sé, e chiudendolo tornano nel dock della scena.
//!
//! Le schede si riordinano trascinandole, si chiudono, si staccano in una
//! finestra propria (⧉) e si riagganciano (dalla testata della finestra).
//! Il viewport del gioco resta nel documento della scena: passando a un
//! altro documento la finestra del gioco si nasconde.

use super::{WindowContent, WindowEntry, Workspace, clear_area, new_area};
use crate::i18n::tr;
use crate::panels::{PanelKind, Panels, asset_document};
use crate::project::{self, ProjectState};
use crate::session::Session;
use gpui::{App, Bounds, Context, Entity, SharedString, Subscription, WindowId, point, px, size};
use gpui_component::dock::{DockArea, DockEvent, DockLayout};
use oxide_project::AssetKind;

pub type DocumentId = u64;

#[derive(Debug, Clone, PartialEq)]
pub enum DocumentKind {
    /// Un asset del Content (percorso relativo), con il suo tipo.
    Asset(String, AssetKind),
    /// Uno strumento staccato dal dock della scena.
    Tool(PanelKind),
}

pub struct Document {
    pub id: DocumentId,
    pub kind: DocumentKind,
    pub area: Entity<DockArea>,
    /// La finestra propria, se è staccato; `None`: nella barra della principale.
    pub window: Option<WindowId>,
    _subscription: Subscription,
}

impl Document {
    pub fn title(&self) -> SharedString {
        match &self.kind {
            DocumentKind::Asset(path, _) => project::file_name(path).to_owned().into(),
            DocumentKind::Tool(kind) => tr(kind.title()),
        }
    }

    /// Nome per la control API.
    pub fn key(&self) -> String {
        match &self.kind {
            DocumentKind::Asset(path, _) => path.clone(),
            DocumentKind::Tool(kind) => kind.name().to_owned(),
        }
    }
}

impl Workspace {
    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    /// Il documento attivo della finestra principale; `None`: la scena.
    pub fn active_document(&self) -> Option<DocumentId> {
        self.active_document
    }

    pub fn document(&self, id: DocumentId) -> Option<&Document> {
        self.documents.iter().find(|doc| doc.id == id)
    }

    /// Il dock da mostrare nella finestra principale: quello del documento
    /// attivo, se è lì.
    pub fn main_document_area(&self) -> Option<Entity<DockArea>> {
        let id = self.active_document?;
        self.document(id).filter(|doc| doc.window.is_none()).map(|doc| doc.area.clone())
    }

    /// Porta davanti un documento (`None`: la scena). Un documento staccato
    /// porta davanti la sua finestra.
    pub fn focus_document(&mut self, id: Option<DocumentId>, cx: &mut Context<Self>) {
        let target = id.and_then(|id| self.document(id)).map(|doc| (doc.id, doc.window));
        match target {
            Some((_, Some(window))) => {
                if let Some(entry) = self.entry(window).cloned() {
                    let _ = entry.handle.update(cx, |_, window, _| window.activate_window());
                }
                return;
            }
            Some((id, None)) => self.active_document = Some(id),
            None => self.active_document = None,
        }
        // Il gioco resta nel documento della scena: altrove si nasconde. Al
        // ritorno il viewport si ridisegna e lo rimette al suo posto.
        if self.active_document.is_some()
            && self.locate(PanelKind::Viewport, cx).is_some_and(|entry| entry.main)
        {
            Session::global(cx).read(cx).viewport.hide();
        }
        if let Some(main) = self.main_entry().cloned() {
            let _ = main.handle.update(cx, |_, window, _| window.refresh());
        }
        cx.notify();
    }

    /// Apre (o porta davanti) il documento di un asset del Content.
    pub fn open_asset_document(&mut self, path: String, cx: &mut Context<Self>) -> Option<DocumentId> {
        if let Some(doc) = self.documents.iter().find(|doc| matches!(&doc.kind, DocumentKind::Asset(open, _) if *open == path)) {
            let id = doc.id;
            self.focus_document(Some(id), cx);
            return Some(id);
        }
        let kind = ProjectState::global(cx).read(cx).current.as_ref()?.record(&path)?.kind;
        let id = self.add_document(DocumentKind::Asset(path, kind), cx)?;
        self.focus_document(Some(id), cx);
        Some(id)
    }

    /// Stacca uno strumento dal dock (dovunque sia) e ne fa un documento.
    pub fn open_tool_document(&mut self, kind: PanelKind, cx: &mut Context<Self>) -> Option<DocumentId> {
        if kind == PanelKind::Viewport {
            return None;
        }
        if let Some(doc) = self.documents.iter().find(|doc| doc.kind == DocumentKind::Tool(kind)) {
            let id = doc.id;
            self.focus_document(Some(id), cx);
            return Some(id);
        }
        self.remove_panel_everywhere(kind, cx);
        let id = self.add_document(DocumentKind::Tool(kind), cx)?;
        self.focus_document(Some(id), cx);
        Some(id)
    }

    /// Toglie il pannello dal dock in cui si trova (finestre e documenti).
    fn remove_panel_everywhere(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        if let Some(entry) = self.locate(kind, cx) {
            let _ = entry.handle.update(cx, |_, window, cx| {
                entry.area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
            });
        }
    }

    /// Crea il dock del documento nella finestra principale.
    fn add_document(&mut self, kind: DocumentKind, cx: &mut Context<Self>) -> Option<DocumentId> {
        let main = self.main_entry().cloned()?;
        let id = self.next_document;
        self.next_document += 1;
        let area = main.handle.update(cx, |_, window, cx| {
            let area = new_area(format!("document-{id}"), window, cx);
            fill(&area, &kind, window, cx);
            area
        });
        let area = area.ok()?;
        let subscription = self.watch(id, &area, cx);
        self.documents.push(Document { id, kind, area, window: None, _subscription: subscription });
        Some(id)
    }

    /// Un documento di uno strumento rimasto senza pannelli (scheda chiusa
    /// dall'utente) si chiude.
    fn watch(&mut self, id: DocumentId, area: &Entity<DockArea>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(area, move |this, area, event: &DockEvent, cx| {
            if matches!(event, DockEvent::LayoutChanged)
                && super::area_panels(&area.read(cx)).is_empty()
                && this.document(id).is_some_and(|doc| matches!(doc.kind, DocumentKind::Tool(_)))
            {
                let workspace = cx.entity();
                cx.defer(move |cx| workspace.update(cx, |this, cx| this.close_document(id, cx)));
            }
        })
    }

    /// Chiude un documento. Gli editor di asset sono in sola lettura (le
    /// impostazioni d'import si salvano subito), quindi non c'è nulla da
    /// confermare; uno strumento torna nel dock della scena.
    pub fn close_document(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(index) = self.documents.iter().position(|doc| doc.id == id) else { return };
        let doc = self.documents.remove(index);
        let host = doc.window.and_then(|window| self.entry(window).cloned()).or_else(|| self.main_entry().cloned());
        match &doc.kind {
            DocumentKind::Asset(path, kind) => {
                asset_document::remember_layout(&doc.area, *kind, cx);
                if *kind == oxide_project::AssetKind::Ui {
                    crate::ui_editor::UiEditorState::close(path, cx);
                }
            }
            DocumentKind::Tool(kind) => {
                if let Some(host) = &host {
                    let _ = host.handle.update(cx, |_, window, cx| clear_area(&doc.area, window, cx));
                }
                let kind = *kind;
                self.show_panel(kind, cx);
            }
        }
        if let Some(window) = doc.window
            && let Some(entry) = self.entry(window).cloned()
            && self.retire(&entry, cx)
        {
            let _ = entry.handle.update(cx, |_, window, _| window.remove_window());
        }
        if self.active_document == Some(id) {
            // Come in Unreal: si passa al documento accanto, o alla scena.
            let next = self.documents.iter().filter(|doc| doc.window.is_none()).nth(index.saturating_sub(1)).map(|doc| doc.id);
            self.focus_document(next, cx);
        }
        cx.notify();
    }

    /// Sposta una scheda della barra davanti a `before` (`None`: in fondo).
    pub fn move_document(&mut self, id: DocumentId, before: Option<DocumentId>, cx: &mut Context<Self>) {
        let Some(from) = self.documents.iter().position(|doc| doc.id == id) else { return };
        if before == Some(id) {
            return;
        }
        let doc = self.documents.remove(from);
        let to = before.and_then(|before| self.documents.iter().position(|doc| doc.id == before)).unwrap_or(self.documents.len());
        self.documents.insert(to, doc);
        cx.notify();
    }

    /// Stacca un documento in una finestra propria.
    pub fn detach_document(this: &Entity<Self>, id: DocumentId, cx: &mut App) {
        let Some((kind, area, main)) = this.read(cx).document(id).filter(|doc| doc.window.is_none()).and_then(|doc| {
            Some((doc.kind.clone(), doc.area.clone(), this.read(cx).main_entry().cloned()?))
        }) else {
            return;
        };
        // Il dock nuovo nasce nella finestra nuova: si salva quello di adesso.
        let _ = main.handle.update(cx, |_, window, cx| match &kind {
            DocumentKind::Asset(_, asset) => asset_document::remember_layout(&area, *asset, cx),
            DocumentKind::Tool(_) => clear_area(&area, window, cx),
        });
        let origin = main.bounds.map(|bounds| bounds.origin + point(px(80.), px(80.))).unwrap_or(point(px(160.), px(160.)));
        let bounds = Bounds::new(origin, size(px(1100.), px(720.)));
        let Some(entry) = Self::open_window(this, false, Some(bounds), WindowContent::Document(kind), cx) else {
            return;
        };
        this.update(cx, |this, cx| {
            if let Some(window) = this.windows.iter_mut().find(|window| window.id == entry.id) {
                window.document = Some(id);
            }
            let subscription = this.watch(id, &entry.area, cx);
            if let Some(doc) = this.documents.iter_mut().find(|doc| doc.id == id) {
                doc.area = entry.area.clone();
                doc.window = Some(entry.id);
                doc._subscription = subscription;
            }
            if this.active_document == Some(id) {
                this.focus_document(None, cx);
            }
            cx.notify();
        });
    }

    /// Rimette nella barra della finestra principale un documento staccato.
    pub fn attach_document(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some((kind, window)) = self.document(id).and_then(|doc| Some((doc.kind.clone(), doc.window?))) else {
            return;
        };
        let Some(entry) = self.entry(window).cloned() else { return };
        let Some(main) = self.main_entry().cloned() else { return };
        let old = entry.area.clone();
        let _ = entry.handle.update(cx, |_, window, cx| match &kind {
            DocumentKind::Asset(_, asset) => asset_document::remember_layout(&old, *asset, cx),
            DocumentKind::Tool(_) => clear_area(&old, window, cx),
        });
        let Ok(area) = main.handle.update(cx, |_, window, cx| {
            let area = new_area(format!("document-{id}"), window, cx);
            fill(&area, &kind, window, cx);
            area
        }) else {
            return;
        };
        let subscription = self.watch(id, &area, cx);
        if let Some(doc) = self.documents.iter_mut().find(|doc| doc.id == id) {
            doc.area = area;
            doc.window = None;
            doc._subscription = subscription;
        }
        if self.retire(&entry, cx) {
            let _ = entry.handle.update(cx, |_, window, _| window.remove_window());
        }
        self.focus_document(Some(id), cx);
        let _ = main.handle.update(cx, |_, window, _| window.activate_window());
    }

    /// Il documento che contiene il pannello, se c'è.
    pub(super) fn document_with_panel(&self, kind: PanelKind, cx: &App) -> Option<DocumentId> {
        let id = Panels::id(kind, cx);
        self.documents.iter().find(|doc| doc.area.read(cx).panel(id).is_some()).map(|doc| doc.id)
    }

    /// Il documento ospitato da una finestra staccata.
    pub fn document_of_window(&self, window: WindowId) -> Option<DocumentId> {
        self.entry(window).and_then(|entry: &WindowEntry| entry.document)
    }
}

/// Riempie il dock di un documento appena creato.
pub(super) fn fill(area: &Entity<DockArea>, kind: &DocumentKind, window: &mut gpui::Window, cx: &mut App) {
    match kind {
        DocumentKind::Asset(path, asset) => asset_document::fill_area(area, path, *asset, window, cx),
        DocumentKind::Tool(panel) => {
            let layout = DockLayout::tabs().panel_view(Panels::handle(*panel, cx), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        }
    }
}
