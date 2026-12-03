//! Camera dell'editor a volo libero, in stile Unreal: tasto destro tenuto
//! premuto per guardarsi intorno, WASD per muoversi, Q/E per scendere e
//! salire, rotellina (col destro premuto) per cambiare velocità.

use super::EditorOnly;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::prelude::*;

#[derive(Component)]
pub struct EditorCamera {
    yaw: f32,
    pitch: f32,
    speed: f32,
}

const LOOK_SENSITIVITY: f32 = 0.004;
const MIN_SPEED: f32 = 0.5;
const MAX_SPEED: f32 = 200.0;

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
        .unwrap_or_else(|| Transform::from_xyz(-4.0, 3.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y));
    let (yaw, pitch, _) = start.rotation.to_euler(EulerRot::YXZ);
    commands.spawn((
        Name::new("Editor Camera"),
        EditorOnly,
        EditorCamera { yaw, pitch, speed: 5.0 },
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
    for mut camera in &mut game {
        if camera.is_active != state.playing {
            camera.is_active = state.playing;
        }
    }
    for mut camera in &mut editor {
        if camera.is_active == state.playing {
            camera.is_active = !state.playing;
        }
    }
}

/// Lo stato del volo fra un frame e l'altro.
#[derive(Default)]
pub struct Flight {
    active: bool,
    /// Posizione del cursore sullo schermo al frame prima (fisici).
    last_cursor: Option<IVec2>,
}

/// Il volo è attivo finché il tasto destro è premuto: secondo Bevy oppure,
/// se il volo era già partito, secondo lo stato fisico del tasto. Il gioco
/// è una finestra figlia di un altro processo: se l'editor si riprende il
/// focus o la cattura del mouse mentre il tasto è giù, Bevy smette di
/// ricevere i tasti e il rilascio, ma lo stato fisico resta vero.
pub fn flight_active(was_active: bool, bevy_down: bool, physical_down: Option<bool>) -> bool {
    bevy_down || (was_active && physical_down == Some(true))
}

#[allow(clippy::too_many_arguments)]
pub fn fly(
    state: Res<super::EditorState>,
    time: Res<Time<Real>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cursor: MessageReader<CursorMoved>,
    scroll: Res<AccumulatedMouseScroll>,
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
    let active = !state.playing && flight_active(flight.active, buttons.pressed(MouseButton::Right), physical::right_button_down());
    if !active {
        *flight = Flight::default();
        return;
    }
    flight.active = true;
    // Il focus della tastiera resta al gioco per tutto il volo, anche se
    // l'editor se lo riprende (popup, riattivazione della finestra).
    if let Ok(handle) = window.single()
        && let Some(hwnd) = crate::host_window::hwnd_of(handle)
    {
        crate::host_window::focus(hwnd);
    }

    // Movimento del mouse: raw input, altrimenti i CursorMoved, altrimenti la
    // posizione del cursore sullo schermo (quando la finestra non riceve
    // nemmeno i movimenti, per esempio con la cattura presa dall'editor).
    let screen = physical::cursor_position();
    let screen_delta = match (flight.last_cursor, screen) {
        (Some(last), Some(now)) => (now - last).as_vec2(),
        _ => Vec2::ZERO,
    };
    flight.last_cursor = screen;
    let delta = if motion.delta != Vec2::ZERO {
        motion.delta
    } else if cursor_delta != Vec2::ZERO {
        cursor_delta
    } else {
        screen_delta
    };
    camera.yaw -= delta.x * LOOK_SENSITIVITY;
    camera.pitch = (camera.pitch - delta.y * LOOK_SENSITIVITY).clamp(-1.54, 1.54);
    transform.rotation = Quat::from_euler(EulerRot::YXZ, camera.yaw, camera.pitch, 0.0);

    if scroll.delta.y != 0.0 {
        camera.speed = (camera.speed * 1.2_f32.powf(scroll.delta.y.signum())).clamp(MIN_SPEED, MAX_SPEED);
    }

    // Un tasto vale se Bevy lo vede premuto o se è premuto fisicamente: i
    // tasti arrivano a Bevy solo con il focus, lo stato fisico c'è sempre.
    let held = |key: KeyCode| keys.pressed(key) || physical::key_down(key) == Some(true);
    let mut direction = Vec3::ZERO;
    let forward = transform.forward().as_vec3();
    let right = transform.right().as_vec3();
    for (key, axis) in [
        (KeyCode::KeyW, forward),
        (KeyCode::KeyS, -forward),
        (KeyCode::KeyD, right),
        (KeyCode::KeyA, -right),
        (KeyCode::KeyE, Vec3::Y),
        (KeyCode::KeyQ, -Vec3::Y),
    ] {
        if held(key) {
            direction += axis;
        }
    }
    let boost = if held(KeyCode::ShiftLeft) || held(KeyCode::ShiftRight) { 3.0 } else { 1.0 };
    transform.translation += direction.normalize_or_zero() * camera.speed * boost * time.delta_secs();
}

/// Lo stato fisico di tasti e mouse, letto dal sistema e non dagli eventi
/// della finestra. `None` dove non si sa leggerlo.
mod physical {
    use bevy::prelude::{IVec2, KeyCode};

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

    pub fn cursor_position() -> Option<IVec2> {
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::POINT;
            use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
            let mut point = POINT::default();
            // SAFETY: `point` è una struttura valida da riempire.
            unsafe { GetCursorPos(&mut point) }.ok().map(|_| IVec2::new(point.x, point.y))
        }
        #[cfg(not(windows))]
        None
    }
}

#[cfg(test)]
mod tests {
    use super::flight_active;

    #[test]
    fn flight_survives_a_lost_focus_while_the_button_is_held() {
        // Parte solo con il tasto visto da Bevy (premuto nel viewport).
        assert!(!flight_active(false, false, Some(true)));
        assert!(flight_active(false, true, Some(true)));
        // L'editor si riprende focus e cattura: Bevy non vede più il tasto,
        // ma fisicamente è ancora giù.
        assert!(flight_active(true, false, Some(true)));
        // Rilasciato davvero: il volo finisce anche se il rilascio non è arrivato a Bevy.
        assert!(!flight_active(true, false, Some(false)));
        // Messaggi postati (test) senza stato fisico: vale Bevy.
        assert!(flight_active(true, true, Some(false)));
        assert!(flight_active(false, true, None));
    }
}
