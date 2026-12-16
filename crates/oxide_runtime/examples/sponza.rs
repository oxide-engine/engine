//! Viewer of Intel New Sponza processed with `oxide import`.
//!
//! ```powershell
//! oxide import --project N:\OxideProjects\Sponza
//! cargo run --release -p oxide_runtime --example sponza -- --oxide-project N:\OxideProjects\Sponza
//! ```
//!
//! Options: `--curtains` adds the curtains, `--candles` the 10k candles,
//! `--exit-after <s>` closes by itself after loading (for measurements),
//! `--no-gltf-lights` ignores the glTF lights (the 10k candles have one each),
//! `--oxide-pack <file>` reads from an archive written by `oxide pack`,
//! `--raw` loads the PNG sources of `Content` instead of the processed ones (comparison).
//! Prints the loading time and the average FPS without vsync.

use std::time::Instant;

use bevy::gltf::GltfLoaderSettings;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::prelude::*;
use bevy::window::{PresentMode, PrimaryWindow};
use oxide_runtime::OxidePlugins;
use oxide_runtime::axes::UP;
use oxide_runtime::assets::{ProjectAssetsPlugin, use_project_assets};

const MAIN: &str = "main_sponza/NewSponza_Main_glTF_003.gltf";
const CURTAINS: &str = "pkg_a_curtains/NewSponza_Curtains_glTF.gltf";
const CANDLES: &str = "pkg_d_10k_candles/NewSponza_4_Combined_glTF.gltf";

/// Seconds of settling after loading before measuring FPS.
const WARMUP: f32 = 3.0;
const MEASURE: f32 = 5.0;

#[derive(Resource)]
struct Bench {
    started: Instant,
    /// When the requests to the AssetServer started (renderer already ready).
    requested: Instant,
    scenes: Vec<Handle<WorldAsset>>,
    loaded_at: Option<f32>,
    frames: Vec<f32>,
    exit_after: Option<f32>,
}

fn main() -> AppExit {
    let assets = ProjectAssetsPlugin::from_env().unwrap_or_else(|error| {
        eprintln!("project not found: {error:#}\nrun `oxide import` first");
        std::process::exit(1);
    });
    let args: Vec<String> = std::env::args().collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let exit_after = args
        .iter()
        .position(|a| a == "--exit-after")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok());

    let mut paths = vec![MAIN];
    if flag("--curtains") {
        paths.push(CURTAINS);
    }
    if flag("--candles") {
        paths.push(CANDLES);
    }

    let plugins = OxidePlugins::new("Oxide Sponza").build();
    let plugins = if flag("--raw") {
        // Bevy's loader directly on the sources: 4K PNG without mips.
        let content = assets.content_dir().expect("--raw needs a project, not a .oxpak");
        let content = content.to_string_lossy().into_owned();
        use_project_assets(plugins, None).set(AssetPlugin { file_path: content, ..default() })
    } else {
        use_project_assets(plugins, Some(assets))
    };

    let started = Instant::now();
    App::new()
        .add_plugins(plugins)
        .insert_resource(GlobalAmbientLight { brightness: 400.0, ..default() })
        .insert_resource(BenchConfig {
            paths,
            exit_after,
            started,
            gltf_lights: !flag("--no-gltf-lights"),
        })
        .add_systems(Startup, setup)
        .add_systems(Update, (track_loading, measure_fps).chain())
        .run()
}

#[derive(Resource)]
struct BenchConfig {
    paths: Vec<&'static str>,
    exit_after: Option<f32>,
    started: Instant,
    gltf_lights: bool,
}

fn setup(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    config: Res<BenchConfig>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    // Without vsync, otherwise the measured FPS are the monitor's.
    window.present_mode = PresentMode::AutoNoVsync;

    let requested = Instant::now();
    let mut scenes = Vec::new();
    let gltf_lights = config.gltf_lights;
    for path in &config.paths {
        // The main glTF also contains the physical 3ds Max camera: ours is enough.
        let handle: Handle<WorldAsset> = asset_server
            .load_builder()
            .with_settings(move |settings: &mut GltfLoaderSettings| {
                settings.load_cameras = false;
                settings.load_lights = gltf_lights;
            })
            .load(GltfAssetLabel::Scene(0).from_asset(*path));
        commands.spawn((Name::new(*path), WorldAssetRoot(handle.clone())));
        scenes.push(handle);
    }
    commands.insert_resource(Bench {
        started: config.started,
        requested,
        scenes,
        loaded_at: None,
        frames: Vec::new(),
        exit_after: config.exit_after,
    });

    // Sun coming in from the courtyard skylight.
    commands.spawn((
        Name::new("Sun"),
        DirectionalLight {
            illuminance: 40_000.0,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(4.0, -2.0, 20.0).looking_at(Vec3::new(-1.5, 1.0, 0.0), UP),
        CascadeShadowConfigBuilder { maximum_distance: 60.0, ..default() }.build(),
    ));
    commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        bevy::camera::Hdr,
        Msaa::Off,
        bevy::anti_alias::smaa::Smaa::default(),
        Transform::from_xyz(0.4, 11.0, 1.7).looking_at(Vec3::new(-0.3, -8.0, 4.5), UP),
    ));
}

fn track_loading(mut bench: ResMut<Bench>, asset_server: Res<AssetServer>) {
    if bench.loaded_at.is_some() {
        return;
    }
    if bench.requested.elapsed().as_secs() > 120 {
        eprintln!("[oxide] loading not finished after 120 s");
        std::process::exit(2);
    }
    if bench.scenes.iter().all(|h| asset_server.is_loaded_with_dependencies(h)) {
        let seconds = bench.started.elapsed().as_secs_f32();
        bench.loaded_at = Some(seconds);
        println!(
            "[oxide] scenes loaded with all their dependencies: {:.2} s since the request, {seconds:.2} s since startup",
            bench.requested.elapsed().as_secs_f32()
        );
    }
}

fn measure_fps(mut bench: ResMut<Bench>, time: Res<Time>, mut exit: MessageWriter<AppExit>) {
    let Some(loaded_at) = bench.loaded_at else { return };
    let since_load = bench.started.elapsed().as_secs_f32() - loaded_at;
    if since_load > WARMUP && since_load <= WARMUP + MEASURE {
        bench.frames.push(time.delta_secs());
    } else if since_load > WARMUP + MEASURE && !bench.frames.is_empty() {
        let frames = std::mem::take(&mut bench.frames);
        let total: f32 = frames.iter().sum();
        let mut sorted = frames.clone();
        sorted.sort_by(f32::total_cmp);
        let p99 = sorted[(sorted.len() as f32 * 0.99) as usize - 1];
        println!(
            "[oxide] {} frames in {total:.2} s: {:.1} FPS average, {:.2} ms average, p99 {:.2} ms",
            frames.len(),
            frames.len() as f32 / total,
            total * 1000.0 / frames.len() as f32,
            p99 * 1000.0
        );
    }
    if let Some(limit) = bench.exit_after
        && since_load > limit
    {
        exit.write(AppExit::Success);
    }
}
