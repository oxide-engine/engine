//! Strumenti dell'editor che vivono nel mondo di gioco: camera a volo libero,
//! selezione e picking, gizmo. Attivi solo quando il gioco gira dentro l'editor.
//!
//! Il viewport è una finestra nativa di questo processo, quindi i click e i
//! tasti premuti sopra il viewport arrivano a Bevy, non all'editor. Per
//! questo il picking e il gizmo stanno qui; l'editor scopre cosa è successo
//! con `oxide.editor.poll`.

use bevy::prelude::*;
use bevy::remote::{BrpResult, RemotePlugin};
use oxide_protocol::{EditorPoll, GizmoMode, PickRequest, PickResult, Selection, Simulation, TransformData, TransformEdit, methods};
use serde_json::Value;

mod camera;
mod gizmo;
mod picking;

pub use camera::EditorCamera;

/// Entità dell'editor (camera, aiuti visivi): l'outliner non le mostra e le
/// scene non le salvano.
#[derive(Component, Reflect, Default, Clone, Copy)]
#[reflect(Component, Default)]
pub struct EditorOnly;

/// Stato dell'editor lato runtime.
#[derive(Resource, Default)]
pub struct EditorState {
    pub selected: Option<Entity>,
    pub selection_revision: u64,
    pub gizmo_mode: GizmoMode,
    /// Modifiche fatte col gizmo che l'editor non ha ancora letto.
    pub pending_edits: Vec<TransformEdit>,
    pub world_revision: u64,
}

impl EditorState {
    pub fn select(&mut self, entity: Option<Entity>) {
        if self.selected != entity {
            self.selected = entity;
            self.selection_revision += 1;
        }
    }
}

pub struct EditorToolsPlugin;

impl Plugin for EditorToolsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<EditorState>()
            .add_plugins(gizmo::plugin)
            .add_systems(Startup, pause_simulation)
            .add_systems(PostStartup, camera::spawn_editor_camera)
            .add_systems(
                Update,
                (
                    camera::keep_game_cameras_inactive,
                    camera::fly,
                    (gizmo::interact, picking::click_to_select).chain().after(camera::fly),
                    drop_dead_selection,
                    track_world_revision,
                ),
            )
            .add_systems(PostUpdate, gizmo::draw.after(TransformSystems::Propagate));
    }
}

/// Nell'editor il gioco parte fermo, come in Unreal: si preme Play per farlo girare.
fn pause_simulation(mut time: ResMut<Time<Virtual>>) {
    time.pause();
}

fn drop_dead_selection(mut state: ResMut<EditorState>, entities: Query<(), With<Transform>>) {
    if let Some(entity) = state.selected
        && entities.get(entity).is_err()
    {
        state.select(None);
    }
}

/// L'editor rilegge l'outliner solo quando questo contatore cambia.
fn track_world_revision(
    mut state: ResMut<EditorState>,
    added: Query<(), (Added<Transform>, Without<EditorOnly>)>,
    renamed: Query<(), (Changed<Name>, Without<EditorOnly>)>,
    reparented: Query<(), Changed<ChildOf>>,
    mut removed: RemovedComponents<Transform>,
    mut unparented: RemovedComponents<ChildOf>,
) {
    let changed = !added.is_empty()
        || !renamed.is_empty()
        || !reparented.is_empty()
        || removed.read().count() > 0
        || unparented.read().count() > 0;
    if changed {
        state.world_revision += 1;
    }
}

pub fn register_methods(remote: RemotePlugin) -> RemotePlugin {
    remote
        .with_method_main(methods::PICK, pick)
        .with_method_main(methods::EDITOR_SELECT, select)
        .with_method_main(methods::EDITOR_POLL, poll)
        .with_method_main(methods::GIZMO_SET_MODE, set_gizmo_mode)
        .with_method_main(methods::SIMULATION_SET, set_simulation)
}

fn editor_state(state: Option<ResMut<EditorState>>) -> Result<ResMut<EditorState>, bevy::remote::BrpError> {
    state.ok_or_else(|| crate::internal_error("strumenti dell'editor non attivi"))
}

fn to_json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| crate::internal_error(err.to_string()))
}

fn pick(
    In(params): In<Option<Value>>,
    state: Option<ResMut<EditorState>>,
    mut picker: picking::Picker,
) -> BrpResult {
    let request: PickRequest = crate::parse_params(params)?;
    let mut state = editor_state(state)?;
    let hit = picker.pick(Vec2::new(request.x, request.y));
    state.select(hit);
    to_json(PickResult {
        entity: hit.map(Entity::to_bits),
    })
}

fn select(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>, entities: Query<(), With<Transform>>) -> BrpResult {
    let selection: Selection = crate::parse_params(params)?;
    let mut state = editor_state(state)?;
    let entity = selection
        .entity
        .and_then(Entity::try_from_bits)
        .filter(|entity| entities.get(*entity).is_ok());
    // La selezione che arriva dall'editor non incrementa la revisione: l'editor
    // la conosce già, e così non la rimbalza indietro.
    state.selected = entity;
    Ok(Value::Null)
}

fn poll(In(_): In<Option<Value>>, state: Option<ResMut<EditorState>>, time: Res<Time<Virtual>>) -> BrpResult {
    let mut state = editor_state(state)?;
    let reply = EditorPoll {
        selection_revision: state.selection_revision,
        selected: state.selected.map(Entity::to_bits),
        transform_edits: std::mem::take(&mut state.pending_edits),
        gizmo_mode: state.gizmo_mode,
        paused: time.is_paused(),
        world_revision: state.world_revision,
    };
    to_json(reply)
}

fn set_gizmo_mode(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let mode: GizmoMode = crate::parse_params(params)?;
    editor_state(state)?.gizmo_mode = mode;
    Ok(Value::Null)
}

fn set_simulation(In(params): In<Option<Value>>, mut time: ResMut<Time<Virtual>>) -> BrpResult {
    let simulation: Simulation = crate::parse_params(params)?;
    if simulation.paused {
        time.pause();
    } else {
        time.unpause();
    }
    Ok(Value::Null)
}

pub fn transform_data(transform: &Transform) -> TransformData {
    TransformData {
        translation: transform.translation.to_array(),
        rotation: transform.rotation.to_array(),
        scale: transform.scale.to_array(),
    }
}
