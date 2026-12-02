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

pub fn fly(
    state: Res<super::EditorState>,
    time: Res<Time<Real>>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    mut cursor: MessageReader<CursorMoved>,
    scroll: Res<AccumulatedMouseScroll>,
    mut camera: Query<(&mut Transform, &mut EditorCamera)>,
) {
    // Spostamento del cursore nella finestra, se il raw input non arriva: la
    // finestra del gioco è figlia di un altro processo e Windows le manda i
    // movimenti "grezzi" del mouse solo quando il processo è in primo piano.
    let cursor_delta: Vec2 = cursor.read().filter_map(|moved| moved.delta).sum();
    let Ok((mut transform, mut camera)) = camera.single_mut() else {
        return;
    };
    if state.playing {
        return;
    }
    if !buttons.pressed(MouseButton::Right) {
        return;
    }

    let delta = if motion.delta != Vec2::ZERO { motion.delta } else { cursor_delta };
    camera.yaw -= delta.x * LOOK_SENSITIVITY;
    camera.pitch = (camera.pitch - delta.y * LOOK_SENSITIVITY).clamp(-1.54, 1.54);
    transform.rotation = Quat::from_euler(EulerRot::YXZ, camera.yaw, camera.pitch, 0.0);

    if scroll.delta.y != 0.0 {
        camera.speed = (camera.speed * 1.2_f32.powf(scroll.delta.y.signum())).clamp(MIN_SPEED, MAX_SPEED);
    }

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
        if keys.pressed(key) {
            direction += axis;
        }
    }
    let boost = if keys.pressed(KeyCode::ShiftLeft) { 3.0 } else { 1.0 };
    transform.translation += direction.normalize_or_zero() * camera.speed * boost * time.delta_secs();
}
