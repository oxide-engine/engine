//! Visualizzatore di Intel New Sponza processato con `oxide import`.
//!
//! ```powershell
//! oxide import --project N:\OxideProjects\Sponza
//! cargo run --release -p oxide_runtime --example sponza -- --oxide-project N:\OxideProjects\Sponza
//! ```
//!
//! Opzioni: `--curtains` aggiunge le tende, `--candles` le 10k candele,
//! `--exit-after <s>` chiude da solo dopo il caricamento (per le misure),
//! `--no-gltf-lights` ignora le luci dei glTF (le 10k candele ne hanno una a testa),
//! `--oxide-pack <file>` legge da un archivio scritto da `oxide pack`,
//! `--raw` carica le sorgenti PNG di `Content` invece dei processati (confronto).
//! Stampa il tempo di caricamento e gli FPS medi senza vsync.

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

/// Secondi di assestamento dopo il caricamento prima di misurare gli FPS.
const WARMUP: f32 = 3.0;
const MEASURE: f32 = 5.0;

#[derive(Resource)]
struct Bench {
    started: Instant,
    /// Quando sono partite le richieste all'AssetServer (renderer già pronto).
    requested: Instant,
    scenes: Vec<Handle<WorldAsset>>,
    loaded_at: Option<f32>,
    frames: Vec<f32>,
    exit_after: Option<f32>,
}

fn main() -> AppExit {
    let assets = ProjectAssetsPlugin::from_env().unwrap_or_else(|error| {
        eprintln!("progetto non trovato: {error:#}\nlancia prima `oxide import`");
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
        // Loader di Bevy direttamente sulle sorgenti: PNG 4K senza mip.
        let content = assets.content_dir().expect("--raw richiede un progetto, non un .oxpak");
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
    // Senza vsync, altrimenti gli FPS misurati sono quelli del monitor.
    window.present_mode = PresentMode::AutoNoVsync;

    let requested = Instant::now();
    let mut scenes = Vec::new();
    let gltf_lights = config.gltf_lights;
    for path in &config.paths {
        // Il glTF principale contiene anche la camera fisica di 3ds Max: la nostra basta.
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

    // Sole che entra dal lucernario del cortile.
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
        eprintln!("[oxide] caricamento non completato dopo 120 s");
        std::process::exit(2);
    }
    if bench.scenes.iter().all(|h| asset_server.is_loaded_with_dependencies(h)) {
        let seconds = bench.started.elapsed().as_secs_f32();
        bench.loaded_at = Some(seconds);
        println!(
            "[oxide] scene caricate con tutte le dipendenze: {:.2} s dalla richiesta, {seconds:.2} s dall'avvio",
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
            "[oxide] {} frame in {total:.2} s: {:.1} FPS medi, {:.2} ms medi, p99 {:.2} ms",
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
