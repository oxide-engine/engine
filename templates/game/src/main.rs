//! {{title}}: gioco creato dal template di OxideEngine.
//!
//! Avvio con hot-restart: `oxide-dev run .` (ricompila e riavvia a ogni
//! salvataggio, preservando le entità con un `Name`).

use bevy::prelude::*;
use oxide_runtime::OxidePlugins;
use oxide_runtime::audio::prelude::*;
use oxide_runtime::renderer::materials::ShaderMaterial;

mod rotator;

use rotator::Rotator;

fn main() {
    App::new()
        .add_plugins(OxidePlugins::new("{{title}}"))
        .add_plugins(rotator::plugin)
        .add_systems(Startup, setup)
        .run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // Il `Name` è l'identità con cui l'hot-restart ritrova l'entità dopo il riavvio.
    // Il materiale è uno shader del Content (`Content/shaders/pulse.wesl`):
    // modificandolo con l'editor aperto, il cubo cambia subito.
    // Il cubo ronza piano (`Content/audio/hum.wav`, audio spaziale): il volume
    // cala allontanandosi e il suono si sposta fra le orecchie girando la camera.
    commands.spawn((
        Name::new("Cube"),
        Rotator { speed: 1.0 },
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        ShaderMaterial {
            shader: "shaders/pulse.wesl".into(),
            base_color: Color::srgb(0.9, 0.45, 0.2),
            params0: Vec4::new(2.0, 8.0, 4.0, 0.0),
            params1: Vec4::new(0.2, 0.8, 1.0, 1.0),
            ..default()
        },
        AudioEmitter { looping: true, volume_db: -12.0, max_distance: 12.0, ..AudioEmitter::new("audio/hum.wav") },
        Transform::from_xyz(0.0, 0.5, 0.0),
    ));
    commands.spawn((
        Name::new("Ground"),
        Mesh3d(meshes.add(Plane3d::default().mesh().size(8.0, 8.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.25, 0.27, 0.3))),
    ));
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight {
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(3.0, 6.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Transform::from_xyz(-3.0, 3.0, 6.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}
