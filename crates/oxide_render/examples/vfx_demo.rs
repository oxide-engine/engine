//! Particelle: fuoco, fumo e scintille del template, accanto a una sfera di
//! Facet (le soft particles e la profondità devono rispettarla), su una
//! camera deferred.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example vfx_demo -- --screenshot vfx.png
//! ```
//!
//! `--measure` prints the GPU time of the simulation and of the drawing of
//! the particles (average of 600 frames after a warm up) and exits;
//! `--stress` replaces the campfire with 100 000 additive particles with
//! turbulence, gravity and drag.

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
        .add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin)
        .add_systems(Startup, setup)
        .add_systems(Update, (screenshot_and_exit, measure))
        .run();
}

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

/// 100 000 particles alive: 50 000 a second for two seconds.
const STRESS: &str = r#"(
    capacity: 100000,
    modules: [
        SpawnRate(rate: 50000.0),
        Lifetime(seconds: (2.0, 2.0)),
        Shape(shape: Sphere, radius: 0.5),
        Velocity(speed: (1.0, 3.0), mode: Outward),
        Gravity(acceleration: (0.0, -2.0, 0.0)),
        Drag(amount: 0.5),
        Turbulence(strength: 2.0),
        ColorOverLife(intensity: 2.0),
        SizeOverLife(start: 0.03, end: 0.01),
        Sprite(),
    ],
)"#;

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
    if flag("--stress") {
        commands.spawn((effect(STRESS), Transform::from_xyz(0.0, 1.0, 0.0)));
    } else {
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/fire.oxfx")), Transform::from_xyz(0.0, 0.05, 0.0)));
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/smoke.oxfx")), Transform::from_xyz(0.0, 1.0, 0.0)));
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/sparks.oxfx")), Transform::from_xyz(-1.8, 0.1, 0.3)));
    }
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

/// `--measure`: GPU milliseconds of the particle passes, frames 300 to 900.
fn measure(store: Res<bevy::diagnostic::DiagnosticsStore>, mut frame: Local<u32>, mut sums: Local<Vec<(String, f64, u32)>>, mut exit: MessageWriter<AppExit>) {
    if !flag("--measure") {
        return;
    }
    *frame += 1;
    if *frame < 300 {
        return;
    }
    for diagnostic in store.iter() {
        let path = diagnostic.path().as_str();
        if !(path.contains("vfx_") && path.ends_with("elapsed_gpu")) {
            continue;
        }
        let Some(value) = diagnostic.value() else { continue };
        match sums.iter_mut().find(|(p, ..)| p == path) {
            Some(entry) => {
                entry.1 += value;
                entry.2 += 1;
            }
            None => sums.push((path.to_owned(), value, 1)),
        }
    }
    if *frame == 900 {
        for (path, sum, count) in sums.iter() {
            println!("{path}: {:.4} ms ({count} frames)", sum / f64::from(*count));
        }
        exit.write(AppExit::Success);
    }
}
