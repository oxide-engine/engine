//! Particles: fire (in the middle), smoke above it and sparks (on the left) of
//! the template, next to a Facet sphere on the right (soft particles and depth
//! must respect it), on a deferred camera.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example vfx_demo -- --screenshot vfx.png
//! ```
//!
//! `--measure` prints the GPU time of the simulation, the sorting and the
//! drawing of the particles (average of 600 frames after a warm up) and
//! exits; `--stress` replaces the campfire with 100 000 additive particles
//! with turbulence, gravity and drag (`--count <n>` for another number).
//! `--alpha` draws the stress particles with `Alpha` blending (sorted back
//! to front), `--lit` lights them (and the smoke of the campfire) with the
//! sun and the sky. `--order` shows big, nearly opaque particles flying
//! towards the camera, red when young and blue when old: sorted, the old
//! (near) ones cover the young ones; with `OXIDE_VFX_SORT=0` the order of
//! the buffer shows.

use std::sync::Arc;

use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use oxide_render::axes::*;
use oxide_render::facet::core::{dag, encode, hierarchy, testmesh};
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::material_graph::core::Value;
use oxide_render::vfx::{EffectDef, ParticleEffect};

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
                ..default()
            }),
            AxesPlugin,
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

fn value(name: &str) -> Option<String> {
    std::env::args().skip_while(|a| a != name).nth(1)
}

/// 100 000 particles alive: 50 000 a second for two seconds.
const STRESS: &str = r#"(
    capacity: 100000,
    modules: [
        SpawnRate(rate: 50000.0),
        Lifetime(seconds: (2.0, 2.0)),
        Shape(shape: Sphere, radius: 0.5),
        Velocity(speed: (1.0, 3.0), mode: Outward),
        Gravity(acceleration: (0.0, 0.0, -2.0)),
        Drag(amount: 0.5),
        Turbulence(strength: 2.0),
        ColorOverLife(intensity: 2.0),
        SizeOverLife(start: 0.03, end: 0.01),
        Sprite(),
    ],
)"#;

/// Puffs that fly towards the camera: the near ones are the old ones.
const ORDER: &str = r#"(
    capacity: 512,
    modules: [
        SpawnRate(rate: 60.0),
        Lifetime(seconds: (4.0, 4.0)),
        Shape(shape: Box, size: (0.2, 2.5, 1.2)),
        Velocity(speed: (1.5, 1.5), direction: (-1.0, 0.0, 0.0), spread: 0.0),
        ColorOverLife(
            start: LinearRgba(red: 1.0, green: 0.1, blue: 0.05, alpha: 0.95),
            middle: LinearRgba(red: 0.9, green: 0.85, blue: 0.1, alpha: 0.95),
            end: LinearRgba(red: 0.05, green: 0.2, blue: 1.0, alpha: 0.95),
        ),
        SizeOverLife(start: 0.5, end: 0.5, random: 0.0),
        Sprite(blend: Alpha, soft_distance: 0.0),
    ],
)"#;

fn effect(text: &str) -> ParticleEffect {
    let mut definition = EffectDef::from_ron(text).unwrap();
    // Smoke takes the light; fire and sparks glow.
    if flag("--lit") && definition.get("sprite.blend") == Some(Value::Text("Alpha".into())) {
        definition.set("sprite.lighting", &Value::Text("Lit".into()));
    }
    ParticleEffect { definition, ..default() }
}

fn stress() -> ParticleEffect {
    let mut stress = effect(STRESS);
    let count: u32 = value("--count").and_then(|n| n.parse().ok()).unwrap_or(100_000);
    let def = &mut stress.definition;
    def.capacity = count;
    def.set("spawn_rate", &Value::Float(count as f32 / 2.0));
    if flag("--lit") {
        def.set("sprite.lighting", &Value::Text("Lit".into()));
    }
    if flag("--alpha") {
        def.set("sprite.blend", &Value::Text("Alpha".into()));
        def.set("color.intensity", &Value::Float(1.0));
        def.set("color.start", &Value::Color([0.8, 0.8, 0.85, 0.6]));
        def.set("color.middle", &Value::Color([0.6, 0.6, 0.65, 0.5]));
    }
    stress
}

fn setup(
    mut commands: Commands,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut sphere = testmesh::cube_sphere(96, Vec3::ZERO, 1.0, 0.05);
    sphere.validate().unwrap();
    let d = dag::build(&mut sphere);
    let h = hierarchy::build(&d);
    let e = encode::encode("sphere", &sphere, &d, &h, encode::effective_precision(&sphere, encode::DEFAULT_POSITION_PRECISION));
    let facet = facets.add(FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming));
    commands.spawn((
        FacetMesh3d { asset: facet, mesh: 0 },
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.5, 0.5, 0.55), ..default() })),
        Transform::from_xyz(0.6, 1.2, 0.9),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(30.0, 30.0).z_up())),
        MeshMaterial3d(materials.add(Color::srgb(0.25, 0.24, 0.22))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 1500.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(-2.0, -3.0, 6.0).looking_at(Vec3::ZERO, UP),
    ));
    if flag("--order") {
        commands.spawn((effect(ORDER), Transform::from_xyz(4.0, 0.0, 1.2)));
    } else if flag("--stress") {
        commands.spawn((stress(), Transform::from_xyz(0.0, 0.0, 1.0)));
    } else {
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/fire.oxfx")), Transform::from_xyz(0.0, 0.0, 0.05)));
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/smoke.oxfx")), Transform::from_xyz(0.0, 0.0, 1.0)));
        commands.spawn((effect(include_str!("../../../templates/third_person/Content/effects/sparks.oxfx")), Transform::from_xyz(-0.3, -1.8, 0.1)));
    }
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        DepthPrepass,
        DeferredPrepass,
        bevy::camera::Hdr,
        Transform::from_xyz(-5.0, 0.0, 1.6).looking_at(Vec3::new(0.0, 0.0, 1.0), UP),
    ));
}

/// `--screenshot <file>`: saves the window after 5 seconds, then quits.
fn screenshot_and_exit(mut commands: Commands, time: Res<Time>, mut taken: Local<Option<f32>>, mut exit: MessageWriter<AppExit>) {
    let Some(path) = std::env::args().skip_while(|a| a != "--screenshot").nth(1) else { return };
    let now = time.elapsed_secs();
    match *taken {
        None if now >= 5.0 => {
            commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
            *taken = Some(now);
        }
        Some(at) if now >= at + 0.5 => {
            exit.write(AppExit::Success);
        }
        _ => {}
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
