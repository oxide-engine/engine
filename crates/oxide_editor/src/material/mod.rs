//! Graph materials in the editor.
//!
//! - [`MaterialEditor`]: the node editor of an `.oxmat` or `.oxmatfn`;
//! - [`InstanceEditor`]: the editor of an `.oxmatinst` (parent and overrides);
//! - [`MaterialPanel`]: the document panel that hosts them. The document is
//!   the one of `workspace::documents` (a tab next to the scene): here are
//!   the "modified" state, Save and Revert, which `asset_document` calls
//!   for the dot on the tab and for the confirmation on close.
//!
//! The editors live in a registry by path and not in the panel: detaching
//! or re-docking a document recreates the panel, not the work in progress.

pub mod canvas;
pub mod document;
pub mod editor;
pub mod fields;
pub mod instance;
pub mod layout;
pub mod picker;
pub mod placement;
pub mod preview;
pub mod promote;
pub mod ramp;

pub use editor::MaterialEditor;
pub use instance::InstanceEditor;

use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{AnyView, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, SharedString, Window, div, prelude::*, px, rgb};
use gpui_component::dock::{BasePanel, PanelEvent};
use oxide_project::AssetKind;
use oxide_render::material_graph::core::{MaterialGraph, MaterialInstance};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub const PANEL_NAME: &str = "oxide.material_editor";

#[derive(Clone)]
pub enum OpenEditor {
    Graph(Entity<MaterialEditor>),
    Instance(Entity<InstanceEditor>),
}

thread_local! {
    /// The open editors, by path in the Content.
    static EDITORS: RefCell<HashMap<String, OpenEditor>> = RefCell::new(HashMap::new());
    /// The paths with unsaved changes (the document bar asks for it on
    /// every draw, without a context).
    static DIRTY: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// A freshly created asset, to open once the database knows it.
    static OPEN_WHEN_IMPORTED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// `true` for the asset kinds that open with these editors.
pub fn handles(kind: AssetKind) -> bool {
    matches!(kind, AssetKind::Material | AssetKind::MaterialFunction | AssetKind::MaterialInstance)
}

pub fn is_dirty(path: &str) -> bool {
    DIRTY.with(|dirty| dirty.borrow().contains(path))
}

/// The editors call this when their "modified" state changes.
pub(crate) fn set_dirty(path: &str, dirty: bool, cx: &mut App) {
    let changed = DIRTY.with(|set| if dirty { set.borrow_mut().insert(path.to_owned()) } else { set.borrow_mut().remove(path) });
    if changed {
        // The document tab shows (or removes) the dot.
        let workspace = Workspace::global(cx);
        cx.defer(move |cx| workspace.update(cx, |_, cx| cx.notify()));
    }
}

pub fn editor_for(path: &str) -> Option<OpenEditor> {
    EDITORS.with(|editors| editors.borrow().get(path).cloned())
}

/// The open editors (for the control API).
pub fn open_paths() -> Vec<String> {
    let mut paths: Vec<String> = EDITORS.with(|editors| editors.borrow().keys().cloned().collect());
    paths.sort();
    paths
}

/// The editor of the path, created by reading the file if it is not open yet.
fn ensure_editor(path: &str, cx: &mut App) -> Result<OpenEditor, String> {
    if let Some(open) = editor_for(path) {
        return Ok(open);
    }
    let (content, kind) = {
        let state = ProjectState::global(cx).read(cx);
        let open = state.current.as_ref().ok_or_else(|| tr("No project open").to_string())?;
        let kind = open.record(path).map(|record| record.kind).ok_or_else(|| trf("{path} is not in the Content folder", &[("path", &path)]))?;
        (open.content_dir(), kind)
    };
    let editor = if kind == AssetKind::MaterialInstance {
        let instance = InstanceEditor::open(path, &content).map_err(|error| format!("{error:#}"))?;
        OpenEditor::Instance(cx.new(|cx| instance.attach(cx)))
    } else {
        let doc = document::Document::open(path, &content).map_err(|error| format!("{error:#}"))?;
        OpenEditor::Graph(cx.new(|cx| MaterialEditor::new(doc, cx)))
    };
    EDITORS.with(|editors| editors.borrow_mut().insert(path.to_owned(), editor.clone()));
    Ok(editor)
}

/// Creates the editor of the path without waiting for the panel to draw
/// (for the control API).
pub fn ensure_open(path: &str, cx: &mut App) -> Result<(), String> {
    ensure_editor(path, cx).map(|_| ())
}

/// Saves the document (from the confirmation on close and from Save All).
pub fn save(path: &str, cx: &mut App) -> anyhow::Result<()> {
    let saved = match editor_for(path) {
        Some(OpenEditor::Graph(editor)) => editor.update(cx, |editor, cx| editor.save(cx)),
        Some(OpenEditor::Instance(editor)) => editor.update(cx, |editor, cx| editor.save(cx)),
        None => true,
    };
    if saved { Ok(()) } else { anyhow::bail!("cannot save {path}") }
}

/// The document was closed: the editor is thrown away (with the unsaved
/// changes) and the game goes back to using the file.
pub fn closed(path: &str, cx: &mut App) {
    DIRTY.with(|dirty| dirty.borrow_mut().remove(path));
    match EDITORS.with(|editors| editors.borrow_mut().remove(path)) {
        Some(OpenEditor::Graph(editor)) => editor.update(cx, |editor, cx| editor.release_live(cx)),
        Some(OpenEditor::Instance(editor)) => editor.update(cx, |editor, cx| editor.release_live(cx)),
        None => {}
    }
}

/// Registers the panel and the deferred opening of freshly created assets.
pub fn init(cx: &mut App) {
    let project = ProjectState::global(cx);
    cx.observe(&project, |project, cx| {
        let Some(path) = OPEN_WHEN_IMPORTED.with(|pending| pending.borrow().clone()) else { return };
        if project.read(cx).current.as_ref().is_some_and(|open| open.record(&path).is_some()) {
            OPEN_WHEN_IMPORTED.with(|pending| *pending.borrow_mut() = None);
            let workspace = Workspace::global(cx);
            cx.defer(move |cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_asset_document(path, cx);
                })
            });
        }
    })
    .detach();
}

/// What to create from the Content Browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewAsset {
    Material,
    Function,
    Instance,
}

/// A free file name in the folder:`NewMaterial.oxmat`, `NewMaterial2.oxmat`…
pub fn unique_name(dir: &std::path::Path, stem: &str, extension: &str) -> String {
    (1..)
        .map(|index| if index == 1 { format!("{stem}.{extension}") } else { format!("{stem}{index}.{extension}") })
        .find(|name| !dir.join(name).exists())
        .unwrap_or_else(|| format!("{stem}.{extension}"))
}

/// The text of a new asset. An instance needs the parent.
pub fn new_asset_text(what: NewAsset, parent: Option<&str>) -> Option<String> {
    Some(match what {
        NewAsset::Material => MaterialGraph::new_material().to_ron(),
        NewAsset::Function => MaterialGraph::new_function().to_ron(),
        NewAsset::Instance => MaterialInstance::new(parent?).to_ron(),
    })
}

/// Creates a material, a function or an instance in the current folder of the
/// Content Browser and opens its document as soon as the import has seen it.
/// An instance is born from the selected material (or instance).
pub fn create(what: NewAsset, cx: &mut App) -> Result<String, String> {
    let project = ProjectState::global(cx);
    let (content, folder, selected) = {
        let state = project.read(cx);
        let open = state.current.as_ref().ok_or_else(|| tr("No project open").to_string())?;
        let selected = state.selected.as_ref().and_then(|path| open.record(path)).map(|record| (record.path.clone(), record.kind));
        (open.content_dir(), state.folder.clone(), selected)
    };
    let parent = match (what, &selected) {
        (NewAsset::Instance, Some((path, AssetKind::Material | AssetKind::MaterialInstance))) => Some(path.clone()),
        (NewAsset::Instance, _) => return Err(tr("Select a material in the Content Browser first: the instance is created from it").to_string()),
        _ => None,
    };
    let dir = if folder.is_empty() { content.clone() } else { content.join(&folder) };
    let (stem, extension) = match (what, &parent) {
        (NewAsset::Material, _) => ("NewMaterial".to_owned(), "oxmat"),
        (NewAsset::Function, _) => ("NewFunction".to_owned(), "oxmatfn"),
        (NewAsset::Instance, parent) => {
            let name = parent.as_deref().map(crate::project::file_name).unwrap_or("Material");
            (format!("{}_Inst", name.rsplit_once('.').map_or(name, |(stem, _)| stem)), "oxmatinst")
        }
    };
    let name = unique_name(&dir, &stem, extension);
    let text = new_asset_text(what, parent.as_deref()).ok_or_else(|| "no parent".to_owned())?;
    std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(&name), text)).map_err(|error| error.to_string())?;
    let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
    OPEN_WHEN_IMPORTED.with(|pending| *pending.borrow_mut() = Some(path.clone()));
    project.update(cx, |state, cx| {
        state.selected = Some(path.clone());
        state.import_all(trf("New {path}", &[("path", &path)]), cx);
    });
    Ok(path)
}

/// The document panel: hosts the editor of the path.
pub struct MaterialPanel {
    focus: FocusHandle,
    path: String,
}

impl MaterialPanel {
    pub fn new(path: String, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), path }
    }

    fn view(&self, cx: &mut App) -> Result<AnyView, String> {
        Ok(match ensure_editor(&self.path, cx)? {
            OpenEditor::Graph(editor) => editor.into(),
            OpenEditor::Instance(editor) => editor.into(),
        })
    }
}

impl EventEmitter<PanelEvent> for MaterialPanel {}

impl Focusable for MaterialPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // Focus goes to the editor: the graph shortcuts work right away.
        match editor_for(&self.path) {
            Some(OpenEditor::Graph(editor)) => editor.read(cx).focus_handle(cx),
            Some(OpenEditor::Instance(editor)) => editor.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

impl gpui_component::dock::Panel for MaterialPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("Graph"))
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tr("Graph")
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl BasePanel for MaterialPanel {
    fn panel_name(&self) -> &'static str {
        PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        false
    }
}

impl Render for MaterialPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.view(cx) {
            Ok(view) => div().size_full().child(view),
            Err(error) => div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).p_4().flex().flex_col().gap_2().child(
                div().text_sm().text_color(rgb(ui::ERROR)).child(trf("Cannot open {path}", &[("path", &self.path)])),
            )
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).max_w(px(700.)).child(error)),
        }
    }
}

/// Assigns the material to the entity under the viewport point (0..1), from
/// dragging an asset out of the Content Browser.
pub fn assign_at(path: String, viewport: [f32; 2], cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| session.assign_material_at(path, viewport, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_assets_are_valid_and_names_are_unique() {
        let dir = std::env::temp_dir().join(format!("oxide-matnew-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_name(&dir, "NewMaterial", "oxmat"), "NewMaterial.oxmat");
        std::fs::write(dir.join("NewMaterial.oxmat"), "x").unwrap();
        assert_eq!(unique_name(&dir, "NewMaterial", "oxmat"), "NewMaterial2.oxmat");
        std::fs::remove_dir_all(&dir).unwrap();

        let material = MaterialGraph::from_ron(&new_asset_text(NewAsset::Material, None).unwrap()).unwrap();
        assert!(material.output_node().is_some());
        let function = MaterialGraph::from_ron(&new_asset_text(NewAsset::Function, None).unwrap()).unwrap();
        assert_eq!(function.kind, oxide_render::material_graph::core::GraphKind::Function);
        assert!(new_asset_text(NewAsset::Instance, None).is_none());
        let instance = MaterialInstance::from_ron(&new_asset_text(NewAsset::Instance, Some("materials/stone.oxmat")).unwrap()).unwrap();
        assert_eq!(instance.parent, "materials/stone.oxmat");
        assert!(handles(AssetKind::MaterialInstance) && !handles(AssetKind::Shader));
    }
}
