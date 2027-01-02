//! The editor camera and how the mouse moves it:
//!
//! - right button: look around; with it WASD to move, Q/E to go down and up,
//!   the wheel to change speed, Shift to go faster;
//! - left button: up and down move forward and back on the ground, left and
//!   right turn (a click without moving selects);
//! - middle button: pan up, down, left and right;
//! - Alt + left button: orbit around the selection (or what is in the middle
//!   of the view), Alt + right button: dolly towards it, Alt + middle: pan;
//! - the wheel: forward and back;
//! - F: frame the selection (`oxide.view.frame`).

use super::EditorOnly;
use super::play_view::EditorInput;
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;
use oxide_axes::{FORWARD, UP, angles_of, look_angles, look_right};
use oxide_protocol::editing::CameraSpeed;

#[derive(Component)]
pub struct EditorCamera {
    /// Around the vertical axis: 0 along X, positive to the right.
    yaw: f32,
    /// Positive upwards.
    pitch: f32,
    speed: f32,
    /// The wheel changed the speed and the editor has not read it yet.
    speed_changed: bool,
}

impl Default for EditorCamera {
    fn default() -> Self {
        Self { yaw: 0.0, pitch: 0.0, speed: CameraSpeed::DEFAULT, speed_changed: false }
    }
}

impl EditorCamera {
    #[cfg(test)]
    pub(super) fn still() -> Self {
        Self { yaw: 0.0, pitch: 0.0, speed: 1.0, speed_changed: false }
    }

    /// The speed, if the wheel changed it since the last read.
    pub(super) fn take_changed_speed(&mut self) -> Option<f32> {
        std::mem::take(&mut self.speed_changed).then_some(self.speed)
    }

    /// Puts the camera at `place`, with no roll.
    pub fn look_from(&mut self, transform: &mut Transform, place: Transform) {
        (self.yaw, self.pitch) = angles_of(place.rotation);
        transform.translation = place.translation;
        transform.rotation = look_angles(self.yaw, self.pitch);
    }
}

/// `oxide.view.camera`: the editor camera goes back to where it was.
pub(super) fn set(
    In(params): In<Option<serde_json::Value>>,
    mut camera: Query<(&mut Transform, &mut EditorCamera)>,
) -> bevy::remote::BrpResult {
    let pose: oxide_protocol::editing::CameraPose = crate::parse_params(params)?;
    let (mut transform, mut camera) = camera.single_mut().map_err(|_| crate::internal_error("editor tools are not active"))?;
    let place = Transform::from_translation(Vec3::from_array(pose.translation)).with_rotation(Quat::from_array(pose.rotation).normalize());
    camera.look_from(&mut transform, place);
    Ok(serde_json::Value::Null)
}

/// `oxide.view.camera_speed`: the speed chosen in the viewport bar.
pub(super) fn set_speed(In(params): In<Option<serde_json::Value>>, mut camera: Query<&mut EditorCamera>) -> bevy::remote::BrpResult {
    let wanted: CameraSpeed = crate::parse_params(params)?;
    let mut camera = camera.single_mut().map_err(|_| crate::internal_error("editor tools are not active"))?;
    camera.speed = CameraSpeed::clamp(wanted.speed);
    camera.speed_changed = false;
    Ok(serde_json::Value::Null)
}

/// Radius of what has no volume (lights, cameras, empty entities).
const POINT_RADIUS: f32 = 1.0;
/// How much room is left around the framed selection.
const FRAME_MARGIN: f32 = 1.15;

/// `oxide.view.frame`: the editor camera frames the selection, with everything
/// it contains, without turning.
pub(super) fn frame(
    In(_): In<Option<serde_json::Value>>,
    state: Res<super::EditorState>,
    places: Query<(&GlobalTransform, Option<&bevy::camera::primitives::Aabb>, Option<&super::FramedAs>)>,
    children: Query<&Children>,
    parts: Query<(Entity, &super::FramedWith)>,
    mut camera: Query<(&mut Transform, &mut EditorCamera, &Projection)>,
) -> bevy::remote::BrpResult {
    let (mut transform, mut camera, projection) = camera.single_mut().map_err(|_| crate::internal_error("editor tools are not active"))?;
    let mut bounds: Option<(Vec3, Vec3)> = None;
    let mut grow = |point: Vec3| {
        if point.is_finite() {
            let (min, max) = bounds.unwrap_or((point, point));
            bounds = Some((min.min(point), max.max(point)));
        }
    };
    let mut parts_of: EntityHashMap<Vec<Entity>> = EntityHashMap::default();
    for (entity, part) in parts.iter().filter(|(_, part)| state.selection.contains(&part.0)) {
        parts_of.entry(part.0).or_default().push(entity);
    }
    let mut only_areas = true;
    for &root in &state.selection {
        let mut volume = false;
        let parts = parts_of.remove(&root).unwrap_or_default();
        for entity in std::iter::once(root).chain(children.iter_descendants(root)).chain(parts) {
            let Ok((place, mesh, area)) = places.get(entity) else { continue };
            let Some(aabb) = mesh.or(area.map(|area| &area.0)) else { continue };
            volume = true;
            only_areas &= mesh.is_none();
            for corner in 0..8 {
                let side = Vec3::new(sign(corner, 1), sign(corner, 2), sign(corner, 4));
                grow(place.transform_point(Vec3::from(aabb.center) + Vec3::from(aabb.half_extents) * side));
            }
        }
        only_areas &= volume;
        if !volume && let Ok((place, ..)) = places.get(root) {
            let half = Vec3::splat(POINT_RADIUS / 3f32.sqrt());
            grow(place.translation() - half);
            grow(place.translation() + half);
        }
    }
    let Some((min, max)) = bounds else { return Ok(serde_json::Value::Null) };
    let from = if only_areas { from_above(*transform) } else { *transform };
    let place = framing((min + max) / 2.0, (max - min).length() / 2.0, from, projection);
    camera.look_from(&mut transform, place);
    Ok(serde_json::Value::Null)
}

fn sign(corner: u32, bit: u32) -> f32 {
    if corner & bit == 0 { -1.0 } else { 1.0 }
}

/// How much one looks down at least on what covers a piece of ground (rad): from lower the hills
/// around it are in the way, or one is inside them.
const ON_AN_AREA: f32 = 0.8;

fn from_above(camera: Transform) -> Transform {
    let (yaw, pitch) = angles_of(camera.rotation);
    camera.with_rotation(look_angles(yaw, pitch.min(-ON_AN_AREA)))
}

/// From where the camera, turned as it is, sees the whole sphere.
fn framing(center: Vec3, radius: f32, camera: Transform, projection: &Projection) -> Transform {
    let half_angle = match projection {
        Projection::Perspective(view) => {
            let vertical = view.fov / 2.0;
            vertical.min((vertical.tan() * view.aspect_ratio).atan())
        }
        _ => std::f32::consts::FRAC_PI_8,
    };
    let distance = radius.max(0.1) * FRAME_MARGIN / half_angle.sin().max(0.01);
    camera.with_translation(center - camera.forward() * distance)
}

/// The editor camera is to start from the camera of the level.
#[derive(Component)]
pub(super) struct WaitsForLevel {
    /// The place it was put in meanwhile.
    start: Transform,
    /// The level is there already: if it has no camera the view stays where it is.
    open: bool,
}

/// Another level has been opened: the view starts from its camera. What was in front of it
/// in the other one can be the inside of a hill here.
pub fn look_from_the_level(world: &mut World) {
    let editor: Vec<(Entity, Transform)> =
        world.query_filtered::<(Entity, &Transform), With<EditorCamera>>().iter(world).map(|(entity, start)| (entity, *start)).collect();
    for (entity, start) in editor {
        world.entity_mut(entity).insert(WaitsForLevel { start, open: true });
    }
}

/// The cameras of the game. Those on an image (for example the renderer's
/// capture cameras) are not "the game's view": see [`game_view`].
type GameCameras<'w, 's, T> = Query<
    'w,
    's,
    (&'static T, Option<&'static bevy::camera::RenderTarget>, Has<PartOfWindow>, Has<StandbyCamera>),
    (With<Camera>, Without<EditorCamera>, Without<EditorOnly>),
>;

/// Where the first camera that draws on the window is. One the game only looks through at
/// times (a rail, for a flight over the level) counts when there is no other.
fn game_view<T: Component + Copy>(cameras: &GameCameras<T>) -> Option<T> {
    let on_window = cameras.iter().filter(|(_, target, part, _)| *part || !matches!(target, Some(bevy::camera::RenderTarget::Image(_))));
    on_window.min_by_key(|(.., standby)| *standby).map(|(place, ..)| *place)
}

/// The editor camera starts from where the game camera looks. A level comes
/// later than this, and its camera with it: see [`start_from_the_level`].
pub fn spawn_editor_camera(mut commands: Commands, cameras: GameCameras<Transform>) {
    let found = game_view(&cameras);
    let start = found.unwrap_or_else(|| Transform::from_xyz(-6.0, -4.0, 3.0).looking_at(Vec3::ZERO, UP));
    let (yaw, pitch) = angles_of(start.rotation);
    let mut camera = commands.spawn((
        Name::new("Editor Camera"),
        EditorOnly,
        EditorCamera { yaw, pitch, speed: CameraSpeed::DEFAULT, speed_changed: false },
        Camera3d::default(),
        // Above the game cameras, in case one of them stays active.
        Camera {
            order: 100,
            ..default()
        },
        // The scene (layer 0) plus the editor's gizmos and grid.
        bevy::camera::visibility::RenderLayers::from_layers(&[0, super::EDITOR_RENDER_LAYER]),
        start,
    ));
    if found.is_none() {
        camera.insert(WaitsForLevel { start, open: false });
    }
}

/// When the level arrives the editor camera goes to its camera, unless somebody
/// (the user, or the editor that puts back the view of last time) already moved
/// it. Near the origin a landscape can be anything, the inside of a mountain too.
pub(super) fn start_from_the_level(
    mut commands: Commands,
    mut editor: Query<(Entity, &mut Transform, &mut EditorCamera, &WaitsForLevel)>,
    cameras: GameCameras<GlobalTransform>,
) {
    for (entity, mut transform, mut camera, waits) in &mut editor {
        let moved = *transform != waits.start;
        let view = game_view(&cameras);
        if !moved && let Some(view) = view {
            camera.look_from(&mut transform, view.compute_transform());
        }
        if moved || waits.open || view.is_some() {
            commands.entity(entity).remove::<WaitsForLevel>();
        }
    }
}

/// A camera of the level the game is not drawn with right now: the game looks
/// through one camera at a time (`oxide_gameplay::view`).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct StandbyCamera;

/// A camera that draws into an image which is a part of the window: that of a player, when
/// several play at one machine (`oxide_gameplay::split_screen`). Whoever looks for the
/// cameras of the window takes it for one.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PartOfWindow;

/// A camera of the game while the editor draws in its place.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct HeldCamera {
    /// It draws when the game does. The game can have cameras that it keeps off.
    draws: bool,
}

/// In the editor the scene is seen from the editor camera: the game's cameras
/// stay in the world (and in saved scenes) but do not draw. During
/// Play-In-Editor it is the opposite, and the game gets them back as it left them: with one
/// more on the same window the picture would not be made the way the game makes it on its own.
pub fn choose_active_camera(
    state: Res<super::EditorState>,
    // The `EditorOnly` cameras that are not the editor camera (for example the
    // renderer's capture cameras) manage their own activity.
    mut game: Query<(Entity, &mut Camera, Has<StandbyCamera>, Option<&mut HeldCamera>), (Without<EditorCamera>, Without<EditorOnly>)>,
    mut editor: Query<&mut Camera, With<EditorCamera>>,
    mut at_play: Local<Option<EntityHashMap<bool>>>,
    mut commands: Commands,
) {
    let game_view = state.viewing_game();
    let stopped = if state.playing {
        at_play.get_or_insert_with(|| game.iter().map(|(entity, camera, _, held)| (entity, held.map_or(camera.is_active, |held| held.draws))).collect());
        None
    } else {
        at_play.take()
    };
    for (entity, mut camera, standby, held) in &mut game {
        let wanted = match (&stopped, &held) {
            // As it was at Play. One that the game destroyed is another one now.
            (Some(before), _) => before.get(&entity).copied().unwrap_or(true),
            // Turned on while it was held.
            (None, Some(held)) => held.draws || camera.is_active,
            (None, None) => camera.is_active,
        };
        let draws = if game_view {
            if held.is_some() {
                commands.entity(entity).remove::<HeldCamera>();
            }
            wanted && !standby
        } else {
            match held {
                Some(mut held) => {
                    held.set_if_neq(HeldCamera { draws: wanted });
                }
                None => {
                    commands.entity(entity).insert(HeldCamera { draws: wanted });
                }
            }
            false
        };
        if camera.is_active != draws {
            camera.is_active = draws;
        }
    }
    for mut camera in &mut editor {
        if camera.is_active == game_view {
            camera.is_active = !game_view;
        }
        // bevy_ui puts nodes with no explicit camera on the one with the highest
        // order, even if it is off: in Play the game's HUD must sit on its own.
        let order = if state.playing { -100 } else { 100 };
        if camera.order != order {
            camera.order = order;
        }
    }
}

/// How a drag in the viewport moves the camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    /// Right button: look around, WASD/QE to fly, the wheel changes the speed.
    Fly,
    /// Left button: up and down move forward and back on the ground, left and right turn.
    Slide,
    /// Middle button (also with Alt): up, down, left and right.
    Pan,
    /// Alt + left button: around the pivot (the selection, or what is in the middle).
    Orbit,
    /// Alt + right button: towards the pivot and away from it.
    Dolly,
}

impl Gesture {
    pub fn button(self) -> MouseButton {
        match self {
            Self::Fly | Self::Dolly => MouseButton::Right,
            Self::Slide | Self::Orbit => MouseButton::Left,
            Self::Pan => MouseButton::Middle,
        }
    }

    /// The camera owns the keyboard while flying (WASD, QE).
    fn uses_keys(self) -> bool {
        self == Self::Fly
    }
}

/// What a click does to the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Combine {
    #[default]
    Replace,
    /// Shift: adds, and never removes.
    Add,
    /// Ctrl: adds, or removes what is already selected.
    Toggle,
}

impl Combine {
    /// With both keys Ctrl wins.
    fn from_keys(ctrl: bool, shift: bool) -> Self {
        match (ctrl, shift) {
            (true, _) => Self::Toggle,
            (false, true) => Self::Add,
            (false, false) => Self::Replace,
        }
    }
}

/// A left click in the viewport: press and release without moving the mouse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Click {
    /// Logical pixels in the viewport.
    pub at: Vec2,
    /// From the keys held at the press.
    pub combine: Combine,
}

/// What the camera does with the mouse, for the other editor tools.
#[derive(Resource, Default)]
pub struct Navigation {
    /// The drag in progress.
    pub gesture: Option<Gesture>,
    /// A left click to turn into a selection (taken by whoever selects).
    pub click: Option<Click>,
    /// A right click without flying: where, in logical pixels. It asks for the
    /// menu of what is there.
    pub context: Option<Vec2>,
    /// The left button went down on the camera's behalf (empty space, or
    /// with Alt): the gizmo leaves it alone until it goes up.
    pub left_is_camera: bool,
}

/// A left press that is still a click: it becomes a slide when the mouse moves.
#[derive(Clone, Copy)]
struct Press {
    at: Vec2,
    combine: Combine,
    moved: f32,
}

/// Pixels the mouse can move before a click becomes a drag.
const CLICK_SLOP: f32 = 4.0;
const LOOK_SENSITIVITY: f32 = 0.004;
/// Slide: metres per pixel for each m/s of camera speed.
const SLIDE_PER_PIXEL: f32 = 0.01;
/// Wheel: metres per notch for each m/s of camera speed.
const WHEEL_STEP: f32 = 0.2;
/// Dolly: the distance halves after this many pixels.
const DOLLY_HALVING_PIXELS: f32 = 140.0;
/// The pivot when nothing is under the middle of the view.
const DEFAULT_PIVOT_DISTANCE: f32 = 10.0;

/// The state of a drag between one frame and the next.
///
/// The game is a child window of another process: if the editor takes back
/// the focus or the mouse capture, Bevy stops receiving key presses and
/// also releases. A drag starts when Bevy sees the button pressed in the
/// viewport; from there on the physical state of the button rules, if during the
/// drag it was seen pressed. With only window messages (tests,
/// remote control) the physical button is never pressed and Bevy's state counts.
#[derive(Default)]
pub struct Drag {
    gesture: Option<Gesture>,
    /// The button was seen physically pressed during this drag.
    physical: bool,
    mouse: MouseSource,
    /// The cursor hidden and unbounded; it goes back as it was when the drag ends.
    cursor: Option<crate::host_window::CapturedCursor>,
    /// Orbit, dolly, pan: the point the camera turns around or moves relative to.
    pivot: Vec3,
    /// A left press that may still be a click.
    press: Option<Press>,
    /// The right press that started this flight, a click until the camera moves.
    right: Option<Press>,
}

/// What a right button released leaves behind: a click, unless it was a flight.
fn right_click(press: Option<Press>) -> Option<Vec2> {
    press.filter(|press| press.moved < CLICK_SLOP).map(|press| press.at)
}

#[derive(Debug, PartialEq)]
pub enum DragStep {
    Idle,
    Dragging { started: bool },
    /// The drag ended in this frame. With `lost_release` to Bevy the release
    /// did not arrive: it must be removed from there, or the drag would restart by itself.
    Ended { lost_release: bool },
}

impl Drag {
    /// Follows the button of `gesture` (the one in progress, or the one that would start).
    fn step(&mut self, gesture: Gesture, bevy_down: bool, physical_down: Option<bool>) -> DragStep {
        if self.gesture.is_none() && !bevy_down {
            return DragStep::Idle;
        }
        let started = self.gesture.is_none();
        self.gesture = Some(gesture);
        self.physical |= physical_down == Some(true);
        let down = if self.physical { physical_down == Some(true) } else { bevy_down };
        if down {
            return DragStep::Dragging { started };
        }
        self.end();
        DragStep::Ended { lost_release: bevy_down }
    }

    fn end(&mut self) {
        self.gesture = None;
        self.physical = false;
        self.cursor = None;
        self.mouse = MouseSource::default();
    }

    /// A movement key: in a physical drag only the physical state counts, so
    /// a release that Bevy did not receive does not leave the key pressed.
    fn held(&self, bevy: bool, physical: Option<bool>) -> bool {
        match physical {
            Some(down) if self.physical => down,
            _ => bevy,
        }
    }
}

/// For how long a mouse source that has spoken silences the fallback ones.
const SOURCE_HOLD: f32 = 0.25;

/// Where the mouse movement comes from when the cursor is not grabbed: raw
/// input or `CursorMoved`. The same movement can arrive from both in different
/// frames: as long as the first speaks, the second is ignored.
#[derive(Default)]
struct MouseSource {
    /// How long the silence imposed by the raw input still lasts.
    hold: f32,
}

impl MouseSource {
    fn pick(&mut self, [raw, cursor]: [Vec2; 2], dt: f32) -> Vec2 {
        if raw != Vec2::ZERO {
            self.hold = SOURCE_HOLD;
            return raw;
        }
        if self.hold > 0.0 {
            self.hold -= dt;
            return Vec2::ZERO;
        }
        cursor
    }
}

const MOVE_KEYS: [KeyCode; 8] = [
    KeyCode::KeyW,
    KeyCode::KeyA,
    KeyCode::KeyS,
    KeyCode::KeyD,
    KeyCode::KeyQ,
    KeyCode::KeyE,
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
];

/// Alt is down, in Bevy or (with the editor in front) on the keyboard: with
/// the keyboard on the editor the game does not see the key.
pub(super) fn alt_down(keys: &ButtonInput<KeyCode>, in_front: bool) -> bool {
    keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) || (in_front && physical::key_down(KeyCode::AltLeft) == Some(true))
}

/// The same for Shift.
pub(super) fn shift_down(keys: &ButtonInput<KeyCode>, in_front: bool) -> bool {
    keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) || (in_front && physical::key_down(KeyCode::ShiftLeft) == Some(true))
}

/// The same for Ctrl.
fn ctrl_down(keys: &ButtonInput<KeyCode>, in_front: bool) -> bool {
    keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) || (in_front && physical::key_down(KeyCode::ControlLeft) == Some(true))
}

/// The camera in the viewport: right button to look and fly,
/// left button to slide on the ground and turn, middle button to pan, with
/// Alt the left button orbits around the pivot, the right one dollies and the
/// middle one pans; the wheel moves forward and back. A left click without
/// moving becomes [`Navigation::click`].
#[allow(clippy::too_many_arguments)]
pub fn navigate(
    state: Res<super::EditorState>,
    time: Res<Time<Real>>,
    mut input: ResMut<EditorInput>,
    mut navigation: ResMut<Navigation>,
    gizmo: Res<super::gizmo::GizmoDrag>,
    handles: Res<super::component_handles::Handles>,
    radius: Res<super::handles::RadiusHandles>,
    mut cursor: MessageReader<CursorMoved>,
    mut camera: Query<(&mut Transform, &mut EditorCamera, &Projection)>,
    places: Query<&GlobalTransform>,
    window: Query<(&Window, &bevy::window::RawHandleWrapper), With<bevy::window::PrimaryWindow>>,
    mut picker: super::picking::Picker,
    mut drag: Local<Drag>,
    _main_thread: bevy::ecs::system::NonSendMarker,
) {
    // Cursor movement in the window, if the raw input does not arrive: the
    // game window is a child of another process and Windows sends it the "raw"
    // mouse movements only when the process is in the foreground.
    let cursor_delta: Vec2 = cursor.read().filter_map(|moved| moved.delta).sum();
    let Ok((mut transform, mut camera, projection)) = camera.single_mut() else {
        return;
    };
    if state.viewing_game() {
        drag.end();
        drag.press = None;
        drag.right = None;
        *navigation = Navigation::default();
        return;
    }
    let EditorInput { keys, buttons, motion, scroll } = &mut *input;
    let (window, handle) = match window.single() {
        Ok((window, handle)) => (Some(window), crate::host_window::hwnd_of(handle)),
        Err(_) => (None, None),
    };
    let hwnd = handle;
    let pointer = window.and_then(Window::cursor_position);
    // With another application in the foreground (Alt+Tab) the pressed key is not for us.
    let in_front = hwnd.is_some_and(crate::host_window::in_foreground);
    let alt = alt_down(keys, in_front);

    // A left press: the gizmo's (on a handle), the brush's, or the camera's.
    if buttons.just_pressed(MouseButton::Left) && drag.gesture.is_none() {
        // A handle of the gizmo is the gizmo's, also with Alt (it duplicates);
        // so is a component handle or a radius under the cursor.
        navigation.left_is_camera = gizmo.hovered().is_none() && !handles.busy() && !radius.is_busy() && !state.click_is_taken();
        if navigation.left_is_camera && !alt {
            drag.press = pointer.map(|at| Press { at, combine: Combine::from_keys(ctrl_down(keys, in_front), shift_down(keys, in_front)), moved: 0.0 });
        }
    }
    if !buttons.pressed(MouseButton::Left) && drag.gesture.is_none_or(|gesture| gesture.button() != MouseButton::Left) {
        // Released without moving: a click.
        if let Some(press) = drag.press.take() {
            navigation.click = Some(Click { at: press.at, combine: press.combine });
        }
        navigation.left_is_camera = false;
    }

    // Which gesture is in progress, or starts now.
    let wanted = drag.gesture.or_else(|| {
        if buttons.pressed(MouseButton::Right) {
            Some(if alt { Gesture::Dolly } else { Gesture::Fly })
        } else if buttons.pressed(MouseButton::Middle) {
            Some(Gesture::Pan)
        } else if buttons.pressed(MouseButton::Left) && navigation.left_is_camera {
            match drag.press {
                // A click until the mouse moves.
                Some(press) if press.moved < CLICK_SLOP => None,
                Some(_) => Some(Gesture::Slide),
                None => alt.then_some(Gesture::Orbit),
            }
        } else {
            None
        }
    });
    let pixel_delta = |drag: &mut Drag| match &mut drag.cursor {
        Some(cursor) => cursor.movement(),
        None => drag.mouse.pick([*motion, cursor_delta], time.delta_secs()),
    };
    let Some(gesture) = wanted else {
        if let (Some(press), Some(at)) = (&mut drag.press, pointer) {
            press.moved = press.moved.max(at.distance(press.at));
        }
        navigation.gesture = None;
        // The wheel without a button: forward and back.
        if scroll.y != 0.0 && !buttons.pressed(MouseButton::Right) {
            let step = camera.speed * WHEEL_STEP * scroll.y.signum();
            let ahead = transform.forward().as_vec3();
            transform.translation += ahead * step;
        }
        return;
    };
    let physical_down = physical::button_down(gesture.button()).map(|down| down && in_front);
    let just_started;
    match drag.step(gesture, buttons.pressed(gesture.button()), physical_down) {
        DragStep::Idle => {
            navigation.gesture = None;
            return;
        }
        DragStep::Ended { lost_release } => {
            navigation.gesture = None;
            if lost_release {
                buttons.release(gesture.button());
                release_stale_keys(keys);
            }
            navigation.context = right_click(drag.right.take()).filter(|_| gesture == Gesture::Fly && !state.click_is_taken());
            if gesture == Gesture::Slide || gesture == Gesture::Orbit {
                navigation.left_is_camera = false;
            }
            // The keyboard goes back to the editor (text fields, shortcuts).
            if gesture.uses_keys()
                && let Some(hwnd) = hwnd
            {
                crate::host_window::focus_editor(hwnd);
            }
            return;
        }
        DragStep::Dragging { started } => {
            just_started = started;
            if started {
                drag.press = None;
                drag.right = pointer.filter(|_| gesture == Gesture::Fly).map(|at| Press { at, combine: Combine::Replace, moved: 0.0 });
                // Keys left pressed in Bevy from before (lost releases): start clean again.
                if drag.physical && gesture.uses_keys() {
                    release_stale_keys(keys);
                }
                if matches!(gesture, Gesture::Orbit | Gesture::Dolly | Gesture::Pan) {
                    drag.pivot = pivot(gesture, &state, &places, &transform, pointer, window, &mut picker);
                }
            }
        }
    }
    navigation.gesture = Some(gesture);
    // The keyboard focus stays with the game for the whole flight, even if
    // the editor takes it back (popups, window reactivation).
    if gesture.uses_keys()
        && let Some(hwnd) = hwnd
    {
        crate::host_window::focus(hwnd);
    }
    // The cursor is grabbed only with the button really pressed: with only
    // window messages (tests, remote control) it belongs to someone else.
    if drag.physical && drag.cursor.is_none() {
        drag.cursor = hwnd.and_then(crate::host_window::CapturedCursor::take);
    }
    let delta = pixel_delta(&mut drag);
    if let Some(press) = &mut drag.right {
        // The first frame may hold the way the mouse made to get here.
        if !just_started {
            press.moved += delta.length();
        }
        if scroll.y != 0.0 {
            press.moved = f32::INFINITY;
        }
    }
    let place = Place { translation: transform.translation, yaw: camera.yaw, pitch: camera.pitch };
    let moved = match gesture {
        Gesture::Fly => {
            if scroll.y != 0.0 {
                camera.speed = CameraSpeed::clamp(camera.speed * 1.2_f32.powf(scroll.y.signum()));
                camera.speed_changed = true;
            }
            let mut place = look(place, delta);
            let held = |key: KeyCode| drag.held(keys.pressed(key), physical::key_down(key));
            let rotation = place.rotation();
            let forward = rotation * Vec3::NEG_Z;
            let right = look_right(rotation);
            let mut direction = Vec3::ZERO;
            for (key, axis) in [
                (KeyCode::KeyW, forward),
                (KeyCode::KeyS, -forward),
                (KeyCode::KeyD, right),
                (KeyCode::KeyA, -right),
                (KeyCode::KeyE, UP),
                (KeyCode::KeyQ, -UP),
            ] {
                if held(key) {
                    direction += axis;
                }
            }
            // Flying with the keys alone is not a click either.
            let flown = direction != Vec3::ZERO;
            let boost = if held(KeyCode::ShiftLeft) || held(KeyCode::ShiftRight) { 3.0 } else { 1.0 };
            place.translation += direction.normalize_or_zero() * camera.speed * boost * time.delta_secs();
            if flown && let Some(press) = &mut drag.right {
                press.moved = f32::INFINITY;
            }
            place
        }
        Gesture::Slide => slide(place, delta, camera.speed * SLIDE_PER_PIXEL),
        Gesture::Pan => {
            let per_pixel = world_per_pixel(place.translation.distance(drag.pivot), projection, window);
            pan(place, delta, per_pixel)
        }
        Gesture::Orbit => orbit(place, drag.pivot, delta),
        Gesture::Dolly => dolly(place, drag.pivot, delta),
    };
    camera.yaw = moved.yaw;
    camera.pitch = moved.pitch;
    transform.translation = moved.translation;
    transform.rotation = moved.rotation();
}

/// Where the camera is and where it looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub translation: Vec3,
    pub yaw: f32,
    pub pitch: f32,
}

/// The pitch stops short of straight up and down.
const PITCH_LIMIT: f32 = 1.54;

impl Place {
    pub fn rotation(self) -> Quat {
        look_angles(self.yaw, self.pitch)
    }
}

/// Turning in place: right is a turn to the right, up a look upwards.
pub fn look(place: Place, delta: Vec2) -> Place {
    Place {
        yaw: place.yaw + delta.x * LOOK_SENSITIVITY,
        pitch: (place.pitch - delta.y * LOOK_SENSITIVITY).clamp(-PITCH_LIMIT, PITCH_LIMIT),
        ..place
    }
}

/// The left drag: left and right turn, up and down move forward and
/// back on the ground (the height stays), `per_pixel` metres per pixel.
pub fn slide(place: Place, delta: Vec2, per_pixel: f32) -> Place {
    let yaw = place.yaw + delta.x * LOOK_SENSITIVITY;
    let ahead = Quat::from_rotation_z(yaw) * FORWARD;
    Place { translation: place.translation - ahead * delta.y * per_pixel, yaw, ..place }
}

/// The camera moves with the mouse, in the plane of the picture: right to the
/// right, up upwards (not inverted).
pub fn pan(place: Place, delta: Vec2, per_pixel: f32) -> Place {
    let rotation = place.rotation();
    let (right, top) = (look_right(rotation), rotation * Vec3::Y);
    Place { translation: place.translation + (right * delta.x - top * delta.y) * per_pixel, ..place }
}

/// Around `pivot`: the camera turns as when looking around and moves with the
/// turn, so the pivot stays where it is in the picture and at the same distance.
pub fn orbit(place: Place, pivot: Vec3, delta: Vec2) -> Place {
    let turned = look(place, delta);
    let turn = turned.rotation() * place.rotation().inverse();
    Place { translation: pivot + turn * (place.translation - pivot), ..turned }
}

/// Towards the pivot (mouse right or up) or away from it, without turning.
pub fn dolly(place: Place, pivot: Vec3, delta: Vec2) -> Place {
    let offset = place.translation - pivot;
    let distance = offset.length();
    if distance < 1e-4 {
        return place;
    }
    let wanted = (distance * 0.5_f32.powf((delta.x - delta.y) / DOLLY_HALVING_PIXELS)).max(0.05);
    Place { translation: pivot + offset / distance * wanted, ..place }
}

/// World units per pixel at `distance` from the camera, so a pan moves what is
/// there as much as the mouse moves.
fn world_per_pixel(distance: f32, projection: &Projection, window: Option<&Window>) -> f32 {
    let height = window.map_or(720.0, |window| window.height()).max(1.0);
    let fov = match projection {
        Projection::Perspective(view) => view.fov,
        _ => std::f32::consts::FRAC_PI_4,
    };
    distance.max(0.5) * 2.0 * (fov / 2.0).tan() / height
}

/// What an orbit turns around: the selection if it is in the picture,
/// otherwise what is in the middle of the view (under the cursor for a pan),
/// otherwise a point ahead.
fn pivot(
    gesture: Gesture,
    state: &super::EditorState,
    places: &Query<&GlobalTransform>,
    camera: &Transform,
    pointer: Option<Vec2>,
    window: Option<&Window>,
    picker: &mut super::picking::Picker,
) -> Vec3 {
    let forward = camera.forward().as_vec3();
    if gesture != Gesture::Pan {
        let selected: Vec<Vec3> = state.selection.iter().filter_map(|entity| places.get(*entity).ok()).map(GlobalTransform::translation).collect();
        if !selected.is_empty() {
            let centre = selected.iter().sum::<Vec3>() / selected.len() as f32;
            if picker.on_screen(centre) {
                return centre;
            }
        }
    }
    let middle = window.map(|window| Vec2::new(window.width(), window.height()) / 2.0);
    let at = if gesture == Gesture::Pan { pointer.or(middle) } else { middle };
    at.and_then(|at| picker.hit_point(at))
        .filter(|hit| (*hit - camera.translation).dot(forward) > 0.05)
        .unwrap_or(camera.translation + forward * DEFAULT_PIVOT_DISTANCE)
}

/// Releases in Bevy the movement keys that are not physically pressed.
fn release_stale_keys(keys: &mut ButtonInput<KeyCode>) {
    for key in MOVE_KEYS {
        if keys.pressed(key) && physical::key_down(key) == Some(false) {
            keys.release(key);
        }
    }
}

/// The physical state of keys and mouse, read from the system and not from the
/// window's events. `None` where it cannot be read.
mod physical {
    use bevy::prelude::{KeyCode, MouseButton};

    #[cfg(windows)]
    fn down(vk: u16) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        // SAFETY: GetAsyncKeyState accepts any key code.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
    }

    /// A mouse button, taking swapped buttons into account (left-handed):
    /// GetAsyncKeyState reads the physical buttons.
    pub fn button_down(button: MouseButton) -> Option<bool> {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
            // SAFETY: reading a system metric.
            let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
            let vk = match button {
                MouseButton::Left => if swapped { 0x02 } else { 0x01 },
                MouseButton::Right => if swapped { 0x01 } else { 0x02 },
                MouseButton::Middle => 0x04,
                _ => return None,
            };
            Some(down(vk))
        }
        #[cfg(not(windows))]
        {
            let _ = button;
            None
        }
    }

    pub fn key_down(key: KeyCode) -> Option<bool> {
        let vk: u16 = match key {
            KeyCode::KeyW => 0x57,
            KeyCode::KeyA => 0x41,
            KeyCode::KeyS => 0x53,
            KeyCode::KeyD => 0x44,
            KeyCode::KeyQ => 0x51,
            KeyCode::KeyE => 0x45,
            KeyCode::ShiftLeft => 0xA0,
            KeyCode::ShiftRight => 0xA1,
            // Either Alt, either Shift, either Ctrl.
            KeyCode::AltLeft | KeyCode::AltRight => 0x12,
            KeyCode::ControlLeft | KeyCode::ControlRight => 0x11,
            _ => return None,
        };
        #[cfg(windows)]
        {
            Some(down(vk))
        }
        #[cfg(not(windows))]
        {
            let _ = vk;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAGGING: DragStep = DragStep::Dragging { started: false };

    #[test]
    fn a_drag_survives_a_lost_focus_and_ends_on_the_real_release() {
        let mut drag = Drag::default();
        // Starts only with the key seen by Bevy (pressed in the viewport).
        assert_eq!(drag.step(Gesture::Fly, false, Some(true)), DragStep::Idle);
        assert_eq!(drag.step(Gesture::Fly, true, Some(true)), DragStep::Dragging { started: true });
        // The editor takes back focus and capture: Bevy no longer sees the key.
        assert_eq!(drag.step(Gesture::Fly, false, Some(true)), DRAGGING);
        assert_eq!(drag.step(Gesture::Fly, false, Some(false)), DragStep::Ended { lost_release: false });
        assert!(drag.gesture.is_none());
    }

    /// A wood that a graph makes is an area, a point is a point.
    #[test]
    fn an_area_is_framed_whole() {
        let mut world = World::new();
        let at = Vec3::new(100.0, 0.0, 0.0);
        let area = super::super::FramedAs(bevy::camera::primitives::Aabb::from_min_max(Vec3::splat(-50.0), Vec3::splat(50.0)));
        let wood = world.spawn((GlobalTransform::from_translation(at), area)).id();
        let point = world.spawn(GlobalTransform::from_translation(at)).id();
        // It looks at the horizon.
        let camera = world.spawn((EditorCamera::default(), Transform::from_rotation(look_angles(0.3, 0.0)), Projection::default())).id();
        let mut from = |entity: Entity| {
            world.insert_resource(super::super::EditorState { selection: vec![entity].into(), ..default() });
            world.run_system_cached_with(frame, None).unwrap().unwrap();
            world.get::<Transform>(camera).unwrap().translation - at
        };
        // As the camera is turned.
        let near = from(point);
        assert!(near.length() < 10.0 && near.z.abs() < 0.01, "{near}");
        // From above: around it there may be hills.
        let far = from(wood);
        assert!(far.length() > 50.0 * 3f32.sqrt() && far.z > 0.6 * far.length(), "{far}");
    }

    /// The level of a game arrives after the editor camera.
    #[test]
    fn the_view_starts_from_the_camera_of_the_level() {
        let level_camera = Transform::from_xyz(-566.0, -164.0, 28.0).with_rotation(look_angles(2.0, -0.1));
        let arrives = |app: &mut App| {
            app.world_mut().spawn((Camera::default(), bevy::camera::RenderTarget::Image(Handle::<Image>::default().into()), GlobalTransform::IDENTITY));
            app.update();
            app.world_mut().spawn((Camera::default(), GlobalTransform::from(level_camera)));
            app.update();
        };
        let view = |app: &mut App| *app.world_mut().query_filtered::<&Transform, With<EditorCamera>>().single(app.world()).unwrap();
        let new = || {
            let mut app = App::new();
            app.add_systems(PostStartup, spawn_editor_camera).add_systems(Update, start_from_the_level);
            app.update();
            app
        };

        let mut app = new();
        arrives(&mut app);
        let seen = view(&mut app);
        assert!(seen.translation.abs_diff_eq(level_camera.translation, 0.01) && seen.rotation.angle_between(level_camera.rotation) < 0.01, "{seen:?}");
        // Only once: from here on the view belongs to the user.
        let mut camera = app.world_mut().query_filtered::<&mut Transform, With<EditorCamera>>();
        camera.single_mut(app.world_mut()).unwrap().translation = Vec3::ONE;
        app.update();
        assert_eq!(view(&mut app).translation, Vec3::ONE);

        // Who moved before the level came stays there.
        let mut app = new();
        let mut camera = app.world_mut().query_filtered::<&mut Transform, With<EditorCamera>>();
        camera.single_mut(app.world_mut()).unwrap().translation = Vec3::X;
        arrives(&mut app);
        assert_eq!(view(&mut app).translation, Vec3::X);

        // Another level: from its camera, and not from one that is looked through at times. One
        // without a camera: from where the view was, also when it gets a camera later.
        let close = |app: &mut App| {
            let level: Vec<Entity> = app.world_mut().query_filtered::<Entity, (With<Camera>, Without<EditorCamera>)>().iter(app.world()).collect();
            level.into_iter().for_each(|camera| _ = app.world_mut().despawn(camera));
        };
        close(&mut app);
        app.world_mut().spawn((Camera::default(), StandbyCamera, GlobalTransform::from_xyz(9.0, 9.0, 9.0)));
        app.world_mut().spawn((Camera::default(), GlobalTransform::from(level_camera)));
        look_from_the_level(app.world_mut());
        app.update();
        assert!(view(&mut app).translation.abs_diff_eq(level_camera.translation, 0.01));
        close(&mut app);
        look_from_the_level(app.world_mut());
        app.update();
        app.world_mut().spawn((Camera::default(), GlobalTransform::from_xyz(5.0, 5.0, 5.0)));
        app.update();
        assert!(view(&mut app).translation.abs_diff_eq(level_camera.translation, 0.01));
    }

    #[test]
    fn in_play_the_cameras_draw_that_the_game_lets_draw() {
        let mut app = App::new();
        app.init_resource::<super::super::EditorState>().add_systems(Update, choose_active_camera);
        let editor = app.world_mut().spawn((Camera::default(), EditorCamera::default())).id();
        let player = app.world_mut().spawn(Camera::default()).id();
        let replay = app.world_mut().spawn(Camera { is_active: false, ..default() }).id();
        let step = |app: &mut App, playing, ejected| {
            let mut state = app.world_mut().resource_mut::<super::super::EditorState>();
            (state.playing, state.ejected) = (playing, ejected);
            app.update();
            app.update();
            [editor, player, replay].map(|camera| app.world().get::<Camera>(camera).unwrap().is_active)
        };
        let turn = |app: &mut App, camera, on| app.world_mut().get_mut::<Camera>(camera).unwrap().is_active = on;
        assert_eq!(step(&mut app, false, false), [true, false, false]);
        assert_eq!(step(&mut app, true, false), [false, true, false], "one camera draws, as in the game on its own");
        // The game goes to the other one, and is left and taken again meanwhile.
        turn(&mut app, player, false);
        turn(&mut app, replay, true);
        assert_eq!(step(&mut app, true, false), [false, false, true]);
        assert_eq!(step(&mut app, true, true), [true, false, false]);
        assert_eq!(step(&mut app, true, false), [false, false, true]);
        // After Stop the next Play begins as the first did.
        assert_eq!(step(&mut app, false, false), [true, false, false]);
        assert_eq!(step(&mut app, true, false), [false, true, false]);
    }

    #[test]
    fn a_right_press_is_a_click_until_the_camera_moves() {
        let press = |moved| Some(Press { at: Vec2::new(10.0, 20.0), combine: Combine::Replace, moved });
        assert_eq!(right_click(press(0.0)), Some(Vec2::new(10.0, 20.0)));
        assert_eq!(right_click(press(CLICK_SLOP - 1.0)), Some(Vec2::new(10.0, 20.0)), "a hand is never still");
        assert_eq!(right_click(press(CLICK_SLOP)), None);
        assert_eq!(right_click(press(f32::INFINITY)), None, "flown with the keys");
        assert_eq!(right_click(None), None);
    }

    #[test]
    fn a_release_bevy_never_received_ends_the_drag() {
        let mut drag = Drag::default();
        drag.step(Gesture::Pan, true, Some(true));
        assert_eq!(drag.step(Gesture::Pan, true, Some(false)), DragStep::Ended { lost_release: true });
        // The caller released the key in Bevy: it does not restart.
        assert_eq!(drag.step(Gesture::Pan, false, Some(false)), DragStep::Idle);
    }

    #[test]
    fn posted_messages_drag_with_the_state_seen_by_bevy() {
        let mut drag = Drag::default();
        assert_eq!(drag.step(Gesture::Orbit, true, Some(false)), DragStep::Dragging { started: true });
        assert_eq!(drag.step(Gesture::Orbit, true, Some(false)), DRAGGING);
        assert!(drag.held(true, Some(false)));
        assert_eq!(drag.step(Gesture::Orbit, false, Some(false)), DragStep::Ended { lost_release: false });
    }

    #[test]
    fn a_lost_key_release_does_not_keep_the_camera_moving() {
        let mut drag = Drag::default();
        drag.step(Gesture::Fly, true, Some(true));
        assert!(!drag.held(true, Some(false)));
        assert!(drag.held(false, Some(true)));
    }

    #[test]
    fn the_same_mouse_movement_is_not_counted_twice() {
        let mut source = MouseSource::default();
        let step = Vec2::X;
        assert_eq!(source.pick([step, step], 0.016), step);
        // The cursor moves one frame after the raw input: it is the same movement.
        assert_eq!(source.pick([Vec2::ZERO, step], 0.016), Vec2::ZERO);
        // The raw input is really silent: the cursor takes over.
        for _ in 0..20 {
            source.pick([Vec2::ZERO; 2], 0.016);
        }
        assert_eq!(source.pick([Vec2::ZERO, step], 0.016), step);
    }

    fn start() -> Place {
        Place { translation: Vec3::new(-10.0, 0.0, 2.0), yaw: 0.0, pitch: 0.0 }
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        a.distance(b) < 1e-3
    }

    #[test]
    fn sliding_moves_on_the_ground_and_turns() {
        // Mouse up: forward along X, the height stays.
        let ahead = slide(start(), Vec2::new(0.0, -100.0), 0.05);
        assert!(close(ahead.translation, Vec3::new(-5.0, 0.0, 2.0)), "{ahead:?}");
        // Looking down, it still moves on the ground.
        let down = slide(Place { pitch: -1.0, ..start() }, Vec2::new(0.0, -100.0), 0.05);
        assert!((down.translation.z - 2.0).abs() < 1e-5);
        // Mouse right: a turn to the right, no movement.
        let turned = slide(start(), Vec2::new(100.0, 0.0), 0.05);
        assert!(turned.yaw > 0.0 && close(turned.translation, start().translation));
    }

    #[test]
    fn panning_moves_with_the_mouse_in_the_picture() {
        // Looking along X: the right of the picture is +Y, its top +Z.
        let moved = pan(start(), Vec2::new(10.0, 0.0), 0.1);
        assert!(close(moved.translation, Vec3::new(-10.0, 1.0, 2.0)), "{moved:?}");
        // Mouse up (y decreases on screen): the camera goes up.
        let up = pan(start(), Vec2::new(0.0, -10.0), 0.1);
        assert!(close(up.translation, Vec3::new(-10.0, 0.0, 3.0)), "{up:?}");
        assert_eq!(up.yaw, 0.0);
    }

    #[test]
    fn orbiting_keeps_the_pivot_still_in_the_picture() {
        let pivot = Vec3::new(0.0, 3.0, 0.5);
        let place = start();
        let before = place.rotation().inverse() * (pivot - place.translation);
        let turned = orbit(place, pivot, Vec2::new(120.0, -40.0));
        let after = turned.rotation().inverse() * (pivot - turned.translation);
        assert!(close(before, after), "{before} → {after}");
        assert!((turned.translation.distance(pivot) - place.translation.distance(pivot)).abs() < 1e-3);
        assert!(turned.yaw > 0.0 && turned.pitch > 0.0);
        // Past the top the pitch stops, and the pivot still stays put.
        let over = orbit(place, pivot, Vec2::new(0.0, -10_000.0));
        assert!((over.pitch - PITCH_LIMIT).abs() < 1e-5);
        assert!(close(before, over.rotation().inverse() * (pivot - over.translation)));
    }

    #[test]
    fn dollying_moves_along_the_line_to_the_pivot() {
        let pivot = Vec3::ZERO;
        let place = start();
        let distance = place.translation.length();
        let closer = dolly(place, pivot, Vec2::new(DOLLY_HALVING_PIXELS, 0.0));
        assert!((closer.translation.length() - distance / 2.0).abs() < 1e-3);
        assert!(closer.translation.normalize().distance(place.translation.normalize()) < 1e-4);
        let farther = dolly(place, pivot, Vec2::new(0.0, DOLLY_HALVING_PIXELS));
        assert!((farther.translation.length() - distance * 2.0).abs() < 1e-3);
        // Never through the pivot.
        assert!(dolly(place, pivot, Vec2::new(1e6, 0.0)).translation.length() > 0.0);
    }

    #[test]
    fn a_pan_moves_what_is_at_the_pivot_as_much_as_the_mouse() {
        let projection = Projection::Perspective(PerspectiveProjection { fov: std::f32::consts::FRAC_PI_2, ..default() });
        // 90° on 720 pixels: at 10 m the picture is 20 m tall.
        assert!((world_per_pixel(10.0, &projection, None) - 20.0 / 720.0).abs() < 1e-5);
    }

    #[test]
    fn systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(navigate).initialize(&mut world);
        IntoSystem::into_system(choose_active_camera).initialize(&mut world);
        IntoSystem::into_system(spawn_editor_camera).initialize(&mut world);
        IntoSystem::into_system(start_from_the_level).initialize(&mut world);
    }
}
