//! *File › New Scene*: an empty level, an empty large world, or the level of one of the
//! engine's templates with what it is made of (`[level]` in its `template.toml`, see
//! `oxide_devloop::template::add_level`).
//!
//! `scene.presets` and `scene.new` do the same from the CLI.

use crate::i18n::{tr, tr_dyn, trf};
use crate::log::Level;
use crate::project::{OpenWhenImported, ProjectState};
use crate::session::Session;
use crate::toasts::Toast;
use crate::workspace::titlebar;
use crate::workspace::unsaved::{Leaving, confirm_leaving};
use crate::{icons, ui};
use anyhow::{Context as _, Result};
use gpui::{
    App, AppContext as _, Bounds, Context, Global, IntoElement, ObjectFit, Render, ScrollHandle, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, div, img, prelude::*, px, rgb, size,
};
use gpui_component::Root;
use oxide_devloop::template;
use serde_json::{Value, json};
use std::path::PathBuf;

/// A level with a sky, its sun and a camera.
pub const EMPTY: &str = "empty";
/// The same, whose objects come and go around who looks.
pub const EMPTY_LARGE_WORLD: &str = "empty_large_world";

/// What a new level can start from.
#[derive(Clone, Debug)]
pub struct Preset {
    /// [`EMPTY`], [`EMPTY_LARGE_WORLD`] or the id of a template.
    pub id: String,
    pub name: SharedString,
    pub description: SharedString,
    pub preview: Option<PathBuf>,
    pub icon: &'static str,
}

impl Preset {
    /// It has a file from the start, with its assets.
    fn is_template(&self) -> bool {
        self.id != EMPTY && self.id != EMPTY_LARGE_WORLD
    }
}

/// The empty ones, then the templates that have a level for other projects.
pub fn presets() -> Result<Vec<Preset>> {
    let mut presets = vec![
        Preset {
            id: EMPTY.into(),
            name: tr("Empty"),
            description: tr("A sky, its sun and a camera. For a room, an arena, a menu: the whole level is always loaded."),
            preview: None,
            icon: "scene",
        },
        Preset {
            id: EMPTY_LARGE_WORLD.into(),
            name: tr("Empty Large World"),
            description: tr("A sky, its sun and a camera, for up to 8 × 8 km: what is around the player loads by itself, the rest is seen from afar."),
            preview: None,
            icon: "large-world",
        },
    ];
    let templates = template::engine_templates(&engine_root()?)?;
    presets.extend(template::level_presets(&templates).map(|(template, level)| Preset {
        id: template.id.clone(),
        name: tr_dyn(&level.name),
        description: tr_dyn(&level.description),
        preview: template.preview_path(),
        icon: "terrain",
    }));
    Ok(presets)
}

fn engine_root() -> Result<PathBuf> {
    template::engine_root().context("the OxideEngine folder is unknown")
}

/// `scene.presets`.
pub fn presets_json() -> Result<Value> {
    let presets: Vec<Value> = presets()?
        .iter()
        .map(|preset| json!({ "id": preset.id, "name": preset.name.to_string(), "description": preset.description.to_string() }))
        .collect();
    Ok(json!({ "presets": presets }))
}

/// Starts a level from a preset. An empty one replaces the open level right away, one of a
/// template is copied into the project and opens when its assets are imported; both ask first
/// for the changes that are not saved.
fn create(preset: Preset, cx: &mut App) {
    if !preset.is_template() {
        let large = preset.id == EMPTY_LARGE_WORLD;
        let start = move |cx: &mut App| Session::global(cx).update(cx, |session, cx| session.new_scene(large, cx));
        return confirm_leaving(Leaving::Level, start, cx);
    }
    let copy = match copy(&preset.id, cx) {
        Ok(copy) => copy,
        Err(error) => return failed(&error, cx),
    };
    log(Level::Info, trf("Adding the level {name}", &[("name", &preset.name)]), cx);
    cx.spawn(async move |cx| {
        let added = cx.background_executor().spawn(async move { copy() }).await;
        cx.update(|cx| match added {
            Ok(path) => {
                Toast::info(trf("{name} is being added", &[("name", &preset.name)]))
                    .text(tr("The level opens when its assets are ready. The first time it can take some minutes."))
                    .show(cx);
                added_to_project(path, true, cx);
            }
            Err(error) => failed(&error, cx),
        });
    })
    .detach();
}

/// The work of adding the level of a template, for another thread: it replies with the path
/// of the level in the Content. Then [`added_to_project`].
pub fn copy(id: &str, cx: &App) -> Result<impl FnOnce() -> Result<String> + Send + 'static> {
    let project = ProjectState::global(cx).read(cx).current.as_ref().context(tr("No project open"))?.project.clone();
    let (root, id) = (engine_root()?, id.to_owned());
    Ok(move || template::add_level(&root, &id, &project))
}

/// The files of a new level are there: their import, then the level opens. With `ask` the
/// changes of the level that is open are asked about.
pub fn added_to_project(path: String, ask: bool, cx: &mut App) {
    ProjectState::global(cx).update(cx, |state, cx| {
        state.open_when_imported = Some(OpenWhenImported { path: path.clone(), ask });
        state.import_all(trf("New {path}", &[("path", &path)]), cx);
    });
}

fn failed(error: &anyhow::Error, cx: &mut App) {
    let error = format!("{error:#}");
    log(Level::Error, trf("The level was not added: {error}", &[("error", &error)]), cx);
    Toast::error(tr("The level was not added")).text(error).show_log().show(cx);
}

fn log(level: Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

struct OpenNewScene(WindowHandle<Root>);
impl Global for OpenNewScene {}

/// Width of a card, and height of its picture.
const CARD: (f32, f32) = (330., 150.);

/// Opens the window.
pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenNewScene>().map(|open| open.0)
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let presets = match presets() {
        Ok(presets) => presets,
        Err(error) => return failed(&error, cx),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(CARD.0 * 2. + 44.), px(620.)), cx))),
        titlebar: Some(TitlebarOptions { title: Some(tr("New Scene")), appears_transparent: true, ..Default::default() }),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let content = cx.new(|_| NewSceneView { chosen: presets[0].id.clone(), presets, scroll: ScrollHandle::new() });
        cx.new(|cx| Root::new(content, window, cx))
    });
    match opened {
        Ok(handle) => cx.set_global(OpenNewScene(handle)),
        Err(error) => failed(&error, cx),
    }
}

/// The window, for `editor.screenshot window=new_scene`.
pub fn hwnd(cx: &mut App) -> Option<isize> {
    let handle = cx.try_global::<OpenNewScene>()?.0;
    handle.update(cx, |_, window, _| crate::win32::hwnd_of(window)).ok().flatten()
}

struct NewSceneView {
    presets: Vec<Preset>,
    /// The id of the one chosen.
    chosen: String,
    scroll: ScrollHandle,
}

impl NewSceneView {
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preset) = self.presets.iter().find(|preset| preset.id == self.chosen).cloned() else { return };
        window.remove_window();
        cx.defer(move |cx| create(preset, cx));
    }

    /// The next one, or the one before, with the arrows.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let now = self.presets.iter().position(|preset| preset.id == self.chosen).unwrap_or(0);
        self.chosen = self.presets[now.saturating_add_signed(by).min(self.presets.len() - 1)].id.clone();
        cx.notify();
    }

    fn card(&self, index: usize, preset: &Preset, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let selected = preset.id == self.chosen;
        let id = preset.id.clone();
        let picture = div().w_full().h(px(CARD.1)).flex().items_center().justify_center().bg(rgb(0x1a1a1a)).overflow_hidden().child(match &preset.preview {
            Some(file) => img(file.clone()).size_full().object_fit(ObjectFit::Cover).into_any_element(),
            None => icons::icon(preset.icon, icons::SCENE_COLOR, 48.).into_any_element(),
        });
        div()
            .id(("new-scene", index))
            .w(px(CARD.0))
            .flex()
            .flex_col()
            .rounded(px(5.))
            .overflow_hidden()
            .border_1()
            .cursor_pointer()
            .border_color(rgb(if selected { crate::create_asset::GREEN } else { 0x333333 }))
            .bg(rgb(if selected { 0x1f3527 } else { 0x2a2a2a }))
            .when(!selected, |this| this.hover(|this| this.bg(rgb(0x343434))))
            .child(picture)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icons::icon(preset.icon, icons::SCENE_COLOR, 14.))
                            .child(div().text_sm().font_weight(gpui::FontWeight::SEMIBOLD).child(preset.name.clone())),
                    )
                    .child(div().h(px(48.)).text_xs().text_color(rgb(0xa0a0a0)).child(preset.description.clone())),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                this.chosen = id.clone();
                cx.notify();
                if event.click_count() >= 2 {
                    this.confirm(window, cx);
                }
            }))
    }
}

impl Render for NewSceneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let cards: Vec<_> = self.presets.iter().enumerate().map(|(index, preset)| self.card(index, preset, cx).into_any_element()).collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .font_family(crate::settings::ui_font(cx))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "escape" => window.remove_window(),
                "enter" => this.confirm(window, cx),
                "left" => this.step(-1, cx),
                "right" => this.step(1, cx),
                "up" => this.step(-2, cx),
                "down" => this.step(2, cx),
                _ => {}
            }))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(titlebar::ROW_HEIGHT))
                    .bg(rgb(0x151515))
                    .child(div().pl_3().text_sm().child(tr("New Scene")))
                    .child(titlebar::drag_area("new-scene-drag"))
                    .child(titlebar::window_controls(window)),
            )
            .child(ui::scroll_column("new-scene-cards", &self.scroll, |this| {
                this.p_4().child(div().flex().flex_wrap().gap_3().children(cards))
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(rgb(ui::BORDER))
                    .bg(rgb(ui::HEADER_BG))
                    .child(ui::tool_button("new-scene-cancel", tr("Cancel"), false, |_, window, _| window.remove_window()).text_sm().px_4().py(px(5.)))
                    .child(
                        div()
                            .id("new-scene-confirm")
                            .px_4()
                            .py(px(5.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .bg(rgb(crate::create_asset::GREEN))
                            .hover(|this| this.bg(rgb(0x3aa75d)))
                            .tooltip(ui::tooltip(tr("Start the new level (Enter)")))
                            .child(tr("Create"))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four of the engine, in the order they are shown.
    #[test]
    fn a_scene_starts_from_a_preset() {
        let presets = presets().unwrap();
        let ids: Vec<&str> = presets.iter().map(|preset| preset.id.as_str()).collect();
        assert_eq!(ids, [EMPTY, EMPTY_LARGE_WORLD, "landscape", "large_world"]);
        for preset in &presets {
            assert!(!preset.name.is_empty() && !preset.description.is_empty(), "{}", preset.id);
            assert_eq!(preset.preview.is_some(), preset.is_template(), "{}", preset.id);
        }
    }
}
