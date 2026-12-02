//! Asset Editor: gli asset aperti con un doppio click nel Content Browser,
//! una scheda per asset come gli editor di asset di Unreal. Ogni tipo ha la
//! sua vista:
//!
//! - texture: l'immagine grande, con le impostazioni d'import;
//! - glTF: la miniatura, "Place in Level" e le impostazioni d'import;
//! - shader, effetti, mixer audio, scene: il sorgente (testo) in sola lettura,
//!   più le azioni del tipo (Open in Level per le scene);
//! - suoni: Play / Stop.
//!
//! Le schede vivono dentro un solo pannello del dock (il pannello esiste una
//! volta sola, come gli altri): chiudere una scheda non chiude il pannello.

use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{AnyElement, App, Context, FocusHandle, ObjectFit, Render, SharedString, Window, div, img, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use oxide_project::AssetKind;
use std::path::PathBuf;

/// Oltre questa dimensione il sorgente non si mostra per intero.
const MAX_TEXT_BYTES: usize = 256 * 1024;

pub struct AssetEditorPanel {
    focus: FocusHandle,
    /// Percorsi (relativi a `Content`) degli asset aperti, nell'ordine delle schede.
    open: Vec<String>,
    active: usize,
}

impl AssetEditorPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self { focus: cx.focus_handle(), open: Vec::new(), active: 0 }
    }

    /// Le schede aperte e quella attiva (per la control API).
    pub fn tabs(&self) -> (&[String], Option<&str>) {
        (&self.open, self.open.get(self.active).map(String::as_str))
    }

    fn open_tab(&mut self, path: String, cx: &mut Context<Self>) {
        self.active = match self.open.iter().position(|open| *open == path) {
            Some(index) => index,
            None => {
                self.open.push(path);
                self.open.len() - 1
            }
        };
        cx.notify();
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.open.len() {
            self.open.remove(index);
            if self.active >= self.open.len() {
                self.active = self.open.len().saturating_sub(1);
            } else if index < self.active {
                self.active -= 1;
            }
            cx.notify();
        }
    }
}

/// Apre un asset in una scheda dell'Asset Editor e porta il pannello davanti.
pub fn open_asset(path: String, cx: &mut App) {
    let panel = cx.global::<super::Panels>().asset_editor.clone();
    panel.update(cx, |panel, cx| panel.open_tab(path, cx));
    Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(PanelKind::AssetEditor, cx));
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
        }
    })
    .detach();
}

panel_presentation!(AssetEditorPanel, PanelKind::AssetEditor);

impl BasePanel for AssetEditorPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::AssetEditor.name()
    }
}

impl Render for AssetEditorPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = ProjectState::global(cx);
        // Gli asset spariti dal Content (cancellati, rinominati) chiudono la scheda.
        let alive: Vec<String> = {
            let s = state.read(cx);
            self.open.iter().filter(|path| s.current.as_ref().is_some_and(|open| open.record(path).is_some())).cloned().collect()
        };
        if alive.len() != self.open.len() {
            self.open = alive;
            self.active = self.active.min(self.open.len().saturating_sub(1));
        }

        let mut strip = div().flex().items_end().gap_px().px_1().pt_1().bg(rgb(ui::HEADER_BG)).border_b_1().border_color(rgb(ui::BORDER));
        for (index, path) in self.open.iter().enumerate() {
            let kind = state.read(cx).current.as_ref().and_then(|open| open.record(path)).map(|record| record.kind);
            let active = index == self.active;
            strip = strip.child(
                div()
                    .id(("asset-tab", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(3.))
                    .rounded_t(px(4.))
                    .text_sm()
                    .cursor_pointer()
                    .bg(rgb(if active { ui::PANEL_BG } else { 0x262626 }))
                    .border_t_2()
                    .border_color(rgb(if active { kind.map_or(ui::ACCENT, super::content_browser::kind_color) } else { 0x262626 }))
                    .children(kind.map(|kind| super::content_browser::kind_icon_small(kind)))
                    .child(project::file_name(path).to_owned())
                    .child(
                        div()
                            .id(("asset-tab-close", index))
                            .px_1()
                            .rounded(px(3.))
                            .text_xs()
                            .text_color(rgb(ui::TEXT_DIM))
                            .hover(|this| this.bg(rgb(0x444444)))
                            .child("✕")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active = index;
                        cx.notify();
                    })),
            );
        }

        let body: AnyElement = match self.open.get(self.active).cloned() {
            None => div()
                .p_4()
                .text_sm()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("Double-click an asset in the Content Browser to open it here."))
                .into_any_element(),
            Some(path) => asset_view(&path, cx),
        };

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::AssetEditor))
            .when(!self.open.is_empty(), |this| this.child(strip))
            .child(div().id("asset-editor-body").flex_1().min_h(px(0.)).overflow_y_scroll().child(body))
    }
}

/// La vista di un asset, secondo il tipo.
fn asset_view(path: &str, cx: &mut Context<AssetEditorPanel>) -> AnyElement {
    let state = ProjectState::global(cx);
    let thumbnail = state.update(cx, |state, _| state.thumbnail(path));
    let s = state.read(cx);
    let Some(open) = s.current.as_ref() else {
        return div().into_any_element();
    };
    let Some(record) = open.record(path).cloned() else {
        return div().into_any_element();
    };
    let source: PathBuf = open.content_dir().join(&record.path);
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
                .flex_1()
                .min_w(px(0.))
                .child(div().text_base().child(project::file_name(&record.path).to_owned()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(super::content_browser::kind_color(kind)))
                        .child(tr(project::kind_label(kind))),
                )
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("Content/{} · {}", record.path, size_label(record.size)))),
        )
        .child(actions(kind, &record.path, source.clone(), cx));

    let content: AnyElement = match kind {
        AssetKind::Texture => {
            // L'immagine sorgente si mostra com'è (PNG, JPEG).
            div()
                .flex()
                .justify_center()
                .p_3()
                .bg(rgb(0x1b1b1b))
                .child(img(source.clone()).max_w_full().h(px(420.)).object_fit(ObjectFit::Contain))
                .into_any_element()
        }
        AssetKind::HdrTexture | AssetKind::Gltf => match thumbnail {
            Some(file) => div()
                .flex()
                .justify_center()
                .p_3()
                .bg(rgb(0x1b1b1b))
                .child(img(file).size(px(320.)).object_fit(ObjectFit::Contain))
                .into_any_element(),
            None => message(tr("Preview not available yet.")),
        },
        AssetKind::Shader
        | AssetKind::Effect
        | AssetKind::AudioMixer
        | AssetKind::Scene
        | AssetKind::Ui
        | AssetKind::UiTheme
        | AssetKind::Locale => source_view(&source),
        AssetKind::Font => message(tr("Font used by the game UI (themes and styles refer to it by path).")),
        AssetKind::Audio => message(tr("Use ▶ Play to listen to the sound. Drag it into the viewport to place an Audio Emitter.")),
        AssetKind::Buffer => message(tr("Binary data used by a glTF scene.")),
    };

    div().flex().flex_col().child(header).child(content).into_any_element()
}

/// I pulsanti del tipo di asset.
fn actions(kind: AssetKind, path: &str, source: PathBuf, cx: &mut Context<AssetEditorPanel>) -> impl IntoElement {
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
            }));
        }
        AssetKind::Audio => {
            let playing = crate::audio_preview::now_playing().is_some_and(|now| now.path == path_owned);
            if playing {
                // Ridisegna quando l'anteprima finisce da sola.
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
            }
            let path = path_owned.clone();
            let source = source.clone();
            row = row.child(ui::tool_button("asset-play", if playing { tr("■ Stop") } else { tr("▶ Play") }, playing, move |_, _, _| {
                crate::audio_preview::toggle(&path, source.clone());
            }));
        }
        AssetKind::AudioMixer => {
            row = row.child(ui::tool_button("asset-open-mixer", tr("Open Audio Mixer"), false, |_, _, cx| {
                Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(PanelKind::AudioMixer, cx));
            }));
        }
        AssetKind::Texture
        | AssetKind::HdrTexture
        | AssetKind::Shader
        | AssetKind::Effect
        | AssetKind::Buffer
        | AssetKind::Ui
        | AssetKind::UiTheme
        | AssetKind::Locale
        | AssetKind::Font => {}
    }
    let path = path_owned.clone();
    row = row.child(ui::tool_button("asset-import-settings", tr("Import Settings"), false, move |_, _, cx| {
        let path = path.clone();
        ProjectState::global(cx).update(cx, |state, cx| {
            state.selected = Some(path);
            cx.notify();
        });
        Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(PanelKind::ImportSettings, cx));
    }));
    row.child(ui::tool_button("asset-reveal", tr("Show in Explorer"), false, move |_, _, cx| cx.reveal_path(&source)))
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
    div()
        .p_2()
        .bg(rgb(ui::DARK_BG))
        .text_xs()
        .font_family(crate::settings::MONO_FONT)
        .children(lines)
        .into_any_element()
}

fn message(text: SharedString) -> AnyElement {
    div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element()
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}
