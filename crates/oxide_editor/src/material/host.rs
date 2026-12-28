//! The desktop editor as the host of the Materia Editor: the files of the project, the
//! game that draws the preview, the preferences, the Win32 eyedropper.

use crate::actions;
use crate::panels::content_browser::DraggedAsset;
use crate::project::ProjectState;
use crate::session::Session;
use crate::settings::{self, Settings};
use crate::ui;
use crate::win32;
use crate::workspace::Workspace;
use gpui::{AnyElement, App, Context, Div, InteractiveElement as _, SharedString, Stateful, Styled as _, Subscription, Task, rgb};
use oxide_materia::MaterialEditor;
use oxide_materia::document::Document;
use oxide_materia::editor::accepts_drop;
use oxide_materia::host::{Eyedropper, Host, PickAsset, Picking};
use oxide_project::AssetKind;
use oxide_protocol::material::{self as protocol, PreviewParams, PreviewReply, SetLive};
use oxide_render::material_graph::core::MaterialGraph;

pub struct EditorHost;

impl Host for EditorHost {
    fn save(&self, document: &mut Document, cx: &mut App) -> Result<(), String> {
        document.save().map_err(|error| error.to_string())?;
        // The project watcher reimports the file and the game reloads it.
        let path = document.path.clone();
        ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
        Ok(())
    }

    fn set_dirty(&self, path: &str, dirty: bool, cx: &mut App) {
        super::set_dirty(path, dirty, cx);
    }

    fn functions(&self, cx: &App) -> Vec<(String, String)> {
        let state = ProjectState::global(cx).read(cx);
        let Some(open) = state.current.as_ref() else { return Vec::new() };
        let content = open.content_dir();
        open.db
            .assets
            .values()
            .filter(|record| record.kind == AssetKind::MaterialFunction)
            .map(|record| {
                let description = std::fs::read_to_string(content.join(&record.path))
                    .ok()
                    .and_then(|text| MaterialGraph::from_ron(&text).ok())
                    .map(|graph| graph.description)
                    .unwrap_or_default();
                (record.path.clone(), description)
            })
            .collect()
    }

    fn open(&self, path: String, cx: &mut App) {
        Workspace::global(cx).update(cx, |workspace, cx| {
            workspace.open_asset_document(path, cx);
        });
    }

    fn asset_field(&self, id: SharedString, current: &str, kinds: Vec<AssetKind>, pick: PickAsset, cx: &mut App) -> AnyElement {
        crate::asset_picker::field(id, current, kinds, move |path, window, cx| pick(path, window, cx), cx)
    }

    /// Textures (and material functions) from the Content Browser.
    fn drop_target(&self, canvas: Stateful<Div>, cx: &mut Context<MaterialEditor>) -> Stateful<Div> {
        canvas
            .drag_over::<DraggedAsset>(|style, asset, _, _| {
                let color = if accepts_drop(asset.kind) { ui::ACCENT } else { ui::ERROR };
                style.border_2().border_color(rgb(color)).bg(ui::with_alpha(color, 0.08))
            })
            .on_drop(cx.listener(|this, asset: &DraggedAsset, window, cx| {
                let at = this.to_graph(window.mouse_position());
                let _ = this.drop_asset(&asset.path, asset.kind, &asset.label, at, cx);
                this.focus.focus(window, cx);
            }))
    }

    fn watch(&self, cx: &mut Context<MaterialEditor>) -> Vec<Subscription> {
        let project = ProjectState::global(cx);
        let session = Session::global(cx);
        vec![
            cx.observe(&project, |this, _, cx| this.files_changed(cx)),
            cx.observe(&session, |this, session, cx| {
                let connected = session.read(cx).client().is_some();
                this.game_changed(connected, cx);
            }),
        ]
    }

    fn preview(&self, params: PreviewParams, cx: &App) -> Option<Task<anyhow::Result<PreviewReply>>> {
        let client = Session::global(cx).read(cx).client()?;
        Some(cx.background_executor().spawn(async move {
            let value = client.call(protocol::methods::PREVIEW, Some(serde_json::to_value(&params)?))?;
            Ok(serde_json::from_value(value)?)
        }))
    }

    fn set_live(&self, request: SetLive, cx: &App) -> Option<Task<anyhow::Result<()>>> {
        let client = Session::global(cx).read(cx).client()?;
        Some(cx.background_executor().spawn(async move { client.call(protocol::methods::SET_LIVE, Some(serde_json::to_value(&request)?)).map(|_| ()) }))
    }

    fn has_level(&self) -> bool {
        true
    }

    fn apply_to_selection(&self, path: &str, cx: &mut App) -> bool {
        let selection = Session::global(cx).read(cx).selection.clone();
        if selection.is_empty() {
            return false;
        }
        Session::global(cx).update(cx, |session, cx| {
            for entity in selection {
                session.assign_material(entity, path.to_owned(), cx);
            }
        });
        true
    }

    fn node_previews(&self, cx: &App) -> bool {
        Settings::global(cx).material_node_previews
    }

    fn set_node_previews(&self, on: bool, cx: &mut App) {
        settings::update(cx, |settings| settings.material_node_previews = on);
    }

    fn recent_colors(&self, cx: &App) -> Vec<[f32; 4]> {
        Settings::global(cx).recent_colors.clone()
    }

    fn remember_color(&self, color: [f32; 4], replacing: Option<[f32; 4]>, cx: &mut App) {
        settings::remember_color(color, replacing, cx);
    }

    fn set_label_width(&self, width: f32, cx: &mut App) {
        settings::update(cx, |settings| settings.property_label_width = width);
    }

    fn shortcut(&self, command: &str, cx: &App) -> Option<String> {
        let key = actions::find(command).and_then(|command| actions::keystroke_for(command, cx))?;
        Some(crate::workspace::display_keystroke(&key).to_string())
    }

    fn key_down(&self, key: char) -> bool {
        win32::key_down(key)
    }

    fn eyedropper(&self) -> Option<&'static dyn Eyedropper> {
        Some(&ScreenEyedropper)
    }

    fn warn(&self, text: String, cx: &mut App) {
        crate::toasts::Toast::warning(text).show(cx);
    }
}

/// A click anywhere on the screen, the level in the viewport included.
struct ScreenEyedropper;

impl Eyedropper for ScreenEyedropper {
    fn start(&self) {
        win32::eyedropper::start();
    }

    fn poll(&self) -> Picking {
        let outcome = win32::eyedropper::poll();
        if win32::escape_down() {
            return Picking::Cancelled;
        }
        match outcome {
            win32::eyedropper::Outcome::Cancelled => Picking::Cancelled,
            win32::eyedropper::Outcome::Picked(x, y) => Picking::Picked(win32::screen_pixel(x, y)),
            win32::eyedropper::Outcome::Waiting => Picking::Waiting(win32::cursor_position().and_then(|(x, y)| win32::screen_pixel(x, y))),
        }
    }

    fn stop(&self, force: bool) -> bool {
        win32::eyedropper::stop(force)
    }
}
