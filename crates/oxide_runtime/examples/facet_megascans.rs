//! Megascans con Facet: tutti i glTF del progetto di prova in fila, più copie
//! della scansione più densa. Le primitive con `.facet` accanto le disegna
//! Facet (sostituzione automatica), il resto è Bevy.
//!
//! ```powershell
//! cargo run -p oxide_runtime --example facet_megascans --release -- --oxide-project N:/OxideProjects/FacetTest --facet-deferred
//! ```
//!
//! Opzioni di Facet utili: `--facet-view clusters|lod_level|pages|...`,
//! `--facet-stats`, `--facet-off`, `--facet-screenshot <png>`.

use bevy::gltf::GltfLoaderSettings;
use bevy::prelude::*;
use oxide_runtime::OxidePlugins;

const ASSETS: [&str; 6] = [
    "megascans/huge_icelandic_lava_cliff_sieoz/siEoZ_tier_1.gltf",
    "megascans/desert_cotton_xeogciyqx/xeogciyqx_tier_1.gltf",
    "megascans/aloe_vera_ve4tbbrha/ve4tbbrha_tier_1.gltf",
    "megascans/rhazya_xdjmfeqqx/xdjmfeqqx_tier_1.gltf",
    "megascans/alexandra_palm_ukgkcilia/ukgkcilia_tier_1.gltf",
    "megascans/cotton_grass_wlykecdia/wlykecdia_tier_1.gltf",
];

fn main() {
    App::new().add_plugins(OxidePlugins::new("Facet Megascans")).add_systems(Startup, setup).run();
}

fn setup(mut commands: Commands, asset_server: Res<AssetServer>, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    for (i, path) in ASSETS.iter().enumerate() {
        let scene: Handle<WorldAsset> = asset_server
            .load_builder()
            .with_settings(|s: &mut GltfLoaderSettings| s.load_cameras = false)
            .load(GltfAssetLabel::Scene(0).from_asset(*path));
        // Una fila per asset, con copie sempre più lontane: il LOD si vede.
        for k in 0..6 {
            commands.spawn((
                Name::new(format!("{path} #{k}")),
                WorldAssetRoot(scene.clone()),
                Transform::from_xyz(i as f32 * 4.0 - 10.0, 0.0, -(k as f32) * 6.0),
            ));
        }
    }
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(200.0, 200.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.32, 0.30, 0.27))),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 30_000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(4.0, 10.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Camera3d::default(),
        Msaa::Off,
        bevy::camera::Hdr,
        Transform::from_xyz(0.0, 3.5, 8.0).looking_at(Vec3::new(0.0, 0.5, -8.0), Vec3::Y),
    ));
}
