//! Gaussian splatting: a `.ply` or `.spz` next to a Facet sphere that crosses
//! it (the depth test must respect it), framed by its bulk, with the GPU time
//! of the three passes.
//!
//! ```powershell
//! cargo run -p oxide_render --release --example splat_demo -- path\to\cloud.ply --screenshot splat.png
//! cargo run -p oxide_render --release --example splat_demo -- path\to\cloud.ply --measure 1920x1080
//! ```
//!
//! Options: `--screenshot <png>` saves a frame and quits; `--measure <WxH>`
//! orbits for a few seconds at that size and prints the average GPU time of
//! `splat_project`, `splat_sort` and `splat_draw`; `--distance <radii>` (2.2)
//! moves the camera nearer or farther; `--angle <degrees>` (29) turns it around
//! the cloud, 0 = in front of it (+X), positive towards the right of who looks at it; `--axes y_up|y_down`,
//! `--sh <0..3>`; `--explode <m>`, `--noise <m>`, `--twist <rad/m>`,
//! `--dissolve <0..1>`, `--lighting <0..1>`, `--size <x>` set the component.

use std::sync::Arc;

use bevy::asset::AssetPlugin;
use bevy::diagnostic::DiagnosticsStore;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::window::WindowResolution;
use oxide_render::axes::*;
use oxide_render::facet::core::{dag, encode, hierarchy, testmesh};
use oxide_render::facet::{FacetAsset, FacetMesh3d};
use oxide_render::splat::core::{ConvertOptions, SourceAxes, convert, default_axes};
use oxide_render::splat::{GaussianSplat, SplatAsset, SplatHandles};

/// The camera of the demo (the renderer has cameras of its own).
#[derive(Component)]
struct DemoCamera;

#[derive(Resource, Clone, Default)]
struct Options {
    screenshot: Option<String>,
    measure: Option<(u32, u32)>,
    /// Camera distance, in radii of the bulk.
    distance: f32,
    /// Where the camera stands around the cloud, in radians.
    angle: f32,
    splat: GaussianSplat,
}

/// Frames since the cloud was framed, when, and the GPU times seen.
#[derive(Resource, Default)]
struct Run {
    framed: Option<u32>,
    since: f32,
    shot: bool,
    center: Vec3,
    radius: f32,
    samples: Vec<[f64; 3]>,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let source = args.first().filter(|a| !a.starts_with("--")).cloned().expect("usage: splat_demo <cloud.ply|cloud.spz> [options]");
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let number = |name: &str| value(name).map(|v| v.parse::<f32>().expect("a number"));

    let extension = source.rsplit_once('.').map_or("", |(_, e)| e).to_ascii_lowercase();
    let axes = match value("--axes").as_deref() {
        Some("y_up") => SourceAxes::YUp,
        Some("y_down") => SourceAxes::YDown,
        _ => default_axes(&extension),
    };
    let max_sh_degree = number("--sh").map_or(3, |v| v as u32);
    let bytes = std::fs::read(&source).expect("cannot read the cloud");
    let started = std::time::Instant::now();
    let (oxsplat, cloud) = convert(&extension, &bytes, ConvertOptions { axes, max_sh_degree }).expect("not a splat file");
    println!("{} splats, SH degree {}, converted in {:.2} s", cloud.splats.len(), cloud.sh_degree, started.elapsed().as_secs_f32());

    // The loader reads `<name>.oxsplat` from the asset folder.
    let folder = std::env::temp_dir().join("oxide-splat-demo");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(format!("demo.{extension}.oxsplat")), oxsplat).unwrap();

    let mut splat = GaussianSplat { splat: format!("demo.{extension}"), ..default() };
    if let Some(v) = number("--size") {
        splat.size = v;
    }
    if let Some(v) = number("--lighting") {
        splat.lighting = v;
    }
    if let Some(v) = number("--explode") {
        splat.deform.explode = v;
    }
    if let Some(v) = number("--noise") {
        splat.deform.noise = v;
    }
    if let Some(v) = number("--twist") {
        splat.deform.twist = v;
    }
    if let Some(v) = number("--dissolve") {
        splat.deform.dissolve = v;
    }
    let measure = value("--measure").map(|size| {
        let (w, h) = size.split_once('x').expect("WxH");
        (w.parse().unwrap(), h.parse().unwrap())
    });
    let (width, height) = measure.unwrap_or((1280, 720));
    let options = Options { screenshot: value("--screenshot"), measure, distance: number("--distance").unwrap_or(2.2), angle: number("--angle").map_or(0.5, f32::to_radians), splat };

    App::new()
        .add_plugins((
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        resolution: WindowResolution::new(width, height).with_scale_factor_override(1.0),
                        present_mode: bevy::window::PresentMode::AutoNoVsync,
                        ..default()
                    }),
                    ..default()
                })
                .set(AssetPlugin { file_path: folder.display().to_string(), ..default() }),
            RenderDiagnosticsPlugin,
            // The whole renderer, as in a game: Facet, Patina, the splats.
            oxide_render::OxideRenderPlugin::default(),
        ))
        .insert_resource(options)
        .init_resource::<Run>()
        .add_systems(Startup, setup)
        .add_systems(Update, (frame_cloud, finish).chain())
        .run();
}

fn setup(
    mut commands: Commands,
    options: Res<Options>,
    mut facets: ResMut<Assets<FacetAsset>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((Name::new("Cloud"), options.splat.clone(), Transform::default()));
    let mut sphere = testmesh::cube_sphere(64, Vec3::ZERO, 1.0, 0.0);
    sphere.validate().unwrap();
    let d = dag::build(&mut sphere);
    let h = hierarchy::build(&d);
    let e = encode::encode("sphere", &sphere, &d, &h, encode::effective_precision(&sphere, encode::DEFAULT_POSITION_PRECISION));
    let facet = facets.add(FacetAsset::in_memory(vec![Arc::new(e.mesh)], e.streaming));
    commands.spawn((
        Name::new("Sphere"),
        FacetMesh3d { asset: facet, mesh: 0 },
        MeshMaterial3d(materials.add(StandardMaterial { base_color: Color::srgb(0.8, 0.3, 0.2), ..default() })),
        Transform::from_scale(Vec3::ZERO),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 3000.0, ..default() },
        Transform::from_xyz(2.0, 3.0, 6.0).looking_at(Vec3::ZERO, UP),
    ));
    let mut camera = commands.spawn((DemoCamera, Camera3d::default(), Msaa::Off, Transform::from_xyz(5.0, 0.0, 1.0).looking_at(Vec3::ZERO, UP)));
    // Lit splats read Patina's radiance cache.
    if options.splat.lighting > 0.0 {
        camera.insert(oxide_render::patina::Patina::default());
    }
    commands.insert_resource(ClearColor(Color::srgb(0.06, 0.06, 0.07)));
}

/// Once the cloud is loaded: the camera frames its bulk, the sphere sits at
/// its centre, a third of its size.
fn frame_cloud(
    clouds: Query<Entity, With<GaussianSplat>>,
    handles: Res<SplatHandles>,
    assets: Res<Assets<SplatAsset>>,
    mut run: ResMut<Run>,
    mut sphere: Query<&mut Transform, (With<FacetMesh3d>, Without<DemoCamera>)>,
    mut camera: Query<&mut Transform, With<DemoCamera>>,
    options: Res<Options>,
    time: Res<Time>,
) {
    let Ok(cloud) = clouds.single() else { return };
    if run.framed.is_none() {
        let Some(asset) = handles.get(cloud, &assets) else { return };
        let (min, max) = asset.core_bounds();
        run.center = (min + max) * 0.5;
        run.radius = ((max - min).length() * 0.5).max(0.1);
        run.framed = Some(0);
        run.since = time.elapsed_secs();
        println!("bulk of the cloud: {min} .. {max}");
        if let Ok(mut sphere) = sphere.single_mut() {
            *sphere = Transform::from_translation(run.center).with_scale(Vec3::splat(run.radius / 3.0));
        }
    }
    let frames = run.framed.as_mut().unwrap();
    *frames += 1;
    // The measure turns around the cloud; the screenshot is still.
    let angle = if options.measure.is_some() { time.elapsed_secs() * 0.6 } else { options.angle };
    let distance = run.radius * options.distance;
    if let Ok(mut camera) = camera.single_mut() {
        // In front of the cloud (+X), a little to the right of who looks at it.
        let eye = run.center + Vec3::new(angle.cos() * distance, -angle.sin() * distance, run.radius * 0.5);
        *camera = Transform::from_translation(eye).looking_at(run.center, UP);
    }
}

fn finish(
    mut commands: Commands,
    options: Res<Options>,
    mut run: ResMut<Run>,
    diagnostics: Res<DiagnosticsStore>,
    time: Res<Time>,
    mut exit: MessageWriter<AppExit>,
) {
    if run.framed.is_none() {
        return;
    }
    // Seconds since the cloud loaded: the pipelines compile in the background.
    let age = time.elapsed_secs() - run.since;
    if let Some(path) = &options.screenshot {
        if age > 4.0 && !run.shot {
            run.shot = true;
            let _ = std::fs::remove_file(path);
            commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path.clone()));
        }
        // The PNG is written after the frame is read back.
        if run.shot && std::path::Path::new(path).is_file() || age > 30.0 {
            exit.write(AppExit::Success);
        }
        return;
    }
    if options.measure.is_none() {
        return;
    }
    if age > 4.0 {
        let gpu = |name: &str| {
            diagnostics
                .iter()
                .find(|d| d.path().as_str() == format!("render/{name}/elapsed_gpu"))
                .and_then(|d| d.value())
        };
        if let (Some(p), Some(s), Some(d)) = (gpu("splat_project"), gpu("splat_sort"), gpu("splat_draw")) {
            run.samples.push([p, s, d]);
        }
    }
    if age > 14.0 {
        let n = run.samples.len().max(1) as f64;
        let sum = run.samples.iter().fold([0.0; 3], |a, s| [a[0] + s[0], a[1] + s[1], a[2] + s[2]]);
        let (w, h) = options.measure.unwrap();
        println!(
            "{w}x{h}, {} samples: project {:.3} ms, sort {:.3} ms, draw {:.3} ms, total {:.3} ms",
            run.samples.len(),
            sum[0] / n,
            sum[1] / n,
            sum[2] / n,
            (sum[0] + sum[1] + sum[2]) / n
        );
        exit.write(AppExit::Success);
    }
}
