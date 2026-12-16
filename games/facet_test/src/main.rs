//! Facet test scene: the Megascans of the project `N:\OxideProjects\FacetTest`
//! in files, with copies ever farther away so the LOD can be seen. Primitives
//! with a `.facet` next to them are drawn by Facet, the rest by Bevy.
//!
//! It opens from the editor (the project's `[game] dir` points here) or from the command line:
//!
//! ```powershell
//! cargo run --release -p facet_test -- --oxide-project N:/OxideProjects/FacetTest
//! ```
//!
//! The Facet options apply here too: `--facet-view clusters|lod_level|…`,
//! `--facet-stats`, `--facet-off`.

use bevy::core_pipeline::prepass::{DeferredPrepass, DepthPrepass};
use bevy::prelude::*;
use oxide_runtime::axes::UP;
use oxide_runtime::instances::AssetInstance;
use oxide_runtime::{BaseColor, OxidePlugins, Shape};

/// The Megascans glTFs, logical paths in the Content.
const MEGASCANS: [&str; 6] = [
    "megascans/huge_icelandic_lava_cliff_sieoz/siEoZ_tier_1.gltf",
    "megascans/desert_cotton_xeogciyqx/xeogciyqx_tier_1.gltf",
    "megascans/aloe_vera_ve4tbbrha/ve4tbbrha_tier_1.gltf",
    "megascans/rhazya_xdjmfeqqx/xdjmfeqqx_tier_1.gltf",
    "megascans/alexandra_palm_ukgkcilia/ukgkcilia_tier_1.gltf",
    "megascans/cotton_grass_wlykecdia/wlykecdia_tier_1.gltf",
];

/// Copies of each scan, one behind the other.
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
    // Deferred: Facet writes to the G-buffer and Bevy does the lighting (like Patina).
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
