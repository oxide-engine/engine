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
    /// La rotellina ha cambiato la velocità e l'editor non l'ha ancora letta.
    speed_changed: bool,
}

impl EditorCamera {
    /// La velocità, se la rotellina l'ha cambiata dall'ultima lettura.
    pub(super) fn take_changed_speed(&mut self) -> Option<f32> {
        std::mem::take(&mut self.speed_changed).then_some(self.speed)
    }

    /// Mette la camera in `place`, senza rollio.
    pub fn look_from(&mut self, transform: &mut Transform, place: Transform) {
        (self.yaw, self.pitch) = angles_of(place.rotation);
        transform.translation = place.translation;
        transform.rotation = look_angles(self.yaw, self.pitch);
    }
}

/// `oxide.view.camera`: la camera dell'editor torna dov'era.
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

/// `oxide.view.camera_speed`: la velocità scelta nella barra del viewport.
pub(super) fn set_speed(In(params): In<Option<serde_json::Value>>, mut camera: Query<&mut EditorCamera>) -> bevy::remote::BrpResult {
    let wanted: CameraSpeed = crate::parse_params(params)?;
    let mut camera = camera.single_mut().map_err(|_| crate::internal_error("editor tools are not active"))?;
    camera.speed = CameraSpeed::clamp(wanted.speed);
    camera.speed_changed = false;
    Ok(serde_json::Value::Null)
}

/// Raggio di ciò che non ha un volume (luci, camere, entità vuote).
const POINT_RADIUS: f32 = 1.0;
/// Quanto spazio resta attorno alla selezione inquadrata.
const FRAME_MARGIN: f32 = 1.15;

/// `oxide.view.frame`: la camera dell'editor inquadra la selezione, con tutto
/// ciò che contiene, senza girarsi.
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

/// Da dove la camera, girata com'è, vede tutta la sfera.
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

/// La camera dell'editor parte da dove guarda la camera del gioco, se c'è.
pub fn spawn_editor_camera(
    mut commands: Commands,
    cameras: Query<(&Transform, Option<&bevy::camera::RenderTarget>), (With<Camera>, Without<EditorCamera>, Without<EditorOnly>)>,
) {
    // Solo le camere che disegnano sulla finestra: quelle su un'immagine (per
    // esempio le camere di cattura del renderer) non sono "la vista del gioco".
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
        // Sopra le camere del gioco, nel caso una di esse resti attiva.
        Camera {
            order: 100,
            ..default()
        },
        // La scena (layer 0) più i gizmo e la griglia dell'editor.
        bevy::camera::visibility::RenderLayers::from_layers(&[0, super::EDITOR_RENDER_LAYER]),
        start,
    ));
}

/// Nell'editor si guarda la scena dalla camera dell'editor: quelle del gioco
/// restano nel mondo (e nelle scene salvate) ma non disegnano. Durante il
/// Play-In-Editor è il contrario, come quando in Unreal si preme Play.
pub fn choose_active_camera(
    state: Res<super::EditorState>,
    // Le camere `EditorOnly` che non sono quella dell'editor (per esempio le
    // camere di cattura del renderer) gestiscono da sole la loro attività.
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
        // bevy_ui mette i nodi senza camera esplicita su quella con l'ordine più
        // alto, anche se è spenta: in Play l'HUD del gioco deve stare sulla sua.
        let order = if state.playing { -100 } else { 100 };
        if camera.order != order {
            camera.order = order;
        }
    }
}

/// Lo stato del volo fra un frame e l'altro.
///
/// Il gioco è una finestra figlia di un altro processo: se l'editor si
/// riprende il focus o la cattura del mouse, Bevy smette di ricevere i tasti e
/// anche i rilasci. Il volo parte quando Bevy vede il tasto destro premuto nel
/// viewport; da lì in poi comanda lo stato fisico del tasto, se durante il
/// volo è stato visto premuto. Con i soli messaggi della finestra (test,
/// controllo remoto) il tasto fisico non si preme mai e vale Bevy.
#[derive(Default)]
pub struct Flight {
    active: bool,
    /// Il tasto destro è stato visto premuto fisicamente in questo volo.
    physical: bool,
    mouse: MouseSource,
    /// Il cursore nascosto e senza limiti; torna com'era quando il volo finisce.
    cursor: Option<crate::host_window::CapturedCursor>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FlightStep {
    Idle,
    Flying { started: bool },
    /// Il volo è finito in questo frame. Con `lost_release` a Bevy il rilascio
    /// non è arrivato: va tolto da lì, altrimenti il volo ripartirebbe da solo.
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

    /// Un tasto di movimento: nel volo fisico conta solo lo stato fisico, così
    /// un rilascio che Bevy non ha ricevuto non lascia il tasto premuto.
    fn held(&self, bevy: bool, physical: Option<bool>) -> bool {
        match physical {
            Some(down) if self.physical => down,
            _ => bevy,
        }
    }
}

/// Per quanto una fonte del mouse che ha parlato zittisce quelle di riserva.
const SOURCE_HOLD: f32 = 0.25;

/// Da dove arriva il movimento del mouse quando il cursore non è preso: raw
/// input o `CursorMoved`. Lo stesso movimento può arrivare da entrambi in frame
/// diversi: finché il primo parla, il secondo si ignora.
#[derive(Default)]
struct MouseSource {
    /// Quanto dura ancora il silenzio imposto dal raw input.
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
    // Spostamento del cursore nella finestra, se il raw input non arriva: la
    // finestra del gioco è figlia di un altro processo e Windows le manda i
    // movimenti "grezzi" del mouse solo quando il processo è in primo piano.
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
    // Con un'altra applicazione in primo piano (Alt+Tab) il tasto premuto non è per noi.
    let in_front = hwnd.is_some_and(crate::host_window::in_foreground);
    let physical_down = physical::right_button_down().map(|down| down && in_front);
    match flight.step(buttons.pressed(MouseButton::Right), physical_down) {
        FlightStep::Idle => return,
        FlightStep::Ended { lost_release } => {
            if lost_release {
                buttons.release(MouseButton::Right);
                release_stale_keys(keys);
            }
            // La tastiera torna all'editor (campi di testo, scorciatoie).
            if let Some(hwnd) = hwnd {
                crate::host_window::focus_editor(hwnd);
            }
            return;
        }
        // Tasti rimasti premuti in Bevy da prima (rilasci persi): si riparte puliti.
        FlightStep::Flying { started: true } if flight.physical => release_stale_keys(keys),
        FlightStep::Flying { .. } => {}
    }
    // Il focus della tastiera resta al gioco per tutto il volo, anche se
    // l'editor se lo riprende (popup, riattivazione della finestra).
    if let Some(hwnd) = hwnd {
        crate::host_window::focus(hwnd);
    }

    // Il cursore si prende solo con il tasto premuto davvero: con i soli
    // messaggi della finestra (test, controllo remoto) è di qualcun altro.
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

/// Rilascia in Bevy i tasti di movimento che fisicamente non sono premuti.
fn release_stale_keys(keys: &mut ButtonInput<KeyCode>) {
    for key in MOVE_KEYS {
        if keys.pressed(key) && physical::key_down(key) == Some(false) {
            keys.release(key);
        }
    }
}

/// Lo stato fisico di tasti e mouse, letto dal sistema e non dagli eventi
/// della finestra. `None` dove non si sa leggerlo.
mod physical {
    use bevy::prelude::KeyCode;

    #[cfg(windows)]
    fn down(vk: u16) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        // SAFETY: GetAsyncKeyState accetta qualsiasi codice di tasto.
        (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000) != 0
    }

    /// Il tasto destro, tenendo conto dei pulsanti scambiati (mancini):
    /// GetAsyncKeyState legge i pulsanti fisici.
    pub fn right_button_down() -> Option<bool> {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
            // SAFETY: lettura di una metrica di sistema.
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
        // Parte solo con il tasto visto da Bevy (premuto nel viewport).
        assert_eq!(flight.step(false, Some(true)), FlightStep::Idle);
        assert_eq!(flight.step(true, Some(true)), FlightStep::Flying { started: true });
        // L'editor si riprende focus e cattura: Bevy non vede più il tasto.
        assert_eq!(flight.step(false, Some(true)), FLYING);
        assert_eq!(flight.step(false, Some(false)), FlightStep::Ended { lost_release: false });
        assert!(!flight.active);
    }

    #[test]
    fn a_release_bevy_never_received_ends_the_flight() {
        let mut flight = Flight::default();
        flight.step(true, Some(true));
        assert_eq!(flight.step(true, Some(false)), FlightStep::Ended { lost_release: true });
        // Il chiamante ha rilasciato il tasto in Bevy: non riparte.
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
        // Il cursore si muove un frame dopo il raw input: è lo stesso movimento.
        assert_eq!(source.pick([Vec2::ZERO, step], 0.016), Vec2::ZERO);
        // Il raw input tace davvero: subentra il cursore.
        for _ in 0..20 {
            source.pick([Vec2::ZERO; 2], 0.016);
        }
        assert_eq!(source.pick([Vec2::ZERO, step], 0.016), step);
    }
}
