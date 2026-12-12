//! Terrain Demo: una valle modellata con il pannello Landscape, da percorrere a
//! piedi. Vedi `README.md`.

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::prelude::*;
use bevy::window::PresentMode;
use oxide_runtime::OxidePlugins;
use oxide_runtime::renderer::patina::Patina;
use oxide_runtime::physics::{CharacterController, CharacterInput, CharacterState, Collider};
use oxide_runtime::axes::{LOOK_FORWARD, UP, angles_of, look_angles, look_right};
use oxide_runtime::terrain::Terrain;

const EYES: Vec3 = Vec3::new(0.0, 0.0, 0.7);

fn main() -> AppExit {
    let bench = std::env::args().any(|a| a == "--bench");
    App::new()
        .add_plugins(OxidePlugins::new("Terrain Demo"))
        .insert_resource(ClearColor(Color::srgb(0.55, 0.7, 0.9)))
        .insert_resource(GlobalAmbientLight { brightness: 400.0, ..default() })
        .insert_resource(Bench { enabled: bench, ..default() })
        .add_systems(Startup, setup)
        .add_systems(Update, (walk, follow, run_bench).chain())
        .run()
}

#[derive(Component)]
struct Player;

/// La camera della demo (Patina ne aggiunge altre, per le sue catture).
#[derive(Component)]
struct Eyes;

fn setup(mut commands: Commands, mut window: Single<&mut Window>, bench: Res<Bench>) {
    if bench.enabled {
        // Le misure si confrontano a 1600×900, senza vsync.
        window.present_mode = PresentMode::AutoNoVsync;
        window.resolution.set(1600.0, 900.0);
    }
    commands.spawn((Name::new("Valley"), Terrain::new("terrains/valley.oxterrain")));
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { illuminance: 12_000.0, shadow_maps_enabled: true, ..default() },
        CascadeShadowConfigBuilder { maximum_distance: 200.0, ..default() }.build(),
        Transform::from_xyz(-2.0, 3.0, 4.0).looking_at(Vec3::ZERO, UP),
    ));
    commands.spawn((
        Name::new("Player"),
        Player,
        CharacterController::default(),
        Collider::Capsule { radius: 0.4, height: 1.8 },
        Transform::from_xyz(0.0, 0.0, 30.0),
    ));
    let camera = commands.spawn((Name::new("Camera"), Eyes, Camera3d::default(), bevy::camera::Hdr, Msaa::Off, Transform::from_xyz(0.0, 0.0, 30.0).with_rotation(LOOK_FORWARD))).id();
    // Luce indiretta di Patina; `--no-patina` per confrontare.
    if !std::env::args().any(|a| a == "--no-patina") {
        commands.entity(camera).insert(Patina::default());
    }
}

fn walk(
    keys: Res<ButtonInput<KeyCode>>,
    camera: Single<&Transform, (With<Eyes>, Without<Player>)>,
    mut player: Single<(&mut CharacterInput, &CharacterState), With<Player>>,
) {
    let axis = |plus, minus| keys.pressed(plus) as i32 as f32 - keys.pressed(minus) as i32 as f32;
    let wish = camera.forward().with_z(0.0).normalize_or_zero() * axis(KeyCode::KeyW, KeyCode::KeyS)
        + look_right(camera.rotation) * axis(KeyCode::KeyD, KeyCode::KeyA);
    let speed = if keys.pressed(KeyCode::ShiftLeft) { 12.0 } else { 5.0 };
    let (input, state) = &mut *player;
    input.velocity = wish.normalize_or_zero() * speed;
    if state.grounded && keys.just_pressed(KeyCode::Space) {
        input.jump_speed = 6.0;
    }
}

fn follow(
    motion: Res<AccumulatedMouseMotion>,
    buttons: Res<ButtonInput<MouseButton>>,
    player: Single<&Transform, With<Player>>,
    mut camera: Single<&mut Transform, (With<Eyes>, Without<Player>)>,
    bench: Res<Bench>,
) {
    if bench.enabled {
        return;
    }
    camera.translation = player.translation + EYES;
    if buttons.pressed(MouseButton::Right) {
        let (yaw, pitch) = angles_of(camera.rotation);
        let pitch = (pitch - motion.delta.y * 0.003).clamp(-1.5, 1.5);
        camera.rotation = look_angles(yaw + motion.delta.x * 0.003, pitch);
    }
}

/// `--bench`: un giro della valle dall'alto, poi i tempi dei frame.
#[derive(Resource, Default)]
struct Bench {
    enabled: bool,
    elapsed: f32,
    frames: Vec<f32>,
}

fn run_bench(
    time: Res<Time<Real>>,
    mut bench: ResMut<Bench>,
    mut camera: Single<&mut Transform, With<Eyes>>,
    mut exit: MessageWriter<AppExit>,
) {
    const WARMUP: f32 = 15.0;
    const MEASURE: f32 = 12.0;
    if !bench.enabled {
        return;
    }
    bench.elapsed += time.delta_secs();
    let angle = (bench.elapsed - WARMUP).max(0.0) / MEASURE * std::f32::consts::TAU;
    let (sin, cos) = angle.sin_cos();
    **camera = Transform::from_xyz(-sin * 120.0, cos * 120.0, 45.0).looking_at(UP * 5.0, UP);
    if bench.elapsed > WARMUP {
        bench.frames.push(time.delta_secs() * 1000.0);
    }
    if bench.elapsed > WARMUP + MEASURE {
        bench.frames.sort_by(f32::total_cmp);
        let count = bench.frames.len();
        let mean = bench.frames.iter().sum::<f32>() / count as f32;
        println!("[terrain_demo] {mean:.2} ms, p99 {:.2} ms, {count} frames", bench.frames[count * 99 / 100]);
        exit.write(AppExit::Success);
    }
}
