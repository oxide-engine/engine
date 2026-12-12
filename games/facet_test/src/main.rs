//! Scena di prova di Facet: i Megascans del progetto `N:\OxideProjects\FacetTest`
//! in file, con copie sempre più lontane perché si veda il LOD. Le primitive
//! con un `.facet` accanto le disegna Facet, il resto Bevy.
//!
//! Si apre dall'editor (`[game] dir` del progetto punta qui) o da riga di comando:
//!
//! ```powershell
//! cargo run --release -p facet_test -- --oxide-project N:/OxideProjects/FacetTest
//! ```
//!
//! Le opzioni di Facet valgono anche qui: `--facet-view clusters|lod_level|…`,
//! `--facet-stats`, `--facet-off`.

use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::prelude::*;
use oxide_runtime::axes::UP;
use oxide_runtime::instances::AssetInstance;
use oxide_runtime::{BaseColor, OxidePlugins, Shape};

/// I glTF dei Megascans, percorsi logici nel Content.
const MEGASCANS: [&str; 6] = [
    "megascans/huge_icelandic_lava_cliff_sieoz/siEoZ_tier_1.gltf",
    "megascans/desert_cotton_xeogciyqx/xeogciyqx_tier_1.gltf",
    "megascans/aloe_vera_ve4tbbrha/ve4tbbrha_tier_1.gltf",
    "megascans/rhazya_xdjmfeqqx/xdjmfeqqx_tier_1.gltf",
    "megascans/alexandra_palm_ukgkcilia/ukgkcilia_tier_1.gltf",
    "megascans/cotton_grass_wlykecdia/wlykecdia_tier_1.gltf",
];

/// Copie di ogni scansione, una dietro l'altra.
const COPIES: usize = 6;

fn main() -> AppExit {
    App::new().add_plugins(OxidePlugins::new("Facet Test")).add_systems(Startup, setup).run()
}

fn setup(mut commands: Commands) {
    for (i, path) in MEGASCANS.iter().enumerate() {
        let name = path.split('/').nth(1).unwrap_or(path);
        let row = commands
            .spawn((Name::new(name.to_owned()), Transform::from_xyz(0.0, -(i as f32 * 4.0 - 10.0), 0.0), Visibility::default()))
            .id();
        for k in 0..COPIES {
            commands.spawn((
                Name::new(format!("{name} #{k}")),
                AssetInstance { path: (*path).to_owned() },
                Transform::from_xyz(-(k as f32) * 6.0, 0.0, 0.0),
                ChildOf(row),
            ));
        }
    }
    commands.spawn((
        Name::new("Ground"),
        Shape::Plane { size: Vec2::splat(200.0) },
        BaseColor(Color::srgb(0.32, 0.30, 0.27)),
        Transform::default(),
    ));
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { illuminance: 30_000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(6.0, -4.0, 10.0).looking_at(Vec3::ZERO, UP),
    ));
    // Deferred: Facet scrive nel G-buffer e la luce la fa Bevy (come Patina).
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        Msaa::Off,
        bevy::camera::Hdr,
        DepthPrepass,
        DeferredPrepass,
        Transform::from_xyz(8.0, 0.0, 3.5).looking_at(Vec3::new(-8.0, 0.0, 0.5), UP),
    ));
}
