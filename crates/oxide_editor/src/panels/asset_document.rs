//! The panels of the asset documents, like the asset editors of another engine.
//!
//! A double click in the Content Browser opens a document (a top-level
//! tab next to the scene, see `workspace::documents`) with a
//! dock of its own: **Preview** (the image, the thumbnail, the source or the audio) and
//! **Details** (information, actions and import settings). Unlike
//! the other panels, which exist only once, these are created for
//! each document; the dock layout is remembered per asset type.
//!
//! Shaders and audio mixers are edited in the Preview: the
//! unsaved changes (the "drafts") live here, per asset, and not in the
//! panel, so they survive a detach or reattach of the document; closing
//! a document with a draft asks whether to save it. The import settings are
//! applied right away (they go into the asset registry and start the reimport).


use gpui_component::scroll::ScrollableElement as _;
use super::import_settings;
use crate::i18n::{tr, trf};
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ObjectFit, Render, SharedString,
    Subscription, Window, div, img, prelude::*, px, rgb,
};
use gpui_component::dock::{BasePanel, DockArea, DockAreaState, DockLayout, PanelEvent, panel_handle, register_panel};
use oxide_project::AssetKind;
use std::cell::RefCell;
use std::path::PathBuf;

thread_local! {
    /// Unsaved text of the editable assets, by path in the Content.
    static DRAFTS: RefCell<std::collections::HashMap<String, String>> = RefCell::new(Default::default());
}

/// `true` if the asset has unsaved changes.
pub fn is_dirty(path: &str) -> bool {
    DRAFTS.with(|drafts| drafts.borrow().contains_key(path)) || crate::material::is_dirty(path) || crate::strings::is_dirty(path) || crate::waveform::is_dirty(path)
}

/// Writes the draft into the asset's file (the Content reimports it and the game
/// hot-reloads it).
pub fn save_draft(path: &str, cx: &mut App) -> anyhow::Result<()> {
    // Graph materials have their own editor, with its own saving.
    if crate::material::editor_for(path).is_some() {
        return crate::material::save(path, cx);
    }
    if crate::strings::editor_for(path).is_some() {
        return crate::strings::save(path, cx);
    }
    if crate::waveform::editor_for(path).is_some() {
        return crate::waveform::save(path, cx);
    }
    if let Some(saved) = crate::actor_window::save(path, cx) {
        return saved;
    }
    write_draft(path, cx)?;
    crate::addons::document::saved(path, cx);
    Ok(())
}

/// Writes the draft as it is, whoever edits it.
pub fn write_draft(path: &str, cx: &mut App) -> anyhow::Result<()> {
    let Some(text) = DRAFTS.with(|drafts| drafts.borrow().get(path).cloned()) else { return Ok(()) };
    let file = ProjectState::global(cx)
        .read(cx)
        .current
        .as_ref()
        .map(|open| open.content_dir().join(path))
        .ok_or_else(|| anyhow::anyhow!("no project open"))?;
    std::fs::write(&file, text)?;
    DRAFTS.with(|drafts| drafts.borrow_mut().remove(path));
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(crate::log::Level::Info, trf("Saved {path}", &[("path", &path)]));
        cx.notify();
    });
    Ok(())
}

/// Puts (or replaces) the draft of an asset: the document counts as
/// modified until it is saved or thrown away. Used by the UI Editor.
pub fn set_draft(path: &str, text: String) {
    DRAFTS.with(|drafts| drafts.borrow_mut().insert(path.to_owned(), text));
}

/// Throws away the draft.
pub fn discard_draft(path: &str) {
    DRAFTS.with(|drafts| drafts.borrow_mut().remove(path));
}

pub fn draft_text(path: &str) -> Option<String> {
    DRAFTS.with(|drafts| drafts.borrow().get(path).cloned())
}

pub fn draft_or(path: &str, fallback: &str) -> String {
    draft_text(path).unwrap_or_else(|| fallback.to_owned())
}

/// The assets whose source is edited in the document.
pub fn is_editable(kind: AssetKind) -> bool {
    matches!(kind, AssetKind::Shader | AssetKind::Effect | AssetKind::AudioMixer | AssetKind::UiTheme | AssetKind::Locale | AssetKind::Script | AssetKind::Climate)
}

/// Beyond this size the source is not shown in full.
const MAX_TEXT_BYTES: usize = 256 * 1024;

pub const PREVIEW_NAME: &str = "oxide.asset_preview";
pub const DETAILS_NAME: &str = "oxide.asset_details";

thread_local! {
    /// The asset of the document being built: the dock rebuilds the
    /// panels from the saved layout by name only, and the name is the same for all
    /// the assets of the type.
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Registers the panel constructors for the saved layouts.
pub fn register(cx: &mut App) {
    super::anim_document::register(cx);
    register_panel(cx, PREVIEW_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AssetPreviewPanel::new(path, cx)))
    });
    register_panel(cx, crate::material::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::material::MaterialPanel::new(path, cx)))
    });
    register_panel(cx, crate::actor_window::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::actor_window::ActorPanel::new(path, cx)))
    });
    register_panel(cx, crate::effect::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::effect::EffectPanel::new(path, cx)))
    });
    register_panel(cx, crate::strings::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::strings::StringsPanel::new(path, cx)))
    });
    register_panel(cx, crate::waveform::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::waveform::WaveformPanel::new(path, cx)))
    });
    register_panel(cx, crate::tarsia_editor::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::tarsia_editor::TarsiaEditorPanel::new(path, cx)))
    });
    register_panel(cx, crate::weather_editor::PANEL_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| crate::weather_editor::WeatherPresetPanel::new(path, cx)))
    });
    register_panel(cx, DETAILS_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AssetDetailsPanel::new(path, cx)))
    });
}

/// Fills the dock of a document: the layout saved for the type, if there is one,
/// otherwise Preview on the left and Details on the right.
pub fn fill_area(area: &Entity<DockArea>, path: &str, kind: AssetKind, window: &mut Window, cx: &mut App) {
    // The documents of the add-ons: the panels their manifest says.
    if kind == AssetKind::AddonDocument && crate::addons::document::fill_area(area, path, window, cx) {
        return;
    }
    // State machines and glTF with clips: the animation editor.
    if super::anim_document::handles(path, kind, cx) {
        let details = panel_handle(cx.new(|cx| AssetDetailsPanel::new(path.to_owned(), cx)));
        super::anim_document::fill_area(area, path, details, window, cx);
        return;
    }
    // UI documents have their own editor (Hierarchy, preview, properties).
    if kind == AssetKind::Ui {
        super::ui_editor::fill_area(area, path, window, cx);
        return;
    }
    // Particle effects: a single panel, the editor with the preview.
    if kind == AssetKind::Effect {
        let editor = panel_handle(cx.new(|cx| crate::effect::EffectPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // Actors: tree, picture and Details in one panel.
    if kind == AssetKind::Actor {
        let editor = panel_handle(cx.new(|cx| crate::actor_window::ActorPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // Weather presets: the sliders, with the viewport showing the weather.
    if kind == AssetKind::WeatherPreset {
        let editor = panel_handle(cx.new(|cx| crate::weather_editor::WeatherPresetPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // AI queries: their settings and the answer, with the viewport showing it.
    if kind == AssetKind::AiQuery {
        let editor = panel_handle(cx.new(|cx| crate::query_editor::QueryPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // Procedural graphs: the nodes, with the viewport showing what they make.
    if kind == AssetKind::ProceduralGraph {
        let editor = panel_handle(cx.new(|cx| crate::procedural_editor::ProceduralPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // Audio clips: the waveform editor.
    if kind == AssetKind::Audio {
        let editor = panel_handle(cx.new(|cx| crate::waveform::WaveformPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    // String tables: the table with all the languages of the folder.
    if kind == AssetKind::Locale {
        let editor = panel_handle(cx.new(|cx| crate::strings::StringsPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
        return;
    }
    let saved = crate::settings::Settings::global(cx)
        .document_layouts
        .get(project::kind_key(kind))
        .filter(|layout| !never_shown(layout))
        .and_then(|value| serde_json::from_value::<DockAreaState>(value.clone()).ok());
    BUILDING.with(|building| *building.borrow_mut() = Some(path.to_owned()));
    let loaded = saved.is_some_and(|state| area.update(cx, |area, cx| area.load(state, window, cx)).is_ok());
    if !loaded && kind == AssetKind::Script {
        let editor = panel_handle(cx.new(|cx| crate::tarsia_editor::TarsiaEditorPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
    } else if !loaded && crate::material::handles(kind) {
        // Materials, functions and instances: a single panel, the editor.
        let editor = panel_handle(cx.new(|cx| crate::material::MaterialPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::tabs().panel_view(editor, cx);
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
    } else if !loaded {
        let preview = panel_handle(cx.new(|cx| AssetPreviewPanel::new(path.to_owned(), cx)));
        let details = panel_handle(cx.new(|cx| AssetDetailsPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::h_split()
            // A size here too: a document never shown would save the
            // layout with the preview shrunk to the minimum.
            .child(DockLayout::tabs().panel_view(preview, cx), Some(px(980.)))
            .child(DockLayout::tabs().panel_view(details, cx), Some(px(460.)));
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
    }
    BUILDING.with(|building| *building.borrow_mut() = None);
}

/// Layouts saved (before all the parts had a size) from documents
/// never shown: the preview was shrunk to the minimum, 100 px against 460.
fn never_shown(layout: &serde_json::Value) -> bool {
    let sizes = &layout["center"]["info"]["stack"]["sizes"];
    match (sizes[0].as_f64(), sizes[1].as_f64(), sizes.get(2)) {
        (Some(preview), Some(details), None) if details > 0. => (preview / details - 100. / 460.).abs() < 0.001,
        _ => false,
    }
}

/// Remembers the dock layout of a document for its asset type.
pub fn remember_layout(area: &Entity<DockArea>, kind: AssetKind, cx: &mut App) {
    if kind == AssetKind::AddonDocument {
        return crate::addons::document::remember_layout(area, cx);
    }
    let state = area.read(cx).dump(cx);
    if let Ok(value) = serde_json::to_value(state) {
        // The layout of the animation editors stays the default one (and must not
        // end up on glTF files without clips).
        if super::anim_document::is_anim_layout(&value) {
            return;
        }
        crate::settings::update(cx, |settings| {
            settings.document_layouts.insert(project::kind_key(kind).to_owned(), value);
        });
    }
}

/// Opens a scene of the Content in the level, like the double click on a map
/// in another engine. With unsaved changes it first asks whether to save them.
pub fn open_scene_in_level(path: &str, cx: &mut App) {
    let path = path.to_owned();
    let open = move |cx: &mut App| load_scene_in_level(&path, cx);
    crate::workspace::unsaved::confirm_leaving(crate::workspace::unsaved::Leaving::Level, open, cx);
}

/// The same, whatever is not saved in the level that is open.
pub fn load_scene_in_level(path: &str, cx: &mut App) {
    let Some(file) = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(path)) else {
        return;
    };
    Session::global(cx).update(cx, |session, cx| session.load_scene(file, cx));
    Workspace::global(cx).update(cx, |workspace, cx| workspace.focus_document(None, cx));
}

macro_rules! document_panel {
    ($ty:ty, $name:expr, $title:expr) => {
        impl EventEmitter<PanelEvent> for $ty {}

        impl Focusable for $ty {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus.clone()
            }
        }

        impl gpui_component::dock::Panel for $ty {
            fn tab_name(&self, _: &App) -> Option<SharedString> {
                Some(tr($title))
            }

            fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                tr($title)
            }

            fn inner_padding(&self, _: &App) -> bool {
                false
            }
        }

        impl BasePanel for $ty {
            fn panel_name(&self) -> &'static str {
                $name
            }

            // A document always keeps its panels: the document is closed.
            fn closable(&self, _: &App) -> bool {
                false
            }
        }
    };
}

pub struct AssetPreviewPanel {
    focus: FocusHandle,
    path: String,
    /// The source editor, for the editable assets (created at the first draw).
    editor: Option<(Entity<gpui_component::input::EditorState>, Subscription)>,
    /// The text of the file at opening or at the last save.
    saved: String,
    /// The model, for glTF files (created at the first draw), and the version
    /// of the asset it shows: after a reimport it is reloaded.
    viewer: Option<(crate::model_viewer::ModelViewer, String)>,
}

impl crate::model_viewer::ModelViewerHost for AssetPreviewPanel {
    fn viewer(&mut self) -> &mut crate::model_viewer::ModelViewer {
        &mut self.viewer.get_or_insert_with(|| (crate::model_viewer::ModelViewer::new(self.path.clone()), String::new())).0
    }
}

impl AssetPreviewPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), path, editor: None, saved: String::new(), viewer: None }
    }

    fn ensure_editor(&mut self, source: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) -> Entity<gpui_component::input::EditorState> {
        if let Some((editor, _)) = &self.editor {
            return editor.clone();
        }
        self.saved = std::fs::read_to_string(source).unwrap_or_default();
        // An earlier draft (document detached or reattached) wins over the file.
        let text = DRAFTS.with(|drafts| drafts.borrow().get(&self.path).cloned()).unwrap_or_else(|| self.saved.clone());
        let language = match source.extension().and_then(|ext| ext.to_str()) {
            Some("wgsl") | Some("wesl") => "wgsl",
            _ => "ron",
        };
        let editor = cx.new(|cx| gpui_component::input::EditorState::new(window, cx).language(language).default_value(text));
        let path = self.path.clone();
        let subscription = cx.subscribe(&editor, move |this, editor, event: &gpui_component::input::InputEvent, cx| {
            if matches!(event, gpui_component::input::InputEvent::Change) {
                let text = editor.read(cx).value().to_string();
                DRAFTS.with(|drafts| {
                    let mut drafts = drafts.borrow_mut();
                    if text == this.saved {
                        drafts.remove(&path);
                    } else {
                        drafts.insert(path.clone(), text);
                    }
                });
                // The document's tab shows the dot of the changes.
                Workspace::global(cx).update(cx, |_, cx| cx.notify());
                cx.notify();
            }
        });
        self.editor = Some((editor.clone(), subscription));
        editor
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let text = DRAFTS.with(|drafts| drafts.borrow().get(&self.path).cloned());
        match save_draft(&self.path, cx) {
            Ok(()) => {
                if let Some(text) = text {
                    self.saved = text;
                }
            }
            Err(err) => {
                let error = format!("{err:#}");
                Session::global(cx).update(cx, |session, cx| {
                    session.log.editor(crate::log::Level::Error, trf("Cannot save {path}: {error}", &[("path", &self.path), ("error", &error)]));
                    cx.notify();
                });
                crate::toasts::Toast::error(trf("Cannot save {path}", &[("path", &self.path)])).text(error).show(cx);
            }
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        discard_draft(&self.path);
        if let Some((editor, _)) = &self.editor {
            let saved = self.saved.clone();
            editor.update(cx, |editor, cx| editor.set_value(saved, window, cx));
        }
        discard_draft(&self.path);
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}

document_panel!(AssetPreviewPanel, PREVIEW_NAME, "Preview");

pub struct AssetDetailsPanel {
    focus: FocusHandle,
    path: String,
}

impl AssetDetailsPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), path }
    }
}

document_panel!(AssetDetailsPanel, DETAILS_NAME, "Details");

impl Render for AssetPreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Editable sources: an editor with Save and Revert.
        if let Some((record, source)) = source_of(&self.path, cx)
            && is_editable(record.kind)
        {
            let editor = self.ensure_editor(&source, window, cx);
            let dirty = is_dirty(&self.path);
            return div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(ui::DARK_BG))
                .text_color(rgb(ui::TEXT))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .bg(rgb(ui::HEADER_BG))
                        .border_b_1()
                        .border_color(rgb(ui::BORDER))
                        .child(ui::tool_button("asset-save", tr("Save"), dirty, cx.listener(|this, _, _, cx| this.save(cx))).when(!dirty, |this| this.opacity(0.5)))
                        .child(ui::tool_button("asset-revert", tr("Revert"), false, cx.listener(|this, _, window, cx| this.revert(window, cx))).when(!dirty, |this| this.opacity(0.5)))
                        .child(div().flex_1())
                        .child(div().text_xs().text_color(rgb(if dirty { ui::WARN } else { ui::TEXT_DIM })).child(if dirty {
                            tr("● Unsaved changes")
                        } else {
                            tr("Saved")
                        })),
                )
                .child(div().flex_1().min_h(px(0.)).child(gpui_component::input::Editor::new(&editor).h_full()))
                .into_any_element();
        }
        // glTF files: the model, which is turned with the mouse.
        if let Some((record, _)) = source_of(&self.path, cx)
            && record.kind == AssetKind::Gltf
        {
            // The collision has a file of its own, which the game reads again by itself.
            let look = record.gltf.as_ref().map(|gltf| oxide_project::GltfSettings { collision: None, ..gltf.clone() });
            let version = format!("{}|{look:?}", record.hash);
            let (viewer, shown) = self.viewer.get_or_insert_with(|| (crate::model_viewer::ModelViewer::new(self.path.clone()), version.clone()));
            if *shown != version {
                *shown = version;
                viewer.reload();
            }
            return div().track_focus(&self.focus).size_full().child(crate::model_viewer::view(self, window, cx)).into_any_element();
        }
        let content = preview(&self.path, cx);
        div()
            .track_focus(&self.focus)
            .id("asset-preview")
            .size_full()
            .overflow_y_scrollbar()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(content)
            .into_any_element()
    }
}

impl Render for AssetDetailsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = details(&self.path, cx);
        div()
            .track_focus(&self.focus)
            .id("asset-details")
            .size_full()
            .overflow_y_scrollbar()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(content)
    }
}

fn source_of(path: &str, cx: &App) -> Option<(oxide_project::AssetRecord, PathBuf)> {
    let state = ProjectState::global(cx).read(cx);
    let open = state.current.as_ref()?;
    let record = open.record(path)?.clone();
    let source = open.content_dir().join(&record.path);
    Some((record, source))
}

/// The big part of the document, according to the type.
fn preview<T: 'static>(path: &str, cx: &mut Context<T>) -> AnyElement {
    let thumbnail = ProjectState::global(cx).update(cx, |state, _| state.thumbnail(path));
    let Some((record, source)) = source_of(path, cx) else {
        return message(tr("The asset is no longer in the Content folder."));
    };
    match record.kind {
        AssetKind::Texture => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_3()
            .child(img(source).size_full().object_fit(ObjectFit::Contain))
            .into_any_element(),
        AssetKind::HdrTexture | AssetKind::Gltf | AssetKind::Splat | AssetKind::Material | AssetKind::MaterialInstance => match thumbnail {
            Some(file) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_3()
                .child(img(file).size_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            None => message(tr("Preview not available yet.")),
        },
        AssetKind::Shader
        | AssetKind::Effect
        | AssetKind::VectorField
        | AssetKind::AudioMixer
        | AssetKind::Scene
        | AssetKind::Terrain
        | AssetKind::Ui
        | AssetKind::UiTheme
        | AssetKind::Locale
        | AssetKind::AnimGraph
        | AssetKind::WeatherPreset
        | AssetKind::Climate
        | AssetKind::AiQuery
        | AssetKind::Actor
        | AssetKind::ProceduralGraph
        | AssetKind::AddonDocument
        | AssetKind::Script => source_view(&source),
        AssetKind::Font => message(tr("Font used by the game UI: themes and styles refer to it by path.")),
        AssetKind::MaterialFunction => source_view(&source),
        // The waveform editor has its own document.
        AssetKind::Audio => message(tr("Preview not available yet.")),
        AssetKind::Buffer => message(tr("Binary data used by a glTF scene.")),
    }
}

/// Information, actions and import settings.
fn details<T: 'static>(path: &str, cx: &mut Context<T>) -> AnyElement {
    let Some((record, source)) = source_of(path, cx) else {
        return message(tr("The asset is no longer in the Content folder."));
    };
    let kind = record.kind;
    let header = div()
        .flex()
        .items_center()
        .gap_3()
        .p_3()
        .border_b_1()
        .border_color(rgb(ui::BORDER))
        .child(super::content_browser::kind_icon_large(kind))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.))
                .child(div().text_base().child(project::file_name(&record.path).to_owned()))
                .child(div().text_xs().text_color(rgb(super::content_browser::kind_color(kind))).child(tr(project::kind_label(kind))))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("Content/{}", record.path))),
        );
    let state = ProjectState::global(cx).read(cx);
    let Some(open) = state.current.as_ref() else {
        return header.into_any_element();
    };
    let outputs = open.outputs(&record);
    let used_by = open.used_by(&record);
    let settings: Option<AnyElement> = match kind {
        AssetKind::Texture => Some(import_settings::texture_settings(open, &record)),
        AssetKind::Gltf => Some(import_settings::gltf_settings(open, &record)),
        AssetKind::Splat => Some(import_settings::splat_settings(&record)),
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .pb_3()
        .child(header)
        .child(div().p_3().child(actions(kind, &record.path, source)))
        .child(import_settings::info(tr("Size"), import_settings::mib(record.size)))
        .when(!outputs.is_empty(), |this| {
            this.child(import_settings::info(
                tr("Imported as"),
                outputs.iter().map(|(logical, size)| format!("{logical} ({})", import_settings::mib(*size))).collect::<Vec<_>>().join(", "),
            ))
        })
        .when(!used_by.is_empty(), |this| this.child(import_settings::info(tr("Used by"), used_by.join(", "))))
        .children(settings)
        .into_any_element()
}

/// The buttons of the asset type.
fn actions(kind: AssetKind, path: &str, source: PathBuf) -> impl IntoElement {
    let mut row = div().flex().gap_1().flex_wrap();
    let path_owned = path.to_owned();
    match kind {
        AssetKind::Scene => {
            let path = path_owned.clone();
            row = row.child(ui::tool_button("asset-open-level", tr("Open in Level"), false, move |_, _, cx| {
                open_scene_in_level(&path, cx);
            }));
        }
        AssetKind::Gltf | AssetKind::Splat => {
            let path = path_owned.clone();
            row = row.child(ui::tool_button("asset-place", tr("Place in Level"), false, move |_, _, cx| {
                let path = path.clone();
                Session::global(cx).update(cx, |session, cx| session.spawn_asset(path, None, None, cx));
                Workspace::global(cx).update(cx, |workspace, cx| workspace.focus_document(None, cx));
            }));
        }
        AssetKind::AudioMixer => {
            row = row.child(ui::tool_button("asset-open-mixer", tr("Open Audio Mixer"), false, |_, _, cx| {
                Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(super::PanelKind::AudioMixer, cx));
            }));
        }
        _ => {}
    }
    let reimport = path_owned.clone();
    row.child(ui::icon_button("asset-reimport", "restart", Some(tr("Reimport")), false, move |_, _, cx| {
        let path = reimport.clone();
        ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
    }))
    .child(ui::tool_button("asset-reveal", tr("Show in Explorer"), false, move |_, _, cx| cx.reveal_path(&source)))
}

/// The source of a text asset, read-only.
fn source_view(source: &std::path::Path) -> AnyElement {
    let text = match std::fs::read(source) {
        Ok(bytes) => {
            let truncated = bytes.len() > MAX_TEXT_BYTES;
            let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_TEXT_BYTES)]).into_owned();
            if truncated {
                text.push_str(&format!("\n\n… {}", tr("(truncated)")));
            }
            text
        }
        Err(err) => trf("Cannot read the file: {error}", &[("error", &err)]),
    };
    let lines = text.lines().enumerate().map(|(number, line)| {
        div()
            .flex()
            .gap_3()
            .child(div().w(px(36.)).flex_shrink_0().text_color(rgb(0x5a5a5a)).child(format!("{:>4}", number + 1)))
            .child(div().whitespace_nowrap().child(SharedString::from(line.replace('\t', "    "))))
    });
    div().p_2().text_xs().font_family(crate::settings::MONO_FONT).children(lines).into_any_element()
}

fn message(text: SharedString) -> AnyElement {
    div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}
