//! Test game: a spinning cube. It is used to exercise the editor and the runtime.

use bevy::prelude::*;
use oxide_runtime::axes::UP;
use oxide_runtime::{BaseColor, OxidePlugins, Shape};

/// Continuous rotation around Y, in radians per second.
#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct Spin(f32);

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("Oxide Sandbox"))
        .add_systems(Startup, setup)
        .add_systems(Update, spin)
        .run();
}

fn setup(mut commands: Commands) {
    commands
        .spawn((
            Name::new("Cube"),
            Spin(0.8),
            Shape::Cuboid { size: Vec3::ONE },
            BaseColor(Color::srgb(0.9, 0.45, 0.2)),
            Transform::from_xyz(0.0, 0.0, 0.5),
        ))
        .with_child((
            Name::new("Antenna"),
            Shape::Sphere { radius: 0.15 },
            BaseColor(Color::srgb(0.3, 0.8, 1.0)),
            Transform::from_xyz(0.0, 0.0, 0.75),
        ));
    commands.spawn((
        Name::new("Ground"),
        Shape::Plane { size: Vec2::splat(8.0) },
        BaseColor(Color::srgb(0.25, 0.27, 0.3)),
        Transform::default(),
    ));
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(-4.0, 3.0, 6.0).looking_at(Vec3::ZERO, UP),
    ));
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_xyz(-6.0, -3.0, 3.0).looking_at(Vec3::new(0.0, 0.0, 0.5), UP),
    ));
}

fn spin(time: Res<Time>, mut query: Query<(&mut Transform, &Spin)>) {
    for (mut transform, spin) in &mut query {
        transform.rotate_z(spin.0 * time.delta_secs());
    }
}
