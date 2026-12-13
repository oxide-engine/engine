//! Intel New Sponza in tre varianti, scelte a runtime con i tasti 1, 2 e 3.
//!
//! - 1: Sponza
//! - 2: Sponza con le tende (`pkg_a_curtains`)
//! - 3: Sponza con le 10k candele (`pkg_d_10k_candles`)
//!
//! Gli asset arrivano dal progetto Oxide (`oxide import`) in sviluppo e da
//! `OxideSponza.oxpak` nel gioco distribuito. Una parte si carica la prima
//! volta che una variante la chiede e poi resta in memoria: cambiare variante
//! è solo cambiare la visibilità delle radici.
//!
//! Controlli: 1/2/3 variante, WASD/QE movimento, tasto destro + mouse per
//! guardarsi intorno, Shift per andare veloci.
//!
//! La variante è anche la risorsa riflessa [`ActiveVariant`] (1, 2 o 3): dall'editor
//! si cambia con `oxide editor game.brp method=world.mutate_resources
//! params='{"resource":"sponza::ActiveVariant","path":".0","value":3}'`.
//!
//! `--bench` passa da solo per le tre varianti, misura caricamento e FPS e
//! chiude; `--variant <n>` sceglie quella iniziale.

use std::time::Instant;

use bevy::gltf::GltfLoaderSettings;
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::prelude::*;
use bevy::window::{PresentMode, PrimaryWindow};
use oxide_runtime::OxidePlugins;
use oxide_runtime::axes::{DOWN, UP, angles_of, look_angles, look_right};
use oxide_runtime::assets::{ProjectAssetsPlugin, use_project_assets};

const MAIN: &str = "main_sponza/NewSponza_Main_glTF_003.gltf";
const CURTAINS: &str = "pkg_a_curtains/NewSponza_Curtains_glTF.gltf";
const CANDLES: &str = "pkg_d_10k_candles/NewSponza_4_Combined_glTF.gltf";

struct Variant {
    key: KeyCode,
    name: &'static str,
    parts: &'static [&'static str],
}

const VARIANTS: [Variant; 3] = [
    Variant { key: KeyCode::Digit1, name: "Sponza", parts: &[MAIN] },
    Variant { key: KeyCode::Digit2, name: "Sponza with curtains", parts: &[MAIN, CURTAINS] },
    Variant { key: KeyCode::Digit3, name: "Sponza with 10k candles", parts: &[MAIN, CANDLES] },
];

fn main() -> AppExit {
    // During development the project can be fixed at compile time with the
    // OXIDE_PROJECT environment variable: needed when the editor starts the game without arguments.
    let assets = ProjectAssetsPlugin::from_env_or(option_env!("OXIDE_PROJECT")).unwrap_or_else(|error| {
        eprintln!(
            "assets not found: {error:#}\n\
             during development: `oxide import --project <project>` then --oxide-project <project> \
             (or OXIDE_PROJECT); the shipped game uses OxideSponza.oxpak next to the executable"
        );
        std::process::exit(1);
    });
    let args: Vec<String> = std::env::args().collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let initial = value("--variant").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 3) - 1;
    let bench = args.iter().any(|a| a == "--bench");

    App::new()
        .add_plugins(use_project_assets(OxidePlugins::new("Oxide Sponza").build(), Some(assets)))
        .insert_resource(GlobalAmbientLight { brightness: 400.0, ..default() })
        .register_type::<ActiveVariant>()
        .insert_resource(ActiveVariant(initial as u32 + 1))
        .insert_resource(Selection::new(initial))
        .insert_resource(Bench { enabled: bench, ..default() })
        .add_systems(Startup, setup)
        .add_systems(
            Update,
            (choose_variant, follow_active_variant, apply_variant, track_loading, run_bench, update_hud, fly_camera).chain(),
        )
        .run()
}

/// Una parte (un glTF) già richiesta: la sua radice resta nel mondo.
struct Part {
    path: &'static str,
    handle: Handle<WorldAsset>,
    root: Entity,
}

#[derive(Resource)]
struct Selection {
    active: usize,
    /// Variante appena scelta e non ancora applicata.
    pending: Option<usize>,
    parts: Vec<Part>,
    /// Quando è stata scelta la variante attiva, per il tempo di caricamento.
    since: Instant,
    /// Secondi per avere tutte le parti della variante attiva; `None` se carica ancora.
    load_time: Option<f32>,
}

impl Selection {
    fn new(initial: usize) -> Self {
        Self { active: initial, pending: Some(initial), parts: Vec::new(), since: Instant::now(), load_time: None }
    }

    fn select(&mut self, variant: usize) {
        if variant != self.active || self.parts.is_empty() {
            self.pending = Some(variant);
        }
    }
}

#[derive(Component)]
struct Hud;

#[derive(Component)]
struct FlyCamera {
    yaw: f32,
    pitch: f32,
}

fn setup(mut commands: Commands, mut window: Single<&mut Window, With<PrimaryWindow>>) {
    // Senza vsync: gli FPS dell'indicatore sono quelli veri, non quelli del monitor.
    window.present_mode = PresentMode::AutoNoVsync;

    commands.spawn((
        Name::new("Sun"),
        DirectionalLight { illuminance: 40_000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(4.0, -2.0, 20.0).looking_at(Vec3::new(-1.5, 1.0, 0.0), UP),
        CascadeShadowConfigBuilder { maximum_distance: 60.0, ..default() }.build(),
    ));
    let transform = Transform::from_xyz(0.4, 11.0, 1.7).looking_at(Vec3::new(-0.3, -8.0, 4.5), UP);
    let (yaw, pitch) = angles_of(transform.rotation);
    let camera = commands.spawn((
        Name::new("Camera"),
        Camera3d::default(),
        bevy::camera::Hdr,
        Msaa::Off,
        bevy::anti_alias::smaa::Smaa::default(),
        transform,
        FlyCamera { yaw, pitch },
    )).id();
    // Patina (illuminazione globale) sulla camera; `--no-patina` per il confronto.
    if !std::env::args().any(|arg| arg == "--no-patina") {
        commands.entity(camera).insert(oxide_runtime::renderer::patina::Patina::default());
    }
    commands.spawn((
        Name::new("HUD"),
        Hud,
        Text::new(""),
        TextFont { font_size: FontSize::Px(18.0), ..default() },
        TextColor(Color::WHITE),
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(10.0),
            left: Val::Px(10.0),
            padding: UiRect::axes(Val::Px(10.0), Val::Px(6.0)),
            ..default()
        },
    ));
}

/// Variante scelta, da 1 a 3. Riflessa perché l'editor la possa leggere e
/// cambiare via BRP; i tasti scrivono qui.
#[derive(Resource, Reflect, Clone, Copy, PartialEq, Debug)]
#[reflect(Resource)]
pub struct ActiveVariant(pub u32);

fn choose_variant(keys: Res<ButtonInput<KeyCode>>, mut active: ResMut<ActiveVariant>, bench: Res<Bench>) {
    if bench.enabled {
        return;
    }
    for (index, variant) in VARIANTS.iter().enumerate() {
        if keys.just_pressed(variant.key) {
            active.0 = index as u32 + 1;
        }
    }
}

fn follow_active_variant(active: Res<ActiveVariant>, mut selection: ResMut<Selection>) {
    if active.is_changed() && (1..=3).contains(&active.0) {
        selection.select(active.0 as usize - 1);
    }
}

/// Richiede le parti mancanti e mostra solo quelle della variante scelta.
fn apply_variant(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    mut selection: ResMut<Selection>,
    roots: Query<(Entity, &Name), Without<ChildOf>>,
) {
    let Some(variant) = selection.pending.take() else { return };
    // L'editor può aver ricaricato la scena: le radici sono entità nuove, o
    // non ci sono più.
    selection.parts.retain_mut(|part| {
        let root = roots.get(part.root).ok().or_else(|| roots.iter().find(|(_, name)| name.as_str() == part.path));
        root.map(|(root, _)| part.root = root).is_some()
    });
    selection.active = variant;
    selection.since = Instant::now();
    selection.load_time = None;
    let wanted = VARIANTS[variant].parts;
    for path in wanted {
        if selection.parts.iter().all(|p| p.path != *path) {
            let handle: Handle<WorldAsset> = asset_server
                .load_builder()
                // Il glTF principale contiene anche la camera fisica di 3ds Max.
                .with_settings(|settings: &mut GltfLoaderSettings| settings.load_cameras = false)
                .load(GltfAssetLabel::Scene(0).from_asset(*path));
            let root = commands.spawn((Name::new(*path), WorldAssetRoot(handle.clone()))).id();
            selection.parts.push(Part { path, handle, root });
        }
    }
    for part in &selection.parts {
        let visibility = if wanted.contains(&part.path) { Visibility::Inherited } else { Visibility::Hidden };
        commands.entity(part.root).insert(visibility);
    }
    info!("variant {}: {}", variant + 1, VARIANTS[variant].name);
}

fn track_loading(asset_server: Res<AssetServer>, mut selection: ResMut<Selection>) {
    if selection.load_time.is_some() || selection.pending.is_some() {
        return;
    }
    let wanted = VARIANTS[selection.active].parts;
    let ready = selection
        .parts
        .iter()
        .filter(|p| wanted.contains(&p.path))
        .all(|p| asset_server.is_loaded_with_dependencies(&p.handle));
    if ready {
        let seconds = selection.since.elapsed().as_secs_f32();
        selection.load_time = Some(seconds);
        info!("variant {} ready in {seconds:.2} s", selection.active + 1);
    }
}

/// FPS medi su finestre di mezzo secondo per l'indicatore. Tempo reale: dentro
/// l'editor in pausa il tempo virtuale è fermo, ma il rendering continua.
fn update_hud(
    time: Res<Time<Real>>,
    selection: Res<Selection>,
    mut hud: Single<&mut Text, With<Hud>>,
    mut fps: Local<(f32, u32, f32)>,
) {
    let (elapsed, frames, shown) = &mut *fps;
    *elapsed += time.delta_secs();
    *frames += 1;
    if *elapsed >= 0.5 {
        *shown = *frames as f32 / *elapsed;
        *elapsed = 0.0;
        *frames = 0;
    }
    let state = match selection.load_time {
        Some(seconds) => format!("ready in {seconds:.2} s"),
        None => format!("loading... {:.1} s", selection.since.elapsed().as_secs_f32()),
    };
    let mut lines = String::new();
    for (index, variant) in VARIANTS.iter().enumerate() {
        let marker = if index == selection.active { ">" } else { " " };
        lines.push_str(&format!("{marker} {}  {}\n", index + 1, variant.name));
    }
    hud.0 = format!("{lines}{state}   {:.0} FPS\nWASD/QE to move, hold right mouse button to look", *shown);
}

fn fly_camera(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    camera: Single<(&mut Transform, &mut FlyCamera)>,
) {
    let (mut transform, mut fly) = camera.into_inner();
    if buttons.pressed(MouseButton::Right) {
        fly.yaw += motion.delta.x * 0.003;
        fly.pitch = (fly.pitch - motion.delta.y * 0.003).clamp(-1.5, 1.5);
        transform.rotation = look_angles(fly.yaw, fly.pitch);
    }
    let right = look_right(transform.rotation);
    let mut direction = Vec3::ZERO;
    for (key, dir) in [
        (KeyCode::KeyW, transform.forward().as_vec3()),
        (KeyCode::KeyS, transform.back().as_vec3()),
        (KeyCode::KeyA, -right),
        (KeyCode::KeyD, right),
        (KeyCode::KeyE, UP),
        (KeyCode::KeyQ, DOWN),
    ] {
        if keys.pressed(key) {
            direction += dir;
        }
    }
    // Ferma, la camera non segna il Transform come cambiato.
    if direction == Vec3::ZERO {
        return;
    }
    let speed = if keys.pressed(KeyCode::ShiftLeft) { 8.0 } else { 2.5 };
    transform.translation += direction.normalize_or_zero() * speed * time.delta_secs();
}

/// Misura automatica: per ogni variante aspetta il caricamento, lascia
/// assestare, misura gli FPS; alla fine torna alla 1 per misurare un cambio a
/// parti già in memoria.
#[derive(Resource, Default)]
struct Bench {
    enabled: bool,
    /// Indice nella sequenza 0, 1, 2, 0.
    step: usize,
    /// Secondi dal caricamento della variante attiva.
    settled: f32,
    frames: Vec<f32>,
}

const BENCH_ORDER: [usize; 4] = [0, 1, 2, 0];
const WARMUP: f32 = 2.0;
const MEASURE: f32 = 5.0;

fn run_bench(
    time: Res<Time>,
    mut bench: ResMut<Bench>,
    selection: Res<Selection>,
    mut active: ResMut<ActiveVariant>,
    mut exit: MessageWriter<AppExit>,
) {
    if !bench.enabled || selection.pending.is_some() {
        return;
    }
    let wanted = BENCH_ORDER[bench.step];
    if selection.active != wanted {
        active.0 = wanted as u32 + 1;
        return;
    }
    let Some(load) = selection.load_time else { return };
    bench.settled += time.delta_secs();
    if bench.settled > WARMUP {
        bench.frames.push(time.delta_secs());
    }
    if bench.settled > WARMUP + MEASURE {
        let frames = std::mem::take(&mut bench.frames);
        let total: f32 = frames.iter().sum();
        let mut sorted = frames.clone();
        sorted.sort_by(f32::total_cmp);
        let p99 = sorted[((sorted.len() as f32 * 0.99) as usize).min(sorted.len() - 1)];
        println!(
            "[sponza] variant {} ({}): loading {load:.2} s, {:.1} FPS mean, {:.2} ms mean, p99 {:.2} ms",
            wanted + 1,
            VARIANTS[wanted].name,
            frames.len() as f32 / total,
            total * 1000.0 / frames.len() as f32,
            p99 * 1000.0,
        );
        bench.step += 1;
        bench.settled = 0.0;
        if bench.step == BENCH_ORDER.len() {
            exit.write(AppExit::Success);
        }
    }
}
