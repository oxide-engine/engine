//! Particelle: fuoco, fumo e scintille del template, accanto a una sfera di
//! Facet (le soft particles e la profondità devono rispettarla), su una
//! camera deferred.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example vfx_demo -- --screenshot vfx.png
//! ```

use std::sync::Arc;

use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use oxide_render::facet::core::{dag, encode, hierarchy, testmesh};
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::vfx::{EffectDef, ParticleEffect};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
                ..default()
            }),
            oxide_render::facet::FacetPlugin,
            oxide_render::vfx::VfxPlugin,
        ))
        .add_systems(Startup, setup)
        .add_systems(Update, screenshot_and_exit)
        .run();
}

fn effect(text: &str) -> ParticleEffect {
    ParticleEffect { definition: EffectDef::from_ron(text).unwrap(), ..default() }
}

fn setup(
    mut commands: Commands,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut sphere = testmesh::cube_sphere(96, Vec3::ZERO, 1.0, 0.05);
    sphere.validate().unwrap();
    let d = dag::build(&sphere);
    let h = hierarchy::build(&d);
    let e = encode::encode("sfera", &sphere, &d, &h, encode::effective_precision(&sphere, encode::DEFAULT_POSITION_PRECISION));
    let facet = facets.add(FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming));
    commands.spawn((
        FacetMesh3d { asset: facet, mesh: 0 },
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.5, 0.5, 0.55), ..default() })),
        Transform::from_xyz(1.2, 0.9, -0.6),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(30.0, 30.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.25, 0.24, 0.22))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 1500.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-3.0, 6.0, 2.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((effect(include_str!("../../../templates/game/Content/effects/fire.oxfx")), Transform::from_xyz(0.0, 0.05, 0.0)));
    commands.spawn((effect(include_str!("../../../templates/game/Content/effects/smoke.oxfx")), Transform::from_xyz(0.0, 1.0, 0.0)));
    commands.spawn((effect(include_str!("../../../templates/game/Content/effects/sparks.oxfx")), Transform::from_xyz(-1.8, 0.1, 0.3)));
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        DepthPrepass,
        DeferredPrepass,
        bevy::camera::Hdr,
        Transform::from_xyz(0.0, 1.6, 5.0).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));
}

fn screenshot_and_exit(mut commands: Commands, mut frame: Local<u32>, mut exit: MessageWriter<AppExit>) {
    let Some(path) = std::env::args().skip_while(|a| a != "--screenshot").nth(1) else { return };
    *frame += 1;
    if *frame == 150 {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
    if *frame == 170 {
        exit.write(AppExit::Success);
    }
}
