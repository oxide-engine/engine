//! The editor's free-flying camera, as in Unreal: hold the right button to
//! look around, WASD to move, Q/E to go down and up, the wheel (with the
//! right button down) to change speed.

use super::EditorOnly;
use super::play_view::EditorInput;
use bevy::prelude::*;
use oxide_axes::{UP, angles_of, look_angles, look_right};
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
    places: Query<(&GlobalTransform, Option<&bevy::camera::primitives::Aabb>)>,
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
    for &root in &state.selection {
        let mut volume = false;
        let parts = parts.iter().filter(|(_, part)| part.0 == root).map(|(entity, _)| entity);
        for entity in std::iter::once(root).chain(children.iter_descendants(root)).chain(parts) {
            let Ok((place, Some(aabb))) = places.get(entity) else { continue };
            volume = true;
            for corner in 0..8 {
                let side = Vec3::new(sign(corner, 1), sign(corner, 2), sign(corner, 4));
                grow(place.transform_point(Vec3::from(aabb.center) + Vec3::from(aabb.half_extents) * side));
            }
        }
        if !volume && let Ok((place, _)) = places.get(root) {
            let half = Vec3::splat(POINT_RADIUS / 3f32.sqrt());
            grow(place.translation() - half);
            grow(place.translation() + half);
        }
    }
    let Some((min, max)) = bounds else { return Ok(serde_json::Value::Null) };
    let place = framing((min + max) / 2.0, (max - min).length() / 2.0, *transform, projection);
    camera.look_from(&mut transform, place);
    Ok(serde_json::Value::Null)
}

fn sign(corner: u32, bit: u32) -> f32 {
    if corner & bit == 0 { -1.0 } else { 1.0 }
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

const LOOK_SENSITIVITY: f32 = 0.004;

/// The editor camera starts from where the game camera looks, if there is one.
pub fn spawn_editor_camera(
    mut commands: Commands,
    cameras: Query<(&Transform, Option<&bevy::camera::RenderTarget>), (With<Camera>, Without<EditorCamera>, Without<EditorOnly>)>,
) {
    // Only the cameras that draw on the window: those on an image (for
    // example the renderer's capture cameras) are not "the game's view".
    let start = cameras
        .iter()
        .filter(|(_, target)| !matches!(target, Some(bevy::camera::RenderTarget::Image(_))))
        .map(|(transform, _)| *transform)
        .next()
        .unwrap_or_else(|| Transform::from_xyz(-6.0, -4.0, 3.0).looking_at(Vec3::ZERO, UP));
    let (yaw, pitch) = angles_of(start.rotation);
    commands.spawn((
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
}

/// In the editor the scene is seen from the editor camera: the game's cameras
/// stay in the world (and in saved scenes) but do not draw. During
/// Play-In-Editor it is the opposite, as when you press Play in Unreal.
pub fn choose_active_camera(
    state: Res<super::EditorState>,
    // The `EditorOnly` cameras that are not the editor camera (for example the
    // renderer's capture cameras) manage their own activity.
    mut game: Query<&mut Camera, (Without<EditorCamera>, Without<EditorOnly>)>,
    mut editor: Query<&mut Camera, With<EditorCamera>>,
) {
    let game_view = state.viewing_game();
    for mut camera in &mut game {
        if camera.is_active != game_view {
            camera.is_active = game_view;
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

/// The state of the flight between one frame and the next.
///
/// The game is a child window of another process: if the editor takes back
/// the focus or the mouse capture, Bevy stops receiving key presses and
/// also releases. The flight starts when Bevy sees the right button pressed in the
/// viewport; from there on the physical state of the button rules, if during the
/// flight it was seen pressed. With only window messages (tests,
/// remote control) the physical button is never pressed and Bevy's state counts.
#[derive(Default)]
pub struct Flight {
    active: bool,
    /// The right button was seen physically pressed during this flight.
    physical: bool,
    mouse: MouseSource,
    /// The cursor hidden and unbounded; it goes back as it was when the flight ends.
    cursor: Option<crate::host_window::CapturedCursor>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FlightStep {
    Idle,
    Flying { started: bool },
    /// The flight ended in this frame. With `lost_release` to Bevy the release
    /// did not arrive: it must be removed from there, or the flight would restart by itself.
    Ended { lost_release: bool },
}

impl Flight {
    fn step(&mut self, bevy_down: bool, physical_down: Option<bool>) -> FlightStep {
        if !self.active && !bevy_down {
            return FlightStep::Idle;
        }
        let started = !self.active;
        self.active = true;
        self.physical |= physical_down == Some(true);
        let down = if self.physical { physical_down == Some(true) } else { bevy_down };
        if down {
            return FlightStep::Flying { started };
        }
        *self = Self::default();
        FlightStep::Ended { lost_release: bevy_down }
    }

    /// A movement key: in a physical flight only the physical state counts, so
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

#[allow(clippy::too_many_arguments)]
pub fn fly(
    state: Res<super::EditorState>,
    time: Res<Time<Real>>,
    mut input: ResMut<EditorInput>,
    mut cursor: MessageReader<CursorMoved>,
    mut camera: Query<(&mut Transform, &mut EditorCamera)>,
    window: Query<&bevy::window::RawHandleWrapper, With<bevy::window::PrimaryWindow>>,
    mut flight: Local<Flight>,
    _main_thread: bevy::ecs::system::NonSendMarker,
) {
    // Cursor movement in the window, if the raw input does not arrive: the
    // game window is a child of another process and Windows sends it the "raw"
    // mouse movements only when the process is in the foreground.
    let cursor_delta: Vec2 = cursor.read().filter_map(|moved| moved.delta).sum();
    let Ok((mut transform, mut camera)) = camera.single_mut() else {
        return;
    };
    if state.viewing_game() {
        *flight = Flight::default();
        return;
    }
    let EditorInput { keys, buttons, motion, scroll } = &mut *input;
    let hwnd = window.single().ok().and_then(crate::host_window::hwnd_of);
    // With another application in the foreground (Alt+Tab) the pressed key is not for us.
    let in_front = hwnd.is_some_and(crate::host_window::in_foreground);
    let physical_down = physical::right_button_down().map(|down| down && in_front);
    match flight.step(buttons.pressed(MouseButton::Right), physical_down) {
        FlightStep::Idle => return,
        FlightStep::Ended { lost_release } => {
            if lost_release {
                buttons.release(MouseButton::Right);
                release_stale_keys(keys);
            }
            // The keyboard goes back to the editor (text fields, shortcuts).
            if let Some(hwnd) = hwnd {
                crate::host_window::focus_editor(hwnd);
            }
            return;
        }
        // Keys left pressed in Bevy from before (lost releases): start clean again.
        FlightStep::Flying { started: true } if flight.physical => release_stale_keys(keys),
        FlightStep::Flying { .. } => {}
    }
    // The keyboard focus stays with the game for the whole flight, even if
    // the editor takes it back (popups, window reactivation).
    if let Some(hwnd) = hwnd {
        crate::host_window::focus(hwnd);
    }

    // The cursor is grabbed only with the key really pressed: with only
    // window messages (tests, remote control) it belongs to someone else.
    if flight.physical && flight.cursor.is_none() {
        flight.cursor = hwnd.and_then(crate::host_window::CapturedCursor::take);
    }
    let delta = match &mut flight.cursor {
        Some(cursor) => cursor.movement(),
        None => flight.mouse.pick([*motion, cursor_delta], time.delta_secs()),
    };
    camera.yaw += delta.x * LOOK_SENSITIVITY;
    camera.pitch = (camera.pitch - delta.y * LOOK_SENSITIVITY).clamp(-1.54, 1.54);
    transform.rotation = look_angles(camera.yaw, camera.pitch);

    if scroll.y != 0.0 {
        camera.speed = CameraSpeed::clamp(camera.speed * 1.2_f32.powf(scroll.y.signum()));
        camera.speed_changed = true;
    }

    let held = |key: KeyCode| flight.held(keys.pressed(key), physical::key_down(key));
    let mut direction = Vec3::ZERO;
    let forward = transform.forward().as_vec3();
    let right = look_right(transform.rotation);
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
    let boost = if held(KeyCode::ShiftLeft) || held(KeyCode::ShiftRight) { 3.0 } else { 1.0 };
    transform.translation += direction.normalize_or_zero() * camera.speed * boost * time.delta_secs();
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
    use bevy::prelude::KeyCode;

    #[cfg(windows)]
    fn down(vk: u16) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        // SAFETY: GetAsyncKeyState accepts any key code.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
    }

    /// The right button, taking swapped buttons into account (left-handed):
    /// GetAsyncKeyState reads the physical buttons.
    pub fn right_button_down() -> Option<bool> {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
            // SAFETY: reading a system metric.
            let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
            Some(down(if swapped { 0x01 } else { 0x02 }))
        }
        #[cfg(not(windows))]
        None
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

    const FLYING: FlightStep = FlightStep::Flying { started: false };

    #[test]
    fn flight_survives_a_lost_focus_and_ends_on_the_real_release() {
        let mut flight = Flight::default();
        // Starts only with the key seen by Bevy (pressed in the viewport).
        assert_eq!(flight.step(false, Some(true)), FlightStep::Idle);
        assert_eq!(flight.step(true, Some(true)), FlightStep::Flying { started: true });
        // The editor takes back focus and capture: Bevy no longer sees the key.
        assert_eq!(flight.step(false, Some(true)), FLYING);
        assert_eq!(flight.step(false, Some(false)), FlightStep::Ended { lost_release: false });
        assert!(!flight.active);
    }

    #[test]
    fn a_release_bevy_never_received_ends_the_flight() {
        let mut flight = Flight::default();
        flight.step(true, Some(true));
        assert_eq!(flight.step(true, Some(false)), FlightStep::Ended { lost_release: true });
        // The caller released the key in Bevy: it does not restart.
        assert_eq!(flight.step(false, Some(false)), FlightStep::Idle);
    }

    #[test]
    fn posted_messages_fly_with_the_state_seen_by_bevy() {
        let mut flight = Flight::default();
        assert_eq!(flight.step(true, Some(false)), FlightStep::Flying { started: true });
        assert_eq!(flight.step(true, Some(false)), FLYING);
        assert!(flight.held(true, Some(false)));
        assert_eq!(flight.step(false, Some(false)), FlightStep::Ended { lost_release: false });
    }

    #[test]
    fn a_lost_key_release_does_not_keep_the_camera_moving() {
        let mut flight = Flight::default();
        flight.step(true, Some(true));
        assert!(!flight.held(true, Some(false)));
        assert!(flight.held(false, Some(true)));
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
}
