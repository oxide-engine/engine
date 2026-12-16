//! Megascans with Facet: every glTF of the test project in a row, plus copies
//! of the densest scan. Primitives with a `.facet` next to them are drawn by
//! Facet (automatic replacement), the rest by Bevy.
//!
//! ```powershell
//! cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project N:/OxideProjects/FacetTest --facet-deferred
//! ```
//!
//! Useful Facet options: `--facet-view clusters|lod_level|pages|...`,
//! `--facet-stats`, `--facet-off`, `--facet-screenshot <png>`.
//!
//! `--dolly`: the camera starts far away and moves towards the cliff by a fixed
//! step per frame (to measure streaming with and without `--facet-no-prefetch`).
//!
//! Shadow checks: `--far` puts the camera high and back, so the rows fall in
//! the far shadow cascades; `--point-light` adds a point light with shadows
//! among the rows (cube-face shadow views).

use bevy::gltf::GltfLoaderSettings;
use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::axes::{MeshFromYUpShape, UP};

const ASSETS: [&str; 6] = [
    "megascans/huge_icelandic_lava_cliff_sieoz/siEoZ_tier_1.gltf",
    "megascans/desert_cotton_xeogciyqx/xeogciyqx_tier_1.gltf",
    "megascans/aloe_vera_ve4tbbrha/ve4tbbrha_tier_1.gltf",
    "megascans/rhazya_xdjmfeqqx/xdjmfeqqx_tier_1.gltf",
    "megascans/alexandra_palm_ukgkcilia/ukgkcilia_tier_1.gltf",
    "megascans/cotton_grass_wlykecdia/wlykecdia_tier_1.gltf",
];

fn main() {
    App::new().add_plugins(OxidePlugins::new("Facet Megascans")).add_systems(Startup, setup).add_systems(Update, dolly).run();
}

/// `--dolly`: 600 frames from 40 m to 4 m from the first row.
fn dolly(mut camera: Query<&mut Transform, With<Camera3d>>, mut frame: Local<u32>) {
    if !std::env::args().any(|a| a == "--dolly") {
        return;
    }
    let t = (*frame as f32 / 600.0).min(1.0);
    *frame += 1;
    for mut transform in &mut camera {
        let eye = Vec3::new(40.0, 6.0, 3.0).lerp(Vec3::new(4.0, 8.0, 1.8), t);
        *transform = Transform::from_translation(eye).looking_at(Vec3::new(-6.0, 10.0, 1.0), UP);
    }
}

fn setup(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut window: Single<&mut Window, With<bevy::window::PrimaryWindow>>,
) {
    // Without vsync the GPU stays at full clocks: pass timings are comparable.
    window.present_mode = bevy::window::PresentMode::AutoNoVsync;
    for (i, path) in ASSETS.iter().enumerate() {
        let scene: Handle<WorldAsset> = asset_server
            .load_builder()
            .with_settings(|s: &mut GltfLoaderSettings| s.load_cameras = false)
            .load(GltfAssetLabel::Scene(0).from_asset(*path));
        // One row per asset, with ever more distant copies: the LOD can be seen.
        for k in 0..6 {
            commands.spawn((
                Name::new(format!("{path} #{k}")),
                WorldAssetRoot(scene.clone()),
                Transform::from_xyz(-(k as f32) * 6.0, -(i as f32 * 4.0 - 10.0), 0.0),
            ));
        }
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(200.0, 200.0).z_up())),
        MeshMaterial3d(materials.add(Color::srgb(0.32, 0.30, 0.27))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 30_000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(6.0, -4.0, 10.0).looking_at(Vec3::ZERO, UP),
    ));
    if std::env::args().any(|a| a == "--point-light") {
        commands.spawn((
            PointLight { intensity: 4_000_000.0, range: 40.0, shadow_maps_enabled: true, ..default() },
            Transform::from_xyz(-9.0, 3.0, 4.0),
        ));
    }
    let camera = if std::env::args().any(|a| a == "--far") {
        Transform::from_xyz(26.0, -2.0, 9.0).looking_at(Vec3::new(-20.0, 2.0, 0.0), UP)
    } else {
        Transform::from_xyz(8.0, 0.0, 3.5).looking_at(Vec3::new(-8.0, 0.0, 0.5), UP)
    };
    commands.spawn((Camera3d::default(), Msaa::Off, bevy::camera::Hdr, camera));
}
