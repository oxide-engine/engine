//! I pannelli dei documenti degli asset, come gli editor di asset di Unreal.
//!
//! Un doppio click nel Content Browser apre un documento (una scheda di
//! primo livello accanto alla scena, vedi `workspace::documents`) con un
//! dock suo: **Preview** (l'immagine, la miniatura, il sorgente o l'audio) e
//! **Details** (informazioni, azioni e impostazioni d'import). A differenza
//! degli altri pannelli, che esistono una volta sola, questi si creano per
//! ogni documento; il layout del dock si ricorda per tipo di asset.

use super::import_settings;
use crate::i18n::{tr, trf};
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, ObjectFit, Render, SharedString,
    Window, div, img, prelude::*, px, rgb,
};
use gpui_component::dock::{BasePanel, DockArea, DockAreaState, DockLayout, PanelEvent, panel_handle, register_panel};
use oxide_project::AssetKind;
use std::cell::RefCell;
use std::path::PathBuf;

/// Oltre questa dimensione il sorgente non si mostra per intero.
const MAX_TEXT_BYTES: usize = 256 * 1024;

pub const PREVIEW_NAME: &str = "oxide.asset_preview";
pub const DETAILS_NAME: &str = "oxide.asset_details";

thread_local! {
    /// L'asset del documento che si sta costruendo: il dock ricostruisce i
    /// pannelli dal layout salvato solo per nome, e il nome vale per tutti
    /// gli asset del tipo.
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Registra i costruttori dei pannelli per i layout salvati.
pub fn register(cx: &mut App) {
    super::anim_document::register(cx);
    register_panel(cx, PREVIEW_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AssetPreviewPanel::new(path, cx)))
    });
    register_panel(cx, DETAILS_NAME, |_, _, cx| {
        let path = BUILDING.with(|building| building.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AssetDetailsPanel::new(path, cx)))
    });
}

/// Riempie il dock di un documento: il layout salvato per il tipo, se c'è,
/// altrimenti Preview a sinistra e Details a destra.
pub fn fill_area(area: &Entity<DockArea>, path: &str, kind: AssetKind, window: &mut Window, cx: &mut App) {
    // Macchine a stati e glTF con clip: l'editor delle animazioni.
    if super::anim_document::handles(path, kind, cx) {
        let details = panel_handle(cx.new(|cx| AssetDetailsPanel::new(path.to_owned(), cx)));
        super::anim_document::fill_area(area, path, details, window, cx);
        return;
    }
    let saved = crate::settings::Settings::global(cx)
        .document_layouts
        .get(project::kind_key(kind))
        .and_then(|value| serde_json::from_value::<DockAreaState>(value.clone()).ok());
    BUILDING.with(|building| *building.borrow_mut() = Some(path.to_owned()));
    let loaded = saved.is_some_and(|state| area.update(cx, |area, cx| area.load(state, window, cx)).is_ok());
    if !loaded {
        let preview = panel_handle(cx.new(|cx| AssetPreviewPanel::new(path.to_owned(), cx)));
        let details = panel_handle(cx.new(|cx| AssetDetailsPanel::new(path.to_owned(), cx)));
        let layout = DockLayout::h_split()
            .child(DockLayout::tabs().panel_view(preview, cx), None)
            .child(DockLayout::tabs().panel_view(details, cx), Some(px(380.)));
        area.update(cx, |area, cx| area.set_center(layout, window, cx));
    }
    BUILDING.with(|building| *building.borrow_mut() = None);
}

/// Ricorda il layout del dock di un documento per il suo tipo di asset.
pub fn remember_layout(area: &Entity<DockArea>, kind: AssetKind, cx: &mut App) {
    let state = area.read(cx).dump(cx);
    if let Ok(value) = serde_json::to_value(state) {
        // Il layout degli editor di animazione resta quello di default (e non
        // deve finire sui glTF senza clip).
        if super::anim_document::is_anim_layout(&value) {
            return;
        }
        crate::settings::update(cx, |settings| {
            settings.document_layouts.insert(project::kind_key(kind).to_owned(), value);
        });
    }
}

/// Apre una scena del Content nel livello, come il doppio click su una mappa
/// in Unreal. Con modifiche non salvate chiede prima conferma.
pub fn open_scene_in_level(path: &str, window: &mut Window, cx: &mut App) {
    let Some(file) = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(path)) else {
        return;
    };
    let session = Session::global(cx);
    if !session.read(cx).has_unsaved_changes() {
        session.update(cx, |session, cx| session.load_scene(file, cx));
        Workspace::global(cx).update(cx, |workspace, cx| workspace.focus_document(None, cx));
        return;
    }
    let name = project::file_name(path).to_owned();
    let answer = window.prompt(
        gpui::PromptLevel::Warning,
        &tr("The current scene has unsaved changes."),
        Some(&trf("Open {name} and discard them?", &[("name", &name)])),
        &[gpui::PromptButton::ok(tr("Discard and Open")), gpui::PromptButton::cancel(tr("Cancel"))],
        cx,
    );
    cx.spawn(async move |cx| {
        if answer.await == Ok(0) {
            let _ = session.update(cx, |session, cx| session.load_scene(file, cx));
            let _ = cx.update(|cx| Workspace::global(cx).update(cx, |workspace, cx| workspace.focus_document(None, cx)));
        }
    })
    .detach();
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

            // Un documento tiene sempre i suoi pannelli: si chiude il documento.
            fn closable(&self, _: &App) -> bool {
                false
            }
        }
    };
}

pub struct AssetPreviewPanel {
    focus: FocusHandle,
    path: String,
}

impl AssetPreviewPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), path }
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = preview(&self.path, cx);
        div()
            .track_focus(&self.focus)
            .id("asset-preview")
            .size_full()
            .overflow_y_scroll()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(content)
    }
}

impl Render for AssetDetailsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = details(&self.path, cx);
        div()
            .track_focus(&self.focus)
            .id("asset-details")
            .size_full()
            .overflow_y_scroll()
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

/// La parte grande del documento, secondo il tipo.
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
        AssetKind::HdrTexture | AssetKind::Gltf => match thumbnail {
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
        AssetKind::Shader | AssetKind::Effect | AssetKind::AudioMixer | AssetKind::Scene | AssetKind::AnimGraph => source_view(&source),
        AssetKind::Audio => {
            let playing = crate::audio_preview::now_playing().is_some_and(|now| now.path == record.path);
            if playing {
                // Ridisegna quando l'anteprima finisce da sola.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }
            let path = record.path.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_size(px(72.)).text_color(rgb(super::content_browser::kind_color(AssetKind::Audio))).child("♪"))
                .child(ui::tool_button("asset-preview-play", if playing { tr("■ Stop") } else { tr("▶ Play") }, playing, move |_, _, _| {
                    crate::audio_preview::toggle(&path, source.clone());
                }))
                .into_any_element()
        }
        AssetKind::Buffer => message(tr("Binary data used by a glTF scene.")),
    }
}

/// Informazioni, azioni e impostazioni d'import.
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
        _ => None,
    };
    div()
        .flex()
        .flex_col()
        .pb_3()
        .child(header)
        .child(div().p_3().child(actions(kind, &record.path, source)))
        .child(import_settings::info(tr("Size"), import_settings::mib(record.size)))
        .child(import_settings::info(tr("GUID"), record.guid.to_string()))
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

/// I pulsanti del tipo di asset.
fn actions(kind: AssetKind, path: &str, source: PathBuf) -> impl IntoElement {
    let mut row = div().flex().gap_1().flex_wrap();
    let path_owned = path.to_owned();
    match kind {
        AssetKind::Scene => {
            let path = path_owned.clone();
            row = row.child(ui::tool_button("asset-open-level", tr("Open in Level"), false, move |_, window, cx| {
                open_scene_in_level(&path, window, cx);
            }));
        }
        AssetKind::Gltf => {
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
    row.child(ui::tool_button("asset-reimport", tr("⟳ Reimport"), false, move |_, _, cx| {
        let path = reimport.clone();
        ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
    }))
    .child(ui::tool_button("asset-reveal", tr("Show in Explorer"), false, move |_, _, cx| cx.reveal_path(&source)))
}

/// Il sorgente di un asset di testo, in sola lettura.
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
