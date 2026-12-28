//! A live graph material in a web page: Bevy with the graph materials of the engine and
//! the studio of the Materia Editor's preview, and nothing else.
//!
//! Two ways to use it, and a page chooses one:
//!
//! - [`start`]: the material on the canvas of the page, turned by dragging;
//! - [`serve`] and [`ask`]: the pictures for the editor (`oxide_materia_web`), with the
//!   requests and the replies of `oxide.material.preview`, as between editor and game.
//!
//! `web-materia/README.md` has the contract with the page.

#![cfg(target_arch = "wasm32")]

mod desk;
mod show;

use bevy::a11y::AccessibilityPlugin;
use bevy::app::{PanicHandlerPlugin, TaskPoolPlugin};
use bevy::asset::AssetMetaCheck;
use bevy::camera::CameraPlugin;
use bevy::core_pipeline::CorePipelinePlugin;
use bevy::diagnostic::FrameCountPlugin;
use bevy::gizmos::GizmoPlugin;
use bevy::input::InputPlugin;
use bevy::light::LightPlugin;
use bevy::log::{Level, LogPlugin};
use bevy::mesh::MeshPlugin;
use bevy::pbr::PbrPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::{Backends, RenderCreation, WgpuSettings};
use bevy::time::TimePlugin;
use bevy::winit::WinitPlugin;
use oxide_render::material_graph::MaterialStudioPlugin;
use std::cell::Cell;
use wasm_bindgen::prelude::*;

pub use desk::ask;

thread_local! {
    /// The page is out of sight: nothing is drawn.
    static PAUSED: Cell<bool> = const { Cell::new(false) };
}

/// The material is out of the visible part of the page.
#[wasm_bindgen]
pub fn pause() {
    PAUSED.set(true);
}

#[wasm_bindgen]
pub fn resume() {
    PAUSED.set(false);
}

/// Shows a material on a canvas. `options` is an object with what [`show::Options`] says
/// and two functions: `onReady()`, called at the first picture, and `onError(sentence)`,
/// if there will be none.
#[wasm_bindgen]
pub fn start(options: JsValue) -> Result<(), JsValue> {
    let call = |name: &str| js_sys::Reflect::get(&options, &name.into()).ok().and_then(|value| value.dyn_into::<js_sys::Function>().ok());
    let (ready, failed) = (call("onReady"), call("onError"));
    let text = js_sys::JSON::stringify(&options)?;
    let options: show::Options = serde_json::from_str(&String::from(text)).map_err(|error| JsValue::from_str(&error.to_string()))?;
    let mut app = studio(&options.canvas, &options.base);
    show::build(&mut app, options, ready, failed);
    app.run();
    Ok(())
}

/// Draws the pictures the editor asks for with [`ask`]. The canvas is not seen: a browser
/// draws only pages that have one.
#[wasm_bindgen]
pub fn serve(canvas: &str, base: &str) {
    let mut app = studio(canvas, base);
    desk::build(&mut app);
    app.run();
}

/// Bevy on a canvas of the page, with the graph materials. The textures come from `base`.
///
/// The plugins one by one, and not `DefaultPlugins`: what is not named is not in the
/// program, and the reader does not download it.
fn studio(canvas: &str, base: &str) -> App {
    let window = Window {
        canvas: Some(canvas.to_owned()),
        fit_canvas_to_parent: true,
        // The wheel and the keys stay with the page.
        prevent_default_event_handling: false,
        // Taking the focus at the start would scroll the page down to here.
        focused: false,
        ..default()
    };
    let gpu = WgpuSettings { backends: Some(Backends::BROWSER_WEBGPU), ..default() };
    let mut app = App::new();
    app.add_plugins((
        PanicHandlerPlugin,
        LogPlugin { level: Level::WARN, ..default() },
        TaskPoolPlugin::default(),
        FrameCountPlugin,
        TimePlugin,
        TransformPlugin,
        InputPlugin,
    ))
    .add_plugins((
        WindowPlugin { primary_window: Some(window), ..default() },
        AccessibilityPlugin,
        AssetPlugin { file_path: base.trim_end_matches('/').to_owned(), meta_check: AssetMetaCheck::Never, ..default() },
        WinitPlugin::default(),
        RenderPlugin { render_creation: RenderCreation::Automatic(Box::new(gpu)), ..default() },
        ImagePlugin::default(),
        MeshPlugin,
        CameraPlugin,
        // Nothing draws gizmos, but the lights have some and look for them.
        GizmoPlugin,
        LightPlugin,
        CorePipelinePlugin,
        // No models here, so nobody to ask for the materials of a glTF.
        PbrPlugin { gltf_enable_standard_materials: false, ..default() },
    ))
    .add_plugins(MaterialStudioPlugin);
    app
}
