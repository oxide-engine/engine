//! Strumenti dell'editor che vivono nel mondo di gioco: camera a volo libero,
//! selezione (anche multipla) e picking, gizmo con snapping, griglia, modi di
//! vista e statistiche. Attivi solo quando il gioco gira dentro l'editor.
//!
//! Il viewport è una finestra nativa di questo processo, quindi i click e i
//! tasti premuti sopra il viewport arrivano a Bevy, non all'editor. Per
//! questo il picking e il gizmo stanno qui; l'editor scopre cosa è successo
//! con `oxide.editor.poll`.
//!
//! Durante il Play-In-Editor (`playing`) la scena si guarda dalle camere del
//! gioco e gli strumenti (gizmo, picking, griglia) tacciono. Il salvataggio e
//! il ripristino della scena li fa `oxide_runtime`, che conosce il formato.

use bevy::diagnostic::{DiagnosticsStore, EntityCountDiagnosticsPlugin, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use bevy::remote::{BrpResult, RemotePlugin};
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::{ShowFlags, Snap, Stats, ViewMode, ViewQuality, methods as editing_methods};
use oxide_protocol::{EditorPoll, GizmoMode, PickRequest, PickResult, Selection, Simulation, TransformData, TransformEdit, methods};
use serde_json::Value;

mod camera;
mod gizmo;
mod keystrokes;
mod picking;
mod play_view;
mod ready;
mod view;

pub use camera::EditorCamera;
pub use gizmo::EditorGizmos;
pub use play_view::{EditorInput, ViewportOverlay};
pub use picking::SurfaceRaycasts;

/// Entità dell'editor (camera, aiuti visivi): l'outliner non le mostra e le
/// scene non le salvano.
#[derive(Component, Reflect, Default, Clone, Copy)]
#[reflect(Component, Default)]
pub struct EditorOnly;

/// Layer di render dei gizmo e della griglia dell'editor: li vede solo la
/// camera dell'editor, non quelle del gioco né le camere interne del
/// renderer (bake delle reflection probe, cattura delle card).
pub const EDITOR_RENDER_LAYER: usize = 31;

/// Entità create da un'istanza di asset (i nodi di un glTF): appartengono
/// all'asset, non alla scena. L'outliner non le mostra, le scene non le
/// salvano (le ricrea l'istanza) e un click nel viewport seleziona l'istanza.
#[derive(Component, Reflect, Clone, Copy)]
#[reflect(Component)]
pub struct AssetPart {
    pub instance: Entity,
}

/// Un pezzo di un'entità che non è fra i suoi figli (i chunk di un terreno):
/// Frame Selected inquadra anche questo.
#[derive(Component, Clone, Copy)]
pub struct FramedWith(pub Entity);

/// Stato dell'editor lato runtime.
#[derive(Resource, Default)]
pub struct EditorState {
    /// La selezione; l'ultima è la principale (gizmo, pannello Details).
    pub selection: Vec<Entity>,
    pub selection_revision: u64,
    pub gizmo_mode: GizmoMode,
    pub snap: Snap,
    pub view_mode: ViewMode,
    /// Come si disegna la vista dell'editor (la applica il renderer).
    pub quality: ViewQuality,
    /// Modifiche fatte col gizmo che l'editor non ha ancora letto.
    pub pending_edits: Vec<TransformEdit>,
    pub world_revision: u64,
    /// Play-In-Editor in corso.
    pub playing: bool,
    pub play_revision: u64,
    /// In Play ma staccati dalla camera del gioco (F8).
    pub ejected: bool,
    /// In Play con il mouse libero (Shift+F1): l'input non va al gioco.
    pub mouse_released: bool,
    /// Dov'era la camera dell'editor prima di staccarsi: ci torna allo Stop.
    pub camera_before_eject: Option<Transform>,
    pub show: ShowFlags,
    /// Un pennello usa il tasto sinistro: gizmo e selezione col click tacciono.
    pub brush_active: bool,
    /// Pennellate sul terreno che l'editor non ha ancora letto.
    pub terrain_edits: Vec<oxide_protocol::terrain::TerrainEdit>,
    /// Scorciatoie premute nel viewport che l'editor non ha ancora letto.
    pub keystrokes: Vec<String>,
}

impl EditorState {
    /// Si guarda la scena dalla camera del gioco: gli strumenti dell'editor
    /// stanno fermi.
    pub fn viewing_game(&self) -> bool {
        self.playing && !self.ejected
    }

    /// In Play, ma tastiera e mouse non vanno al gioco.
    pub fn input_is_for_editor(&self) -> bool {
        self.playing && (self.ejected || self.mouse_released)
    }

    pub fn primary(&self) -> Option<Entity> {
        self.selection.last().copied()
    }

    /// Selezione fatta nel viewport: l'editor la scopre con il poll.
    pub fn select(&mut self, selection: Vec<Entity>) {
        if self.selection != selection {
            self.selection = selection;
            self.selection_revision += 1;
        }
    }

    /// Ctrl+click: aggiunge o toglie un'entità.
    pub fn toggle(&mut self, entity: Entity) {
        let mut selection = self.selection.clone();
        match selection.iter().position(|selected| *selected == entity) {
            Some(index) => {
                selection.remove(index);
            }
            None => selection.push(entity),
        }
        self.select(selection);
    }
}

pub struct EditorToolsPlugin;

impl Plugin for EditorToolsPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
            app.add_plugins(FrameTimeDiagnosticsPlugin::default());
        }
        if !app.is_plugin_added::<EntityCountDiagnosticsPlugin>() {
            app.add_plugins(EntityCountDiagnosticsPlugin::default());
        }
        app.init_resource::<EditorState>()
            .init_resource::<SurfaceRaycasts>()
            .add_plugins((gizmo::plugin, view::plugin, play_view::plugin, ready::plugin))
            .add_systems(Startup, pause_simulation)
            .add_systems(PostStartup, camera::spawn_editor_camera)
            .add_systems(
                Update,
                (
                    camera::choose_active_camera,
                    camera::fly,
                    (gizmo::interact, picking::click_to_select).chain().after(camera::fly),
                    keystrokes::collect.after(gizmo::interact),
                    drop_dead_selection,
                    track_world_revision,
                ),
            )
            .add_systems(PostUpdate, (gizmo::draw, gizmo::draw_grid).after(TransformSystems::Propagate));
    }
}

/// Nell'editor il gioco parte fermo, come in Unreal: si preme Play per farlo girare.
fn pause_simulation(mut time: ResMut<Time<Virtual>>) {
    time.pause();
}

fn drop_dead_selection(mut state: ResMut<EditorState>, entities: Query<(), With<Transform>>) {
    if state.selection.iter().any(|entity| entities.get(*entity).is_err()) {
        let alive: Vec<Entity> = state.selection.iter().copied().filter(|entity| entities.get(*entity).is_ok()).collect();
        state.select(alive);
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
        .with_method_main(editing_methods::GIZMO_SET_SNAP, set_snap)
        .with_method_main(editing_methods::VIEW_SET_MODE, set_view_mode)
        .with_method_main(editing_methods::VIEW_SET_SHOW, set_show)
        .with_method_main(editing_methods::VIEW_QUALITY, set_quality)
        .with_method_main(editing_methods::PLAY_VIEW, play_view::set)
        .with_method_main(editing_methods::VIEW_HINT, play_view::show_hint)
        .with_method_main(editing_methods::VIEW_CAMERA, camera::set)
        .with_method_main(editing_methods::VIEW_CAMERA_SPEED, camera::set_speed)
        .with_method_main(editing_methods::VIEW_FRAME, camera::frame)
        .with_method_main(editing_methods::STATS, stats)
}

fn editor_state(state: Option<ResMut<EditorState>>) -> Result<ResMut<EditorState>, bevy::remote::BrpError> {
    state.ok_or_else(|| crate::internal_error("editor tools are not active"))
}

fn to_json(value: impl serde::Serialize) -> BrpResult {
    serde_json::to_value(value).map_err(|err| crate::internal_error(err.to_string()))
}

fn pick(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: PickRequest = crate::parse_params(params)?;
    if !world.contains_resource::<EditorState>() {
        return Err(crate::internal_error("editor tools are not active"));
    }
    let physical = Vec2::new(request.x, request.y);
    let scale = world.query_filtered::<&Window, With<PrimaryWindow>>().single(world).map(Window::scale_factor).unwrap_or(1.0);
    let hit = picking::pick(world, physical / scale);
    let mut state = world.resource_mut::<EditorState>();
    state.select(hit.into_iter().collect());
    to_json(PickResult {
        entity: hit.map(Entity::to_bits),
    })
}

fn select(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>, entities: Query<(), With<Transform>>) -> BrpResult {
    let selection: Selection = crate::parse_params(params)?;
    let mut state = editor_state(state)?;
    let ids = if selection.entities.is_empty() {
        selection.entity.into_iter().collect()
    } else {
        selection.entities
    };
    let selected: Vec<Entity> = ids
        .into_iter()
        .filter_map(Entity::try_from_bits)
        .filter(|entity| entities.get(*entity).is_ok())
        .collect();
    // La selezione che arriva dall'editor non incrementa la revisione: l'editor
    // la conosce già, e così non la rimbalza indietro.
    state.selection = selected;
    Ok(Value::Null)
}

fn poll(
    In(_): In<Option<Value>>,
    state: Option<ResMut<EditorState>>,
    time: Res<Time<Virtual>>,
    mut camera: Query<(&Transform, &mut camera::EditorCamera)>,
    ready: Option<Res<ready::Ready>>,
) -> BrpResult {
    let mut state = editor_state(state)?;
    let mut camera = camera.single_mut().ok();
    let place = state.camera_before_eject.or_else(|| camera.as_ref().map(|(place, _)| **place));
    let reply = EditorPoll {
        selection_revision: state.selection_revision,
        selected: state.primary().map(Entity::to_bits),
        transform_edits: std::mem::take(&mut state.pending_edits),
        gizmo_mode: state.gizmo_mode,
        paused: time.is_paused(),
        world_revision: state.world_revision,
        selection: state.selection.iter().map(|entity| entity.to_bits()).collect(),
        playing: state.playing,
        play_revision: state.play_revision,
        ejected: state.ejected,
        mouse_released: state.mouse_released,
        snap: state.snap,
        view_mode: state.view_mode,
        keystrokes: std::mem::take(&mut state.keystrokes),
        camera: place.map(|place| oxide_protocol::editing::CameraPose {
            translation: place.translation.to_array(),
            rotation: place.rotation.to_array(),
        }),
        camera_speed: camera.as_mut().and_then(|(_, camera)| camera.take_changed_speed()),
        terrain_edits: std::mem::take(&mut state.terrain_edits),
        ready: ready.is_none_or(|ready| ready.get()),
    };
    to_json(reply)
}

fn set_gizmo_mode(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let mode: GizmoMode = crate::parse_params(params)?;
    editor_state(state)?.gizmo_mode = mode;
    Ok(Value::Null)
}

fn set_snap(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let snap: Snap = crate::parse_params(params)?;
    editor_state(state)?.snap = snap;
    Ok(Value::Null)
}

fn set_view_mode(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let mode: ViewMode = crate::parse_params(params)?;
    editor_state(state)?.view_mode = mode;
    Ok(Value::Null)
}

fn set_quality(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let quality: ViewQuality = crate::parse_params(params)?;
    editor_state(state)?.quality = quality.sanitized();
    Ok(Value::Null)
}

fn set_show(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let show: ShowFlags = crate::parse_params(params)?;
    editor_state(state)?.show = show;
    Ok(Value::Null)
}

fn stats(In(_): In<Option<Value>>, diagnostics: Res<DiagnosticsStore>, scene: Query<(), (With<Transform>, Without<EditorOnly>)>) -> BrpResult {
    let value = |path| diagnostics.get(path).and_then(|diagnostic| diagnostic.smoothed());
    to_json(Stats {
        fps: value(&FrameTimeDiagnosticsPlugin::FPS),
        frame_time: value(&FrameTimeDiagnosticsPlugin::FRAME_TIME),
        entities: scene.iter().count() as u64,
        // Bevy 0.20 non espone le draw call del frame come diagnostica.
        draw_calls: None,
    })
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
