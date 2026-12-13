//! Scena di prova di Patina: Cornell box, corridoio di rimbalzo, emissivo e
//! Megascans. Vedi `README.md`.

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::prelude::*;
use bevy::window::{PresentMode, PrimaryWindow};
use oxide_runtime::OxidePlugins;
use oxide_runtime::axes::{DOWN, MeshFromYUp, MeshFromYUpShape, UP, angles_of, look_angles, look_right};
use oxide_runtime::renderer::patina::Patina;

/// I Megascans del progetto di prova: percorso logico, posizione, rotazione (gradi).
const MEGASCANS: &[(&str, Vec3, f32)] = &[
    ("Megascans/cliff_layered_xl_02/uk5oded_tier_1.gltf", Vec3::new(-18.0, 22.0, 0.0), -20.0),
    ("Megascans/spire_large_05/ulbwebv_tier_1.gltf", Vec3::new(-20.0, -18.0, 0.0), 0.0),
    ("Megascans/cluster_rock_medium_05/uldubik_tier_1.gltf", Vec3::new(6.0, -9.0, 0.0), -45.0),
    ("Megascans/huge_icelandic_lava_cliff/siEoZ_tier_1.gltf", Vec3::new(14.0, 28.0, 0.0), -90.0),
    ("Megascans/container/SM_xi4deiysc_tier_1.gltf", Vec3::new(-6.0, -6.0, 0.0), -15.0),
    ("Megascans/desert_cotton/standard/xeogciyqx_tier_1_nonUE.gltf", Vec3::new(3.0, -3.0, 0.0), 0.0),
    ("Megascans/cotton_grass/standard/wlykecdia_tier_1_nonUE.gltf", Vec3::new(4.0, -1.5, 0.0), -30.0),
    ("Megascans/aloe_vera/standard/ve4tbbrha_tier_1_nonUE.gltf", Vec3::new(1.5, -4.5, 0.0), -60.0),
    ("Megascans/alexandra_palm/standard/ukgkcilia_tier_1_nonUE.gltf", Vec3::new(6.0, 4.0, 0.0), 0.0),
];

fn main() -> AppExit {
    let bench = std::env::args().any(|a| a == "--bench");
    let mut app = App::new();
    app.add_plugins(OxidePlugins::new("Patina Test"));
    // Tempi GPU delle passate: `--oxide-timing` (PatinaPlugin).
    app
        .insert_resource(GlobalAmbientLight { brightness: 300.0, ..default() })
        .insert_resource(Bench { enabled: bench, ..default() })
        .add_systems(Startup, setup)
        .add_systems(Update, (fly_camera, run_bench))
        .run()
}

#[derive(Component)]
struct FlyCamera {
    yaw: f32,
    pitch: f32,
}

/// `--camera x,y,z,tx,ty,tz`: posizione e punto guardato.
fn camera_from_args() -> Option<Transform> {
    let args: Vec<String> = std::env::args().collect();
    let value = args.iter().position(|a| a == "--camera").and_then(|i| args.get(i + 1))?;
    let v: Vec<f32> = value.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    (v.len() == 6).then(|| Transform::from_xyz(v[0], v[1], v[2]).looking_at(Vec3::new(v[3], v[4], v[5]), UP))
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    asset_server: Res<AssetServer>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    window.present_mode = PresentMode::AutoNoVsync;
    let mut material = |color: Color| {
        materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.9, ..default() })
    };
    let white = material(Color::srgb(0.8, 0.8, 0.8));
    let red = material(Color::srgb(0.8, 0.08, 0.06));
    let green = material(Color::srgb(0.1, 0.7, 0.12));
    let ground = material(Color::srgb(0.45, 0.42, 0.38));
    let emissive = materials.add(StandardMaterial {
        base_color: Color::BLACK,
        emissive: LinearRgba::rgb(40.0, 30.0, 12.0),
        ..default()
    });

    commands.spawn((
        Name::new("Ground"),
        Mesh3d(meshes.add(Plane3d::default().mesh().size(80.0, 80.0).z_up())),
        MeshMaterial3d(ground),
    ));

    // Cornell box: 4 m di lato, aperta verso +X.
    let origin = Vec3::new(-4.0, 8.0, 0.0);
    let boxes = [
        ("Cornell Floor", Vec3::new(4.0, 4.0, 0.1), Vec3::new(0.0, 0.0, 0.05), &white),
        ("Cornell Ceiling", Vec3::new(4.0, 4.0, 0.1), Vec3::new(0.0, 0.0, 4.05), &white),
        ("Cornell Back", Vec3::new(0.1, 4.0, 4.0), Vec3::new(-2.0, 0.0, 2.05), &white),
        ("Cornell Left", Vec3::new(4.0, 0.1, 4.0), Vec3::new(0.0, 2.0, 2.05), &red),
        ("Cornell Right", Vec3::new(4.0, 0.1, 4.0), Vec3::new(0.0, -2.0, 2.05), &green),
        ("Cornell Tall Box", Vec3::new(1.2, 1.2, 2.4), Vec3::new(-0.6, 0.7, 1.3), &white),
        ("Cornell Short Box", Vec3::new(1.2, 1.2, 1.2), Vec3::new(0.6, -0.8, 0.7), &white),
    ];
    for (name, size, at, material) in boxes {
        commands.spawn((
            Name::new(name),
            Mesh3d(meshes.add(Cuboid::from_size(size))),
            MeshMaterial3d(material.clone()),
            Transform::from_translation(origin + at),
        ));
    }
    commands.spawn((
        Name::new("Cornell Light"),
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 0.02))),
        MeshMaterial3d(emissive.clone()),
        Transform::from_translation(origin + Vec3::new(0.0, 0.0, 3.99)),
    ));
    commands.spawn((
        Name::new("Cornell Point Light"),
        PointLight { intensity: 400_000.0, shadow_maps_enabled: true, range: 12.0, ..default() },
        Transform::from_translation(origin + Vec3::new(0.0, 0.0, 3.7)),
    ));

    // Corridoio: il sole entra solo dalle aperture, il resto è rimbalzo.
    let corridor = Vec3::new(10.0, -8.0, 0.0);
    for (name, size, at) in [
        ("Corridor Left", Vec3::new(12.0, 0.2, 3.0), Vec3::new(0.0, 1.6, 1.5)),
        ("Corridor Right", Vec3::new(12.0, 0.2, 3.0), Vec3::new(0.0, -1.6, 1.5)),
        ("Corridor Roof", Vec3::new(9.0, 3.4, 0.2), Vec3::new(1.5, 0.0, 3.1)),
    ] {
        commands.spawn((
            Name::new(name),
            Mesh3d(meshes.add(Cuboid::from_size(size))),
            MeshMaterial3d(white.clone()),
            Transform::from_translation(corridor + at),
        ));
    }

    // Superfici lucide per le riflessioni: un pavimento davanti alla Cornell
    // box e una sfera cromata.
    commands.spawn((
        Name::new("Glossy Floor"),
        Mesh3d(meshes.add(Cuboid::new(4.0, 6.0, 0.02))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.12, 0.12, 0.13),
            perceptual_roughness: 0.08,
            reflectance: 0.6,
            ..default()
        })),
        Transform::from_xyz(1.5, 8.0, 0.01),
    ));
    commands.spawn((
        Name::new("Chrome Sphere"),
        Mesh3d(meshes.add(Sphere::new(0.8).mesh().uv(48, 24).from_y_up())),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.95, 0.95, 0.95),
            metallic: 1.0,
            perceptual_roughness: 0.12,
            ..default()
        })),
        Transform::from_xyz(1.0, 4.5, 0.8),
    ));

    // Pannello emissivo isolato: deve illuminare il terreno intorno.
    commands.spawn((
        Name::new("Emissive Panel"),
        Mesh3d(meshes.add(Cuboid::new(0.1, 2.0, 1.2))),
        MeshMaterial3d(emissive),
        Transform::from_xyz(10.0, 2.0, 0.8).with_rotation(Quat::from_rotation_z(-0.4)),
    ));

    for (path, at, degrees) in MEGASCANS {
        commands.spawn((
            Name::new(path.rsplit('/').next().unwrap_or(path).to_owned()),
            WorldAssetRoot(asset_server.load(GltfAssetLabel::Scene(0).from_asset(*path))),
            Transform::from_translation(*at).with_rotation(Quat::from_rotation_z(degrees.to_radians())),
        ));
    }

    let sun = commands
        .spawn((
            Name::new("Sun"),
            DirectionalLight { illuminance: 20_000.0, shadow_maps_enabled: true, ..default() },
            Transform::from_xyz(6.0, -10.0, 18.0).looking_at(Vec3::ZERO, UP),
            CascadeShadowConfigBuilder { maximum_distance: 80.0, ..default() }.build(),
        ))
        .id();
    if std::env::args().any(|a| a == "--fog") {
        commands.entity(sun).insert(bevy::light::VolumetricLight);
    }

    let transform = camera_from_args()
        .unwrap_or_else(|| Transform::from_xyz(9.0, 2.0, 2.5).looking_at(Vec3::new(-4.0, 6.0, 1.5), UP));
    let (yaw, pitch) = angles_of(transform.rotation);
    let camera = commands
        .spawn((Name::new("Camera"), Camera3d::default(), bevy::camera::Hdr, Msaa::Off, transform, FlyCamera { yaw, pitch }))
        .id();
    if !std::env::args().any(|a| a == "--no-patina") {
        commands.entity(camera).insert(Patina::default());
    }
    // `--fog`: nebbia volumetrica di Bevy in una scatola sopra la scena; con
    // Patina la nebbia riceve anche la luce indiretta (F8).
    if std::env::args().any(|a| a == "--fog") {
        commands.entity(camera).insert(bevy::light::VolumetricFog { ambient_intensity: 0.0, ..default() });
        commands.spawn((
            Name::new("Fog"),
            bevy::light::FogVolume { density_factor: 0.08, ..default() },
            Transform::from_xyz(0.0, 4.0, 3.0).with_scale(Vec3::new(30.0, 30.0, 6.0)),
        ));
    }
}

fn fly_camera(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    bench: Res<Bench>,
    camera: Single<(&mut Transform, &mut FlyCamera)>,
) {
    if bench.enabled {
        return;
    }
    let (mut transform, mut fly) = camera.into_inner();
    if buttons.pressed(MouseButton::Right) {
        fly.yaw += motion.delta.x * 0.003;
        fly.pitch = (fly.pitch - motion.delta.y * 0.003).clamp(-1.5, 1.5);
        transform.rotation = look_angles(fly.yaw, fly.pitch);
    }
    let right = look_right(transform.rotation);
    let mut direction = Vec3::ZERO;
    for (key, dir) in [
        (KeyCode::KeyW, transform.forward().as_vec3()),
        (KeyCode::KeyS, transform.back().as_vec3()),
        (KeyCode::KeyA, -right),
        (KeyCode::KeyD, right),
        (KeyCode::KeyE, UP),
        (KeyCode::KeyQ, DOWN),
    ] {
        if keys.pressed(key) {
            direction += dir;
        }
    }
    let speed = if keys.pressed(KeyCode::ShiftLeft) { 10.0 } else { 3.0 };
    transform.translation += direction.normalize_or_zero() * speed * time.delta_secs();
}

/// `--bench`: attesa (caricamento e distance field), poi un giro della camera
/// attorno alla scena misurando i frame.
#[derive(Resource, Default)]
struct Bench {
    enabled: bool,
    elapsed: f32,
    frames: Vec<f32>,
}

const BENCH_WARMUP: f32 = 8.0;
const BENCH_MEASURE: f32 = 12.0;

fn run_bench(
    time: Res<Time>,
    mut bench: ResMut<Bench>,
    mut camera: Single<&mut Transform, With<FlyCamera>>,
    mut exit: MessageWriter<AppExit>,
) {
    if !bench.enabled {
        return;
    }
    bench.elapsed += time.delta_secs();
    let t = (bench.elapsed - BENCH_WARMUP).max(0.0) / BENCH_MEASURE;
    let angle = t * std::f32::consts::TAU;
    let position = Vec3::new(angle.sin() * 14.0, -angle.cos() * 14.0, 4.0);
    **camera = Transform::from_translation(position).looking_at(Vec3::new(0.0, 0.0, 1.0), UP);
    if bench.elapsed > BENCH_WARMUP {
        bench.frames.push(time.delta_secs());
    }
    if bench.elapsed > BENCH_WARMUP + BENCH_MEASURE {
        let frames = std::mem::take(&mut bench.frames);
        let total: f32 = frames.iter().sum();
        let mut sorted = frames.clone();
        sorted.sort_by(f32::total_cmp);
        let p99 = sorted[((sorted.len() as f32 * 0.99) as usize).min(sorted.len() - 1)];
        println!(
            "[patina_test] {:.1} FPS mean, {:.2} ms mean, p99 {:.2} ms",
            frames.len() as f32 / total,
            total * 1000.0 / frames.len() as f32,
            p99 * 1000.0
        );
        exit.write(AppExit::Success);
    }
}
