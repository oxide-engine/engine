//! The axes of the world, to check by eye: X forward (red), Y right (green),
//! Z up (blue).
//!
//! ```powershell
//! cargo run -p oxide_render --example axes_demo -- --screenshot out.png
//! ```
//!
//! What the picture must show: the green bar on the right, the blue one at the
//! top, the red one going away; the letter F readable on the standing card and on
//! top of the cube (on its sides it is upside down, not mirrored: the UVs of
//! Bevy's cuboid); the card (double-sided) lit on the side that faces the lamp;
//! a warm light on the left, a cold one on the right, shadows going away.

use bevy::asset::RenderAssetUsages;
use bevy::pbr::ScreenSpaceAmbientOcclusion;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use oxide_render::axes::*;

fn main() {
    App::new()
        .add_plugins((DefaultPlugins.set(WindowPlugin { primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }), ..default() }), AxesPlugin))
        .insert_resource(GlobalAmbientLight { brightness: 150.0, ..default() })
        .add_systems(Startup, setup)
        .add_systems(Update, screenshot_and_exit)
        .run();
}

/// A dark F on a light ground: mirrored or upside down it shows at once.
fn letter() -> Image {
    const ROWS: [&str; 8] = ["........", ".#####..", ".#......", ".####...", ".#......", ".#......", ".#......", "........"];
    let data = ROWS.iter().flat_map(|row| row.bytes()).flat_map(|c| if c == b'#' { [20, 20, 30, 255] } else { [235, 225, 200, 255] }).collect();
    let mut image = Image::new(Extent3d { width: 8, height: 8, depth_or_array_layers: 1 }, TextureDimension::D2, data, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::default());
    image.sampler = bevy::image::ImageSampler::nearest();
    image
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>, mut images: ResMut<Assets<Image>>) {
    let letter = images.add(letter());
    commands.spawn((Mesh3d(meshes.add(Plane3d::default().mesh().size(30.0, 30.0).build().from_y_up())), MeshMaterial3d(materials.add(Color::srgb(0.4, 0.42, 0.45)))));
    for (axis, color) in [(FORWARD, Color::srgb(0.9, 0.1, 0.1)), (RIGHT, Color::srgb(0.1, 0.8, 0.1)), (UP, Color::srgb(0.15, 0.3, 1.0))] {
        let size = Vec3::splat(0.12) + axis * 3.0;
        commands.spawn((Mesh3d(meshes.add(Cuboid::from_size(y_up::size_back(size)).z_up())), MeshMaterial3d(materials.add(color)), Transform::from_translation(axis * 1.6 + UP * 0.1)));
    }
    let printed = materials.add(StandardMaterial { base_color_texture: Some(letter.clone()), ..default() });
    // The front of the cube is +X: turned round it looks at the camera.
    commands.spawn((Mesh3d(meshes.add(Cuboid::new(1.2, 1.2, 1.2).z_up())), MeshMaterial3d(printed), Transform::from_xyz(1.0, -2.2, 0.6).with_rotation(facing(BACK + RIGHT * 0.4))));
    // A standing card, seen from the front; its twin shows the back.
    let card = materials.add(StandardMaterial { base_color_texture: Some(letter), double_sided: true, cull_mode: None, ..default() });
    for (y, front) in [(1.6, BACK), (3.4, FORWARD)] {
        commands.spawn((Mesh3d(meshes.add(Rectangle::new(1.5, 1.5).z_up())), MeshMaterial3d(card.clone()), Transform::from_xyz(1.5, y, 0.9).with_rotation(facing(front))));
    }
    commands.spawn((Mesh3d(meshes.add(Cylinder::new(0.4, 1.6).z_up())), MeshMaterial3d(materials.add(Color::srgb(0.8, 0.8, 0.8))), Transform::from_xyz(3.0, 0.3, 0.8)));
    // The sun from behind the camera, on the left.
    commands.spawn((DirectionalLight { illuminance: 4000.0, shadow_maps_enabled: true, ..default() }, Transform::from_rotation(look(Vec3::new(0.6, 0.5, -0.8)))));
    for (y, color) in [(-5.0, Color::srgb(1.0, 0.5, 0.2)), (5.5, Color::srgb(0.2, 0.5, 1.0))] {
        commands.spawn((PointLight { color, intensity: 300_000.0, range: 6.0, ..default() }, Transform::from_xyz(1.0, y, 1.2)));
    }
    let mut camera = commands.spawn((Camera3d::default(), Msaa::Off, Transform::from_xyz(-6.0, 0.0, 2.6).looking_at(Vec3::new(0.0, 0.0, 1.0), UP)));
    if std::env::args().any(|arg| arg == "--ssao") {
        camera.insert(ScreenSpaceAmbientOcclusion::default());
    }
}

fn screenshot_and_exit(mut commands: Commands, mut frame: Local<u32>, mut exit: MessageWriter<AppExit>) {
    let Some(path) = std::env::args().skip_while(|arg| arg != "--screenshot").nth(1) else { return };
    *frame += 1;
    if *frame == 90 {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
    if *frame == 110 {
        exit.write(AppExit::Success);
    }
}
