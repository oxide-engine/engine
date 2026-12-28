//! A material on the canvas of a page: it turns slowly by itself, and with the pointer
//! when it is dragged.

use crate::PAUSED;
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use oxide_protocol::material::{MaterialState, PreviewParams};
use oxide_render::material_graph::preview::MaterialPreview;
use oxide_render::material_graph::preview_desk::PreviewDesk;
use serde::Deserialize;
use wasm_bindgen::JsValue;

/// Degrees for a pixel of drag, as in the editor.
const TURN: f32 = 0.4;
/// Degrees in a second, until somebody takes it.
const DRIFT: f32 = 8.0;
/// Frames drawn with the material ready before the page is told: the first ones may
/// still have the grey of the mesh without material.
const SETTLE: u32 = 4;

#[derive(Deserialize, Resource)]
pub struct Options {
    /// The CSS selector of the canvas.
    pub canvas: String,
    /// The text of the `.oxmat`.
    pub material: String,
    /// The address of the folder its textures and functions are read from.
    pub base: String,
    /// `sphere`, `cube`, `plane`, `cylinder`.
    #[serde(default)]
    pub mesh: String,
}

/// Whom to tell, once.
struct Page {
    ready: Option<js_sys::Function>,
    failed: Option<js_sys::Function>,
    told: bool,
}

#[derive(Resource)]
struct View {
    yaw: f32,
    pitch: f32,
    distance: f32,
    drifting: bool,
    ready_frames: u32,
}

pub fn build(app: &mut App, options: Options, ready: Option<js_sys::Function>, failed: Option<js_sys::Function>) {
    app.insert_resource(options)
        .insert_resource(View { yaw: 25.0, pitch: 12.0, distance: 2.6, drifting: true, ready_frames: 0 })
        .insert_non_send(Page { ready, failed, told: false })
        .add_systems(Startup, |mut preview: ResMut<MaterialPreview>| preview.on_screen = true)
        .add_systems(Update, (turn, show).chain());
}

fn turn(mut view: ResMut<View>, buttons: Res<ButtonInput<MouseButton>>, motion: Res<AccumulatedMouseMotion>, time: Res<Time>) {
    if buttons.pressed(MouseButton::Left) {
        if motion.delta != Vec2::ZERO {
            view.drifting = false;
        }
        view.yaw -= motion.delta.x * TURN;
        view.pitch = (view.pitch + motion.delta.y * TURN).clamp(-85.0, 85.0);
    } else if view.drifting {
        view.yaw += DRIFT * time.delta_secs().min(0.1);
    }
}

fn show(options: Res<Options>, mut view: ResMut<View>, mut desk: PreviewDesk, mut page: NonSendMut<Page>) {
    // Asked even out of sight: a preview nobody asks for is taken down.
    if desk.still() != PAUSED.get() {
        desk.set_still(PAUSED.get());
    }
    let reply = desk.answer(&PreviewParams {
        graph: Some(options.material.clone()),
        mesh: options.mesh.clone(),
        yaw: view.yaw,
        pitch: view.pitch,
        distance: view.distance,
        skip_thumbnails: true,
        session: "page".to_owned(),
        instance: None,
        material: None,
        size: 64,
        unlit: false,
        nodes: Vec::new(),
        thumbnail_size: 32,
        have_frame: 0,
        have_thumbnails: 0,
    });
    let problem = match reply {
        Ok(reply) if reply.status.state == MaterialState::Failed => reply.status.error.or_else(|| reply.status.diagnostics.into_iter().find(|d| d.error).map(|d| d.message)),
        Ok(reply) => {
            if reply.status.state == MaterialState::Ready && !page.told && desk.drawn() {
                view.ready_frames += 1;
                if view.ready_frames > SETTLE {
                    page.told = true;
                    if let Some(ready) = page.ready.take() {
                        let _ = ready.call0(&JsValue::NULL);
                    }
                }
            }
            None
        }
        Err(problem) => Some(problem),
    };
    if let Some(problem) = problem
        && let Some(failed) = page.failed.take()
    {
        let _ = failed.call1(&JsValue::NULL, &JsValue::from_str(&problem));
    }
}
