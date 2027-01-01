//! Editor tools that live in the game world: free-flying camera,
//! selection (also multiple) and picking, gizmos with snapping, grid, view
//! modes and statistics. Active only when the game runs inside the editor.
//!
//! The viewport is a native window of this process, so clicks and
//! key presses over the viewport reach Bevy, not the editor. For
//! this reason picking and the gizmo live here; the editor finds out what happened
//! with `oxide.editor.poll`.
//!
//! During Play-In-Editor (`playing`) the scene is seen from the game's
//! cameras and the tools (gizmo, picking, grid) stay silent. Saving and
//! restoring the scene is done by `oxide_runtime`, which knows the format.

use bevy::diagnostic::{DiagnosticsStore, EntityCountDiagnosticsPlugin, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use bevy::remote::{BrpResult, RemotePlugin};
use bevy::window::PrimaryWindow;
use oxide_protocol::editing::{ShowFlags, Snap, Stats, ViewMode, ViewQuality, methods as editing_methods};
use oxide_protocol::{EditorPoll, EditorPollRequest, GizmoMode, GizmoSpace, PickRequest, PickResult, Selection, Simulation, TransformData, TransformEdit, methods};
use serde_json::Value;

mod brush;
mod camera;
mod gizmo;
pub mod component_handles;
pub mod ghosts;
mod handles;
pub mod labels;
pub mod look_through;
mod icons;
mod keystrokes;
mod listed;
pub(crate) mod picking;
mod play_view;
mod ready;
mod selected;
mod tool_input;
mod vertex_snap;
mod view;
pub mod volumes;

pub use brush::BrushInUse;
pub use camera::{Combine, EditorCamera, Gesture, Navigation, PartOfWindow, StandbyCamera, look_from_the_level};
pub use look_through::LookThroughSystems;
pub use component_handles::{Handle, HandleId, HandleSystems, Handles, Motion};
pub use gizmo::{DuplicateHook, EditorGizmos, GizmoDrag, GizmoFill, GizmoHalo, HelperGizmos, HiddenHelperGizmos, facing_camera};
pub use handles::{EditorHandles, RadiusHandle, RadiusHandles, circle_points, sphere_outline};
pub use ghosts::{Ghost, Ghosts};
pub use labels::{Label, ViewportLabels};
pub use volumes::{Volume, VolumeShape, VolumeSystems, Volumes};
pub use icons::ActorIcon;
pub use play_view::{EditorInput, ViewportOverlay};
pub use selected::Selected;
pub(crate) use tool_input::{ToolInput, plugin as tool_input_plugin};
pub use picking::{MeshUnderCursor, Picker, SurfaceRaycasts};
pub use vertex_snap::{VertexSource, VertexSources};

/// Editor entity (camera, visual helpers): the outliner does not show them and
/// scenes do not save them.
#[derive(Component, Reflect, Default, Clone, Copy)]
#[reflect(Component, Default)]
pub struct EditorOnly;

/// An object of the level that is not loaded: its entity is there, always the same, and empty.
/// In a large world (`docs/large-worlds.md`) most of them are, and what an object was before it
/// went is still true of it: it stands where it stood, and will be there again.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Away;

/// Render layer of the editor's gizmos and grid: only the editor
/// camera sees it, not the game's nor the renderer's internal cameras
/// (reflection probe bakes, card capture).
pub const EDITOR_RENDER_LAYER: usize = 31;

/// Entities created by an asset instance (the nodes of a glTF): they belong
/// to the asset, not to the scene. The outliner does not show them, scenes do not
/// save them (the instance recreates them) and a click in the viewport selects the instance.
#[derive(Component, Reflect, Clone, Copy)]
#[reflect(Component)]
pub struct AssetPart {
    #[entities]
    pub instance: Entity,
}

/// A piece of an entity that is not among its children (the chunks of a terrain):
/// Frame Selected frames this too.
#[derive(Component, Clone, Copy)]
pub struct FramedWith(pub Entity);

/// What Frame Selected frames of an entity that draws nothing by itself, an area for example: a
/// box in its space.
#[derive(Component, Clone, Copy)]
pub struct FramedAs(pub bevy::camera::primitives::Aabb);

/// Editor state on the runtime side.
#[derive(Resource, Default)]
pub struct EditorState {
    /// The last one is the main one (gizmo, Details panel).
    pub selection: Selected,
    pub selection_revision: u64,
    pub gizmo_mode: GizmoMode,
    pub gizmo_space: GizmoSpace,
    pub snap: Snap,
    pub view_mode: ViewMode,
    /// How the editor view is drawn (the renderer applies it).
    pub quality: ViewQuality,
    /// Changes made with the gizmo that the editor has not read yet.
    pub pending_edits: Vec<TransformEdit>,
    /// Changes made with the handles of a component ([`handles`]) that the
    /// editor has not read yet.
    pub component_edits: Vec<oxide_protocol::ComponentEdit>,
    /// The gizmo is on this entity instead of the selection (a stand-in for
    /// the selected point of a spline): who set it reads where it goes, and
    /// no transform edit is sent to the editor for it.
    pub gizmo_target: Option<Entity>,
    /// Copies made by dragging the gizmo with Alt, one list of roots per
    /// drag, that the editor has not read yet.
    pub pending_duplicates: Vec<Vec<u64>>,
    /// A mouse button of the user went down in the viewport since the editor last asked.
    pub viewport_pressed: bool,
    /// A right click on an entity that the editor has not read yet.
    pub context_click: Option<oxide_protocol::ContextClick>,
    pub world_revision: u64,
    /// The level is a large world: written by who streams it.
    pub large_world: Option<oxide_protocol::mosaic::WorldPoll>,
    /// Play-In-Editor in progress.
    pub playing: bool,
    pub play_revision: u64,
    /// In Play but detached from the game camera (F8).
    pub ejected: bool,
    /// In Play without a player (Simulate): it comes when the user possesses it.
    pub simulating: bool,
    /// In Play with the mouse free (Shift+F1): input does not go to the game.
    pub mouse_released: bool,
    /// The user works in the editor now, not in another program.
    pub in_front: bool,
    /// Where the editor camera was before detaching: it goes back there on Stop.
    pub camera_before_eject: Option<Transform>,
    /// The viewport shows what a camera of the level sees ([`look_through`]).
    pub look_through: Option<look_through::Looking>,
    pub show: ShowFlags,
    /// While a brush uses the left button the gizmo and the selection by click stay silent.
    pub brush: brush::BrushInUse,
    /// The *Pick* of the UI Editor is on: a click chooses a widget of the interface in
    /// front, and nothing of the level behind it. The interface says so.
    pub picks_widgets: bool,
    /// Brush strokes on the terrain that the editor has not read yet.
    pub terrain_edits: Vec<oxide_protocol::terrain::TerrainEdit>,
    /// Shortcuts pressed in the viewport that the editor has not read yet.
    pub keystrokes: Vec<String>,
    /// What a click would select under the cursor (the outline highlights it).
    pub hovered: Option<Entity>,
    /// Fields changed with handles in the viewport (radii) that the editor
    /// has not read yet.
    pub pending_field_edits: Vec<oxide_protocol::FieldEdit>,
}

impl EditorState {
    /// The scene is seen from the game camera: the editor tools
    /// stay still.
    pub fn viewing_game(&self) -> bool {
        self.playing && !self.ejected
    }

    /// The viewport shows what this camera sees.
    pub fn looks_through(&self, entity: Entity) -> bool {
        self.look_through.is_some_and(|looking| looking.camera() == entity)
    }

    /// In Play, but keyboard and mouse do not go to the game.
    pub fn input_is_for_editor(&self) -> bool {
        self.playing && (self.ejected || self.mouse_released)
    }

    /// A click in the viewport is for a brush or for the widgets: the gizmo, the handles
    /// and the selection leave it alone.
    pub fn click_is_taken(&self) -> bool {
        self.brush.is_active() || self.picks_widgets
    }

    pub fn primary(&self) -> Option<Entity> {
        self.selection.last().copied()
    }

    /// Selection made in the viewport: the editor finds out with the poll.
    pub fn select(&mut self, selection: Vec<Entity>) {
        if self.selection != selection {
            self.selection = selection.into();
            self.selection_revision += 1;
        }
    }

    /// A click on an entity, or on nothing. With Shift or Ctrl a click that
    /// misses leaves the selection alone.
    pub fn click(&mut self, hit: Option<Entity>, combine: Combine) {
        match (hit, combine) {
            (hit, Combine::Replace) => self.select(hit.into_iter().collect()),
            (Some(entity), Combine::Toggle) => self.toggle(entity),
            (Some(entity), Combine::Add) if !self.selection.contains(&entity) => self.toggle(entity),
            (_, Combine::Add | Combine::Toggle) => {}
        }
    }

    /// Ctrl+click: adds or removes an entity.
    pub fn toggle(&mut self, entity: Entity) {
        let mut selection = self.selection.to_vec();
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
            .init_resource::<picking::DropPoint>()
            .init_resource::<SurfaceRaycasts>()
            .init_resource::<VertexSources>()
            .init_resource::<Navigation>()
            .init_resource::<RadiusHandles>()
            .add_plugins((gizmo::plugin, component_handles::plugin, (ghosts::plugin, volumes::plugin), labels::plugin, view::plugin, play_view::plugin, tool_input::plugin, look_through::plugin, ready::plugin, icons::plugin))
            .add_systems(Startup, pause_simulation)
            .add_systems(PostStartup, camera::spawn_editor_camera)
            .add_systems(
                Update,
                (
                    camera::choose_active_camera,
                    note_viewport_press,
                    camera::navigate,
                    (gizmo::interact, handles::interact.in_set(EditorHandles), picking::click_to_select, picking::track_hover)
                        .chain()
                        .after(camera::navigate),
                    // Before the radius handles: an Esc that cancels their drag is theirs.
                    keystrokes::collect.after(gizmo::interact).before(EditorHandles),
                    picking::context_click.after(gizmo::interact),
                    vertex_snap::snap_drag.after(gizmo::interact).before(picking::click_to_select),
                    drop_dead_selection,
                    track_world_revision,
                ),
            )
            .add_systems(PostUpdate, (camera::start_from_the_level, gizmo::draw, gizmo::draw_grid).after(TransformSystems::Propagate));
    }
}

/// A press in the viewport is a click outside whatever is open in the editor, also while the
/// game plays: the editor does not see it, because this window takes it.
fn note_viewport_press(input: Res<EditorInput>, mut state: ResMut<EditorState>) {
    if [MouseButton::Left, MouseButton::Right, MouseButton::Middle].into_iter().any(|button| input.buttons.just_pressed(button)) {
        state.viewport_pressed = true;
    }
}

/// In the editor the game starts paused: Play is pressed to make it run.
fn pause_simulation(mut time: ResMut<Time<Virtual>>) {
    time.pause();
}

/// An object of a large world that is not loaded has no `Transform`, and can be selected.
fn drop_dead_selection(mut state: ResMut<EditorState>, entities: Query<()>) {
    if state.selection.iter().any(|entity| entities.get(*entity).is_err()) {
        let alive: Vec<Entity> = state.selection.iter().copied().filter(|entity| entities.get(*entity).is_ok()).collect();
        state.select(alive);
    }
}

/// The editor reads the outliner again only when this counter changes.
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
        .with_method_main(editing_methods::GIZMO_SET_SPACE, set_gizmo_space)
        .with_method_main(editing_methods::VIEW_SET_MODE, set_view_mode)
        .with_method_main(editing_methods::VIEW_SET_SHOW, set_show)
        .with_method_main(editing_methods::VIEW_QUALITY, set_quality)
        .with_method_main(editing_methods::PLAY_VIEW, play_view::set)
        .with_method_main(editing_methods::PLAY_INPUT, tool_input::input)
        .with_method_main(editing_methods::PLAY_INPUT_STATE, tool_input::input_state)
        .with_method_main(editing_methods::VIEW_HINT, play_view::show_hint)
        .with_method_main(editing_methods::VIEW_CAMERA, camera::set)
        .with_method_main(editing_methods::VIEW_CAMERA_SPEED, camera::set_speed)
        .with_method_main(editing_methods::VIEW_FRAME, before_frame.pipe(camera::frame))
        .with_method_main(editing_methods::VIEW_LOOK_THROUGH, crate::before.pipe(look_through::set))
        .with_method_main(editing_methods::STATS, stats)
        .with_method_main(editing_methods::ENTITY_LIST, listed::list)
        .with_method_main(editing_methods::PICK_VERTEX, vertex_snap::pick_method)
        .with_method_main(editing_methods::ENTITY_BOUNDS, crate::before.pipe(vertex_snap::bounds_method))
}

/// What is selected is looked at: that has to be there too.
fn before_frame(In(params): In<Option<Value>>, world: &mut World) -> Option<Value> {
    let selected = world.get_resource::<EditorState>().map(|state| state.selection.iter().rev().take(64).map(|entity| entity.to_bits()).collect::<Vec<_>>());
    crate::before(In(selected.map(Value::from)), world);
    params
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
    let found = picking::pick_part(world, physical / scale);
    let hit = found.map(|(entity, _)| entity);
    let mut state = world.resource_mut::<EditorState>();
    state.select(hit.into_iter().collect());
    to_json(PickResult {
        entity: hit.map(Entity::to_bits),
        part: found.and_then(|(_, part)| part).map(Entity::to_bits),
    })
}

fn select(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>, entities: Query<()>) -> BrpResult {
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
    // The selection that comes from the editor does not increment the revision: the editor
    // already knows it, and this way it does not bounce it back.
    state.selection = selected.into();
    Ok(Value::Null)
}

fn poll(
    In(params): In<Option<Value>>,
    state: Option<ResMut<EditorState>>,
    time: Res<Time<Virtual>>,
    mut camera: Query<(&Transform, &mut camera::EditorCamera, &Camera, &GlobalTransform)>,
    places: Query<&GlobalTransform, Without<camera::EditorCamera>>,
    ready: Option<Res<ready::Ready>>,
    tool: Option<ResMut<ToolInput>>,
) -> BrpResult {
    let known: EditorPollRequest = params.map(|params| crate::parse_params(Some(params))).transpose()?.unwrap_or_default();
    let mut state = editor_state(state)?;
    if let Some(mut tool) = tool {
        tool.editor_is_there();
    }
    let mut camera = camera.single_mut().ok();
    let place = state.camera_before_eject.or(state.look_through.map(|looking| looking.before())).or_else(|| camera.as_ref().map(|(place, ..)| **place));
    // Where the main selection is in the picture, for the editor's controls next to it.
    let on_screen = state.primary().filter(|_| !state.viewing_game()).and_then(|primary| {
        let (_, _, view, view_place) = camera.as_ref()?;
        let point = places.get(primary).ok()?.translation();
        let ahead = (point - view_place.translation()).dot(view_place.forward().as_vec3()) > 0.0;
        ahead.then(|| view.world_to_viewport(view_place, point).ok()).flatten().map(|at| at.to_array())
    });
    let reply = EditorPoll {
        selection_revision: state.selection_revision,
        selected: state.primary().map(Entity::to_bits),
        transform_edits: std::mem::take(&mut state.pending_edits),
        component_edits: std::mem::take(&mut state.component_edits),
        gizmo_mode: state.gizmo_mode,
        paused: time.is_paused(),
        world_revision: state.world_revision,
        large_world: state.large_world,
        // It can be a whole world: it is not said again ten times a second.
        selection: (known.selection_revision != Some(state.selection_revision)).then(|| state.selection.iter().map(|entity| entity.to_bits()).collect()),
        playing: state.playing,
        play_revision: state.play_revision,
        ejected: state.ejected,
        simulating: state.simulating,
        mouse_released: state.mouse_released,
        snap: state.snap,
        view_mode: state.view_mode,
        keystrokes: std::mem::take(&mut state.keystrokes),
        camera: place.map(|place| oxide_protocol::editing::CameraPose {
            translation: place.translation.to_array(),
            rotation: place.rotation.to_array(),
        }),
        look_through: state.look_through.map(|looking| looking.camera().to_bits()),
        camera_speed: camera.as_mut().and_then(|(_, camera, ..)| camera.take_changed_speed()),
        duplicated: std::mem::take(&mut state.pending_duplicates),
        viewport_pressed: std::mem::take(&mut state.viewport_pressed),
        context_click: state.context_click.take(),
        selected_on_screen: on_screen,
        terrain_edits: std::mem::take(&mut state.terrain_edits),
        ready: ready.is_none_or(|ready| ready.get()),
        field_edits: std::mem::take(&mut state.pending_field_edits),
    };
    to_json(reply)
}

fn set_gizmo_mode(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let mode: GizmoMode = crate::parse_params(params)?;
    editor_state(state)?.gizmo_mode = mode;
    Ok(Value::Null)
}

fn set_gizmo_space(In(params): In<Option<Value>>, state: Option<ResMut<EditorState>>) -> BrpResult {
    let space: GizmoSpace = crate::parse_params(params)?;
    editor_state(state)?.gizmo_space = space;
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
        // Bevy 0.20 does not expose the frame's draw calls as a diagnostic.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_adds_and_ctrl_toggles() {
        let mut world = World::new();
        let (a, b) = (world.spawn_empty().id(), world.spawn_empty().id());
        let mut state = EditorState::default();
        state.click(Some(a), Combine::Replace);
        state.click(Some(b), Combine::Add);
        assert_eq!(state.selection, [a, b]);
        let revision = state.selection_revision;
        state.click(Some(a), Combine::Add);
        state.click(None, Combine::Add);
        state.click(None, Combine::Toggle);
        assert_eq!((&state.selection[..], state.selection_revision), ([a, b].as_slice(), revision), "Shift never removes, a miss changes nothing");
        state.click(Some(a), Combine::Toggle);
        assert_eq!(state.selection, [b]);
        state.click(Some(a), Combine::Replace);
        assert_eq!(state.selection, [a]);
        state.click(None, Combine::Replace);
        assert!(state.selection.is_empty());
    }

    #[test]
    fn the_selection_is_said_to_who_does_not_know_it() {
        let mut world = World::new();
        world.init_resource::<EditorState>();
        world.init_resource::<Time<Virtual>>();
        let entity = world.spawn_empty().id();
        world.resource_mut::<EditorState>().select(vec![entity]);
        let mut said = |known: Option<u64>| {
            let asked = known.map(|revision| serde_json::json!({ "selection_revision": revision }));
            let reply = world.run_system_cached_with(poll, asked).unwrap().unwrap();
            serde_json::from_value::<EditorPoll>(reply).unwrap().selection
        };
        let whole = Some(vec![entity.to_bits()]);
        assert_eq!([said(None), said(Some(0)), said(Some(1))], [whole.clone(), whole, None]);
    }

    #[test]
    fn a_press_is_told_to_the_editor_also_while_the_game_plays() {
        let mut world = World::new();
        world.init_resource::<EditorState>();
        world.init_resource::<EditorInput>();
        world.run_system_cached(note_viewport_press).unwrap();
        assert!(!world.resource::<EditorState>().viewport_pressed);
        world.resource_mut::<EditorInput>().buttons.press(MouseButton::Left);
        for playing in [false, true] {
            let mut state = world.resource_mut::<EditorState>();
            (state.playing, state.viewport_pressed) = (playing, false);
            world.run_system_cached(note_viewport_press).unwrap();
            assert!(world.resource::<EditorState>().viewport_pressed, "playing: {playing}");
        }
    }

    #[test]
    fn a_click_for_the_widgets_does_not_select_what_is_behind() {
        let mut world = World::new();
        world.init_resource::<EditorState>();
        world.init_resource::<GizmoDrag>();
        world.init_resource::<icons::IconHits>();
        world.init_resource::<SurfaceRaycasts>();
        world.init_resource::<Navigation>();
        let chosen = world.spawn_empty().id();
        world.resource_mut::<EditorState>().select(vec![chosen]);
        world.resource_mut::<EditorState>().picks_widgets = true;
        world.resource_mut::<Navigation>().click = Some(camera::Click { at: Vec2::ONE, combine: Combine::Replace });
        world.run_system_cached(picking::click_to_select).unwrap();
        world.flush();
        assert!(world.resource::<Navigation>().click.is_none(), "the click is over");
        assert_eq!(world.resource::<EditorState>().primary(), Some(chosen));
    }

    #[test]
    fn systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(note_viewport_press).initialize(&mut world);
        IntoSystem::into_system(picking::click_to_select).initialize(&mut world);
        IntoSystem::into_system(picking::context_click).initialize(&mut world);
        IntoSystem::into_system(picking::track_hover).initialize(&mut world);
    }
}
