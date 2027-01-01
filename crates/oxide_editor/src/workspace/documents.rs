//! Documents: the bar at the top of the main window
//! has a tab for the scene (the level editor, with the usual dock) and one
//! for each open document:
//!
//! - asset editors, opened with a double click in the Content Browser:
//!   each has its own dock (Preview, Details), with the layout remembered per
//!   asset type;
//! - the "nomad" tools (Output Log, Content Browser, Audio Mixer…)
//!   brought to the bar by dragging their tab: they become a document
//!   of their own, and closing it they return to the scene dock.
//!
//! Tabs are reordered by dragging, closed, detached into a
//! window of their own (⧉) and re-docked (from the window header).
//! The game viewport stays in the scene document: switching to another
//! document hides the game window.

use super::layout::{SavedBounds, SavedDocument, ToolOrigin};
use super::{PLACEMENTS, WindowContent, WindowEntry, Workspace, clear_area, find_group, new_area};
use gpui::Pixels;
use gpui_component::Placement;
use gpui_component::dock::{DockPlacement, InsertTarget, PaneNode, PaneRef, PanelId};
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
    /// An asset of the Content (relative path), with its type.
    Asset(String, AssetKind),
    /// A tool detached from the scene dock.
    Tool(PanelKind),
}

pub struct Document {
    pub id: DocumentId,
    pub kind: DocumentKind,
    pub area: Entity<DockArea>,
    /// The window of its own, if detached; `None`: in the bar of the main one.
    pub window: Option<WindowId>,
    /// For a tool: where it was in the dock, to return there on close.
    pub origin: Option<ToolOrigin>,
    _subscription: Subscription,
}

impl Document {
    pub fn title(&self) -> SharedString {
        match &self.kind {
            // `walk.text2anim.oxdoc`: its icon says the type.
            DocumentKind::Asset(path, AssetKind::AddonDocument) => crate::asset_picker::display_name(path).to_owned().into(),
            DocumentKind::Asset(path, _) => project::file_name(path).to_owned().into(),
            DocumentKind::Tool(kind) => tr(kind.title()),
        }
    }

    /// Name for the control API.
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

    /// The active document of the main window; `None`: the scene.
    pub fn active_document(&self) -> Option<DocumentId> {
        self.active_document
    }

    /// Closes the editor, first asking about the packaging in progress and the
    /// unsaved changes.
    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        let workspace = cx.entity();
        super::unsaved::confirm_quit(
            move |cx| {
                workspace.update(cx, |this, cx| this.save_now(cx));
                crate::win32::quit(cx);
            },
            cx,
        );
    }

    /// The documents with unsaved changes (for closing the editor).
    pub fn dirty_documents(&self) -> Vec<DocumentId> {
        self.documents.iter().map(|doc| doc.id).filter(|id| self.document_dirty(*id)).collect()
    }

    pub fn document(&self, id: DocumentId) -> Option<&Document> {
        self.documents.iter().find(|doc| doc.id == id)
    }

    /// The dock to show in the main window: that of the active
    /// document, if it is there.
    pub fn main_document_area(&self) -> Option<Entity<DockArea>> {
        let id = self.active_document?;
        self.document(id).filter(|doc| doc.window.is_none()).map(|doc| doc.area.clone())
    }

    /// The asset open in a window, if its document is in front.
    pub fn asset_in_window(&self, window: WindowId) -> Option<&str> {
        let front = self.active_document.filter(|_| self.main_entry().is_some_and(|main| main.handle.window_id() == window));
        self.documents.iter().find_map(|doc| match &doc.kind {
            DocumentKind::Asset(path, _) if doc.window.map_or(front == Some(doc.id), |own| own == window) => Some(path.as_str()),
            _ => None,
        })
    }

    /// Is the document of an asset visible? Detached, or in front of the others.
    pub fn shows_asset(&self, path: &str) -> bool {
        self.documents.iter().any(|doc| {
            matches!(&doc.kind, DocumentKind::Asset(open, _) if open == path) && (doc.window.is_some() || self.active_document == Some(doc.id))
        })
    }

    /// Brings a document to the front (`None`: the scene). A detached document
    /// brings its window to the front.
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
        // The game stays in the scene document: elsewhere it hides. On
        // return the viewport redraws and puts it back in its place.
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

    /// Opens (or brings to the front) the document of a Content asset.
    pub fn open_asset_document(&mut self, path: String, cx: &mut Context<Self>) -> Option<DocumentId> {
        // The languages of a folder are a single document.
        if let Some(doc) = self.documents.iter().find(|doc| matches!(&doc.kind, DocumentKind::Asset(open, _) if *open == path || crate::strings::same_document(open, &path))) {
            let id = doc.id;
            self.focus_document(Some(id), cx);
            return Some(id);
        }
        let state = ProjectState::global(cx).read(cx);
        let project = state.current.as_ref()?;
        // A file made a moment ago is not in the list of the project yet.
        let kind = project.record(&path).map(|record| record.kind).or_else(|| AssetKind::from_path(&path).filter(|_| project.content_dir().join(&path).is_file()))?;
        let id = self.add_document(DocumentKind::Asset(path, kind), cx)?;
        self.focus_document(Some(id), cx);
        Some(id)
    }

    /// Detaches a tool from the dock (wherever it is) and makes a document of it.
    pub fn open_tool_document(&mut self, kind: PanelKind, cx: &mut Context<Self>) -> Option<DocumentId> {
        if kind == PanelKind::Viewport {
            return None;
        }
        if let Some(doc) = self.documents.iter().find(|doc| doc.kind == DocumentKind::Tool(kind)) {
            let id = doc.id;
            self.focus_document(Some(id), cx);
            return Some(id);
        }
        let origin = self.locate(kind, cx).and_then(|entry| tool_origin(&entry.area.read(cx), kind, cx));
        self.remove_panel_everywhere(kind, cx);
        let id = self.add_document(DocumentKind::Tool(kind), cx)?;
        if let Some(doc) = self.documents.iter_mut().find(|doc| doc.id == id) {
            doc.origin = origin;
        }
        self.focus_document(Some(id), cx);
        Some(id)
    }

    /// Puts a tool back where it was: in the same tab group, at the
    /// same position, or (if it was alone) next to the neighboring group; if neither
    /// exists any more, in the main window.
    fn return_tool(&mut self, kind: PanelKind, origin: Option<ToolOrigin>, cx: &mut Context<Self>) {
        let origin = origin.unwrap_or_default();
        let anchor = |name: &Option<String>| name.as_deref().and_then(PanelKind::from_name);
        let target = anchor(&origin.sibling)
            .and_then(|sibling| Some((self.locate(sibling, cx)?, sibling, true)))
            .or_else(|| anchor(&origin.neighbor).and_then(|neighbor| Some((self.locate(neighbor, cx)?, neighbor, false))));
        let Some((entry, other, same_group)) = target else {
            self.show_panel_now(kind, cx);
            return;
        };
        let id = Panels::id(kind, cx);
        let other_id = Panels::id(other, cx);
        let placement = match origin.placement.as_deref() {
            Some("left") => Placement::Left,
            Some("top") => Placement::Top,
            Some("bottom") => Placement::Bottom,
            _ => Placement::Right,
        };
        let size = origin.size.map(px);
        let _ = entry.handle.update(cx, |_, window, cx| {
            entry.area.update(cx, |area, cx| {
                area.add_panel_view(Panels::handle(kind, cx), DockPlacement::Center, None, window, cx);
                if let Some(node) = find_group(area, other_id) {
                    let target = if same_group {
                        InsertTarget::Tabs { node, ix: Some(origin.index), activate: true }
                    } else {
                        InsertTarget::Split { node, placement, size }
                    };
                    area.move_panel(id, target, window, cx);
                }
                area.select_panel(id, window, cx);
            });
        });
    }

    /// The documents to save in the layout.
    pub(super) fn saved_documents(&self) -> Vec<SavedDocument> {
        self.documents
            .iter()
            .map(|doc| {
                let (kind, key) = match &doc.kind {
                    DocumentKind::Asset(path, _) => ("asset", path.clone()),
                    DocumentKind::Tool(panel) => ("tool", panel.name().to_owned()),
                };
                let bounds = doc.window.and_then(|window| self.entry(window)).and_then(|entry| entry.bounds).map(SavedBounds::from_bounds);
                SavedDocument {
                    kind: kind.to_owned(),
                    key,
                    bounds,
                    active: self.active_document == Some(doc.id),
                    origin: doc.origin.clone(),
                }
            })
            .collect()
    }

    /// Reopens the saved documents: assets that no longer exist (or from
    /// another project) are skipped.
    pub(super) fn restore_documents(this: &Entity<Self>, saved: Vec<SavedDocument>, cx: &mut App) {
        let mut active = None;
        for doc in saved {
            let id = this.update(cx, |this, cx| match doc.kind.as_str() {
                "asset" => this.open_asset_document(doc.key.clone(), cx),
                "tool" => {
                    let kind = PanelKind::from_name(&doc.key)?;
                    let id = this.open_tool_document(kind, cx)?;
                    if let Some(open) = this.documents.iter_mut().find(|open| open.id == id) {
                        open.origin = doc.origin.clone();
                    }
                    Some(id)
                }
                _ => None,
            });
            let Some(id) = id else { continue };
            if doc.active {
                active = Some(id);
            }
            if let Some(bounds) = doc.bounds {
                Self::detach_document(this, id, Some(bounds.to_bounds()), cx);
            }
        }
        this.update(cx, |this, cx| this.focus_document(active, cx));
    }

    /// Closes the asset documents (project change: they no longer exist).
    pub fn close_asset_document(&mut self, path: &str, cx: &mut Context<Self>) {
        let id = self.documents.iter().find(|doc| matches!(&doc.kind, DocumentKind::Asset(open, _) if open == path)).map(|doc| doc.id);
        if let Some(id) = id {
            self.close_document(id, cx);
        }
    }

    pub fn close_asset_documents(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<DocumentId> =
            self.documents.iter().filter(|doc| matches!(doc.kind, DocumentKind::Asset(..))).map(|doc| doc.id).collect();
        for id in ids {
            self.close_document(id, cx);
        }
    }

    /// Removes the panel from the dock it is in (windows and documents).
    fn remove_panel_everywhere(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        if let Some(entry) = self.locate(kind, cx) {
            let _ = entry.handle.update(cx, |_, window, cx| {
                entry.area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
            });
        }
    }

    /// Creates the document dock in the main window.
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
        self.documents.push(Document { id, kind, area, window: None, origin: None, _subscription: subscription });
        Some(id)
    }

    /// A tool document left without panels (tab closed
    /// by the user) is closed.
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

    /// `true` if the document has unsaved changes.
    pub fn document_dirty(&self, id: DocumentId) -> bool {
        self.document(id).is_some_and(|doc| matches!(&doc.kind, DocumentKind::Asset(path, _) if asset_document::is_dirty(path)))
    }

    /// Closes a document, first asking, if it has unsaved changes, whether to
    /// save them (Save / Don't Save / Cancel). The question appears in the
    /// window that shows it.
    pub fn request_close_document(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(path) = self.document(id).and_then(|doc| match &doc.kind {
            DocumentKind::Asset(path, _) if asset_document::is_dirty(path) => Some(path.clone()),
            _ => None,
        }) else {
            self.close_document(id, cx);
            return;
        };
        let host = self.document(id).and_then(|doc| doc.window).and_then(|window| self.entry(window).cloned()).or_else(|| self.main_entry().cloned());
        let Some(host) = host else { return };
        let name = project::file_name(&path).to_owned();
        let workspace = cx.entity();
        let _ = host.handle.update(cx, |_, window, cx| {
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                &crate::i18n::trf("Save the changes to {name}?", &[("name", &name)]),
                Some(&tr("Your changes will be lost if you don't save them.")),
                &[gpui::PromptButton::ok(tr("Save")), gpui::PromptButton::new(tr("Don't Save")), gpui::PromptButton::cancel(tr("Cancel"))],
                cx,
            );
            cx.spawn(async move |cx| {
                let choice = answer.await;
                let _ = cx.update(|cx| match choice {
                    Ok(0) => {
                        if asset_document::save_draft(&path, cx).is_ok() {
                            workspace.update(cx, |this, cx| this.close_document(id, cx));
                        }
                    }
                    Ok(1) => {
                        asset_document::discard_draft(&path);
                        crate::panels::anim_document::draft_dropped(&path, cx);
                        workspace.update(cx, |this, cx| this.close_document(id, cx));
                    }
                    _ => {}
                });
            })
            .detach();
        });
    }

    /// Closes a document without asking (unsaved changes are
    /// lost: for the interface there is [`Self::request_close_document`]). A
    /// tool returns to the dock where it was.
    pub fn close_document(&mut self, id: DocumentId, cx: &mut Context<Self>) {
        let Some(index) = self.documents.iter().position(|doc| doc.id == id) else { return };
        let doc = self.documents.remove(index);
        let host = doc.window.and_then(|window| self.entry(window).cloned()).or_else(|| self.main_entry().cloned());
        match &doc.kind {
            DocumentKind::Asset(path, kind) => {
                asset_document::discard_draft(path);
                // The editor of a graph material is thrown away, and the game goes back to the file.
                crate::material::closed(path, cx);
                crate::effect::closed(path);
                crate::actor_window::closed(path, cx);
                crate::strings::closed(path);
                crate::addons::document::closed(path, cx);
                crate::waveform::closed(path, cx);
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
                let origin = doc.origin.clone();
                let workspace = cx.entity();
                cx.defer(move |cx| workspace.update(cx, |this, cx| this.return_tool(kind, origin, cx)));
            }
        }
        if let Some(window) = doc.window
            && let Some(entry) = self.entry(window).cloned()
            && self.retire(&entry, cx)
        {
            let _ = entry.handle.update(cx, |_, window, _| window.remove_window());
        }
        if self.active_document == Some(id) {
            // It moves to the neighboring document, or to the scene.
            let next = self.documents.iter().filter(|doc| doc.window.is_none()).nth(index.saturating_sub(1)).map(|doc| doc.id);
            self.focus_document(next, cx);
        }
        cx.notify();
    }

    /// Moves a bar tab in front of `before` (`None`: at the end).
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

    /// Detaches a document into a window of its own.
    pub fn detach_document(this: &Entity<Self>, id: DocumentId, bounds: Option<Bounds<Pixels>>, cx: &mut App) {
        let Some((kind, area, main)) = this.read(cx).document(id).filter(|doc| doc.window.is_none()).and_then(|doc| {
            Some((doc.kind.clone(), doc.area.clone(), this.read(cx).main_entry().cloned()?))
        }) else {
            return;
        };
        // The new dock is born in the new window: the current one is saved.
        let _ = main.handle.update(cx, |_, window, cx| match &kind {
            DocumentKind::Asset(_, asset) => asset_document::remember_layout(&area, *asset, cx),
            DocumentKind::Tool(_) => clear_area(&area, window, cx),
        });
        let origin = main.bounds.map(|bounds| bounds.origin + point(px(80.), px(80.))).unwrap_or(point(px(160.), px(160.)));
        let bounds = bounds.unwrap_or_else(|| Bounds::new(origin, size(px(1100.), px(720.))));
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

    /// Puts a detached document back in the main window bar.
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

    /// The document that contains the panel, if any.
    pub(super) fn document_with_panel(&self, kind: PanelKind, cx: &App) -> Option<DocumentId> {
        let id = Panels::id(kind, cx);
        self.documents.iter().find(|doc| doc.area.read(cx).panel(id).is_some()).map(|doc| doc.id)
    }

    /// The document hosted by a detached window.
    pub fn document_of_window(&self, window: WindowId) -> Option<DocumentId> {
        self.entry(window).and_then(|entry: &WindowEntry| entry.document)
    }
}

/// Fills the dock of a newly created document.
pub(super) fn fill(area: &Entity<DockArea>, kind: &DocumentKind, window: &mut gpui::Window, cx: &mut App) {
    match kind {
        DocumentKind::Asset(path, asset) => asset_document::fill_area(area, path, *asset, window, cx),
        DocumentKind::Tool(panel) => {
            let layout = DockLayout::tabs().panel_view(Panels::handle(*panel, cx), cx);
            area.update(cx, |area, cx| area.set_center(layout, window, cx));
        }
    }
}

/// Where a tool is in the dock: the tab group (another panel
/// of the group and the position) or, if alone, the neighboring group and the side.
fn tool_origin(area: &DockArea, kind: PanelKind, cx: &App) -> Option<ToolOrigin> {
    let target = Panels::id(kind, cx);
    let named = |id: PanelId| Panels::kind_of(id, cx).filter(|other| *other != kind).map(|other| other.name().to_owned());
    for placement in PLACEMENTS {
        let Some(tree) = area.layout(placement) else { continue };
        let mut path: Vec<(&PaneNode, usize)> = Vec::new();
        let Some(panels) = find_tabs(tree.root(), target, &mut path) else { continue };
        let index = panels.iter().position(|id| *id == target).unwrap_or(0);
        if let Some(sibling) = panels.iter().copied().find_map(named) {
            return Some(ToolOrigin { sibling: Some(sibling), index, ..Default::default() });
        }
        // Alone in the group: the neighboring group in the split that contains it.
        let (split, child) = path.last().copied()?;
        let PaneRef::Split { axis, children, sizes } = split.kind() else { return None };
        let (neighbor, after) = if child > 0 { (&children[child - 1], true) } else { (children.get(child + 1)?, false) };
        let mut neighbor_panel = None;
        neighbor.walk(&mut |node| {
            if neighbor_panel.is_none()
                && let PaneRef::Tabs { panels, .. } = node.kind()
            {
                neighbor_panel = panels.iter().copied().find_map(named);
            }
        });
        let side = match (axis, after) {
            (gpui::Axis::Horizontal, true) => "right",
            (gpui::Axis::Horizontal, false) => "left",
            (gpui::Axis::Vertical, true) => "bottom",
            (gpui::Axis::Vertical, false) => "top",
        };
        return Some(ToolOrigin {
            neighbor: neighbor_panel,
            placement: Some(side.to_owned()),
            size: sizes.get(child).copied().flatten().map(f32::from),
            ..Default::default()
        });
    }
    None
}

/// The tab group that contains `target`, with the path of the splits.
fn find_tabs<'a>(node: &'a PaneNode, target: PanelId, path: &mut Vec<(&'a PaneNode, usize)>) -> Option<&'a [PanelId]> {
    match node.kind() {
        PaneRef::Tabs { panels, .. } => panels.contains(&target).then_some(panels),
        PaneRef::Split { children, .. } => {
            for (index, child) in children.iter().enumerate() {
                path.push((node, index));
                if let Some(found) = find_tabs(child, target, path) {
                    return Some(found);
                }
                path.pop();
            }
            None
        }
    }
}
