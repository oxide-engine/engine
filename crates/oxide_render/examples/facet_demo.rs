//! Scena di prova di Facet: mesh procedurali convertite all'avvio, accanto a
//! mesh normali di Bevy per controllare le intersezioni di profondità.
//!
//! ```powershell
//! cargo run -p oxide_render --example facet_demo -- --facet-view clusters
//! cargo run -p oxide_render --example facet_demo -- --screenshot out.png
//! ```

use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use oxide_render::axes::*;
use oxide_render::facet::core::{dag, encode, hierarchy, testmesh};
use oxide_render::facet::{FacetAsset, FacetMesh3d, FacetPlugin};

fn main() {
    App::new()
        .add_plugins((DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { resolution: (1280, 720).into(), ..default() }),
            ..default()
        }), AxesPlugin, FacetPlugin, oxide_render::decals::DecalPlugin))
        .add_systems(Startup, setup)
        .add_systems(Update, (spin, screenshot_and_exit))
        .run();
}

fn build(mesh: dag::SourceMesh, name: &str) -> FacetAsset {
    let mut mesh = mesh;
    mesh.validate().unwrap();
    let dag = dag::build(&mesh);
    let h = hierarchy::build(&dag);
    let precision = encode::effective_precision(&mesh, encode::DEFAULT_POSITION_PRECISION);
    let e = encode::encode(name, &mesh, &dag, &h, precision);
    FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming)
}

#[derive(Component)]
struct Spin;

fn setup(
    mut commands: Commands,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let sphere = facets.add(build(testmesh::cube_sphere(256, Vec3::ZERO, 1.0, 0.04), "sphere"));
    let islands = facets.add(build(testmesh::islands(400, 16), "islands"));

    let gold = materials.add(StandardMaterial {
        base_color: Color::srgb(1.0, 0.78, 0.34),
        metallic: 1.0,
        perceptual_roughness: 0.3,
        ..default()
    });
    let stone = materials.add(StandardMaterial { base_color: Color::srgb(0.55, 0.6, 0.75), perceptual_roughness: 0.8, ..default() });
    let gold_sphere = commands
        .spawn((FacetMesh3d { asset: sphere.clone(), mesh: 0 }, MeshMaterial3d(gold), Transform::from_xyz(0.0, 0.0, 1.0), Spin))
        .id();
    // `--layer-test`: la sfera d'oro su un altro layer, la camera non la deve vedere.
    if std::env::args().any(|a| a == "--layer-test") {
        commands.entity(gold_sphere).insert(bevy::camera::visibility::RenderLayers::layer(1));
    }
    for i in 0..6 {
        let y = -7.5 + i as f32 * 3.0;
        commands.spawn((
            FacetMesh3d { asset: sphere.clone(), mesh: 0 },
            MeshMaterial3d(stone.clone()),
            Transform::from_xyz(6.0, y, 0.6).with_scale(Vec3::splat(0.6)),
        ));
    }
    commands.spawn((
        FacetMesh3d { asset: islands, mesh: 0 },
        Transform::from_xyz(10.0, -30.0, 0.3).with_scale(Vec3::splat(0.25)),
    ));
    // Dietro un muro (mesh normale): l'occlusione le deve scartare senza cambiare l'immagine.
    for i in 0..12 {
        let y = -11.0 + i as f32 * 2.0;
        commands.spawn((
            FacetMesh3d { asset: sphere.clone(), mesh: 0 },
            Transform::from_xyz(14.0, y, 0.8).with_scale(Vec3::splat(0.7)),
        ));
    }
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.4, 16.0, 3.5))),
        MeshMaterial3d(materials.add(Color::srgb(0.5, 0.45, 0.4))),
        Transform::from_xyz(10.0, -2.0, 1.75),
    ));
    // Plain meshes that cross the sphere: the intersections must be sharp. The
    // red bar goes from left to right, longer on the right.
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.3, 3.4, 0.3))),
        MeshMaterial3d(materials.add(Color::srgb(0.8, 0.2, 0.1))),
        Transform::from_xyz(0.0, 0.2, 1.0),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(80.0, 80.0).z_up())),
        MeshMaterial3d(materials.add(Color::srgb(0.3, 0.35, 0.3))),
    ));
    commands.spawn((DirectionalLight { illuminance: 8000.0, shadow_maps_enabled: true, ..default() }, Transform::from_xyz(-2.0, 3.0, 8.0).looking_at(Vec3::ZERO, UP)));
    let camera = commands
        .spawn((Camera3d::default(), Msaa::Off, Transform::from_xyz(-4.5, 2.5, 2.4).looking_at(Vec3::new(1.0, 0.0, 0.8), UP)))
        .id();
    // `--decal`: una forward decal sulla sfera d'oro (Facet) e sul pavimento.
    if std::env::args().any(|a| a == "--decal") {
        commands.spawn((
            oxide_render::decals::Decal { color: Color::srgba(0.1, 0.9, 0.3, 0.9), ..default() },
            Transform::from_xyz(-0.6, 0.0, 1.6).with_scale(Vec3::new(1.6, 1.6, 2.0)),
        ));
    }
    // `--taa`: TAA di Bevy, che legge i motion vector (con `--facet-deferred`
    // anche quelli scritti da Facet).
    if std::env::args().any(|a| a == "--taa") {
        commands.entity(camera).insert(bevy::anti_alias::taa::TemporalAntiAliasing::default());
    }
    // `--ortho`: camera ortografica (come quelle di cattura delle card di Patina).
    if std::env::args().any(|a| a == "--ortho") {
        commands.entity(camera).insert(Projection::Orthographic(OrthographicProjection {
            scaling_mode: bevy::camera::ScalingMode::FixedVertical { viewport_height: 6.0 },
            ..OrthographicProjection::default_3d()
        }));
    }
}

fn spin(time: Res<Time>, mut q: Query<&mut Transform, With<Spin>>) {
    if std::env::args().any(|a| a == "--screenshot") {
        return;
    }
    for mut t in &mut q {
        t.rotate_z(time.delta_secs() * 0.3);
    }
}

fn screenshot_and_exit(mut commands: Commands, mut frame: Local<u32>, mut exit: MessageWriter<AppExit>) {
    let Some(path) = std::env::args().skip_while(|a| a != "--screenshot").nth(1) else { return };
    *frame += 1;
    if *frame == 90 {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path));
    }
    if *frame == 100 {
        exit.write(AppExit::Success);
    }
}
