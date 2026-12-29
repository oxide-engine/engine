//! `--bench <seconds>`: flies over the world and writes how long the frames took.
//!
//! ```text
//! large_world --oxide-project <folder> --bench 40 [--speed 50] [--height 45] [--route city|cross|jump|still] [--out bench.json]
//! ```
//!
//! What is measured begins when the level is there and nothing is being loaded any more; how
//! long that took is written too.

use std::time::Instant;

use bevy::prelude::*;
use bevy::window::{PresentMode, WindowResolution};
use oxide_runtime::axes::UP;
use oxide_runtime::gameplay::prelude::PlayerPawn;
use serde_json::json;

pub struct BenchPlugin;

impl Plugin for BenchPlugin {
    fn build(&self, app: &mut App) {
        let args: Vec<String> = std::env::args().collect();
        let value = |name: &str| args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1)).cloned();
        let number = |name: &str, default: f32| value(name).and_then(|text| text.parse().ok()).unwrap_or(default);
        let Some(seconds) = args.iter().any(|arg| arg == "--bench").then(|| number("--bench", 40.0)) else { return };
        app.insert_resource(Bench {
            seconds,
            speed: number("--speed", 50.0),
            height: number("--height", 45.0),
            route: value("--route").unwrap_or_else(|| "city".to_owned()),
            out: value("--out"),
            size: [number("--width", 2560.0) as u32, number("--tall", 1440.0) as u32],
            begun: Instant::now(),
            loaded: None,
            calm: 0.0,
            flown: 0.0,
            frames: Vec::new(),
            entities: 0,
        })
        .add_systems(Startup, window)
        .add_systems(PostUpdate, fly.before(bevy::transform::TransformSystems::Propagate))
        .add_systems(Last, measure);
    }
}

/// How long nothing has to arrive before the measure begins (s).
const CALM: f32 = 4.0;

#[derive(Resource)]
struct Bench {
    seconds: f32,
    speed: f32,
    height: f32,
    route: String,
    out: Option<String>,
    size: [u32; 2],
    begun: Instant,
    /// How long it took before the frames were calm (s).
    loaded: Option<f32>,
    /// For how long nothing has arrived (s).
    calm: f32,
    flown: f32,
    frames: Vec<f32>,
    entities: u32,
}

fn window(mut window: Single<&mut Window>, bench: Res<Bench>) {
    window.present_mode = PresentMode::AutoNoVsync;
    window.resolution = WindowResolution::new(bench.size[0], bench.size[1]).with_scale_factor_override(1.0);
}

/// Where the camera is after `flown` metres, and where it looks.
fn place(route: &str, flown: f32, height: f32) -> Transform {
    let at = |x: f32, y: f32| Vec3::new(x, y, 12.0 + height);
    // From a place to another: `--route x,y,z,x,y,z`, to look at something.
    let from_to: Vec<f32> = route.split(',').filter_map(|number| number.trim().parse().ok()).collect();
    if let [x, y, z, to_x, to_y, to_z] = from_to[..] {
        return Transform::from_xyz(x, y, z).looking_at(Vec3::new(to_x, to_y, to_z), UP);
    }
    match route {
        "still" => Transform::from_translation(at(-200.0, 0.0)).looking_at(at(100.0, 40.0) - UP * height * 0.8, UP),
        // From one side of the world to the other, over everything.
        "cross" => {
            let x = -3800.0 + flown;
            Transform::from_translation(at(x, 48.0)).looking_at(at(x + 100.0, 60.0) - UP * 20.0, UP)
        }
        // From the middle of the city to the woods and back, all at once, every 200 metres of
        // flight: as somebody who travels by the map of a game.
        "jump" => {
            let from = if (flown / 200.0) as u32 % 2 == 0 { at(-200.0, 0.0) } else { at(2600.0, 2600.0) + UP * 60.0 };
            Transform::from_translation(from).looking_at(from + Vec3::new(300.0, 40.0, -height * 0.8), UP)
        }
        // Round the city, always over streets not seen yet.
        _ => {
            let radius = 260.0 + flown * 0.05;
            let angle = flown / radius;
            let point = |angle: f32| at(angle.cos() * radius, angle.sin() * radius);
            Transform::from_translation(point(angle)).looking_at(point(angle + 0.35) - UP * height * 0.5, UP)
        }
    }
}

fn fly(
    mut bench: ResMut<Bench>,
    time: Res<Time<Real>>,
    mut camera: Query<&mut Transform, (With<Camera3d>, With<Name>)>,
    pawns: Query<Entity, With<PlayerPawn>>,
    mut commands: Commands,
) {
    // Nobody walks here: the camera is of the flight.
    for pawn in &pawns {
        commands.entity(pawn).despawn();
    }
    if bench.loaded.is_some() {
        bench.flown += bench.speed * time.delta_secs();
    }
    let now = place(&bench.route, bench.flown, bench.height);
    for mut camera in &mut camera {
        *camera = now;
    }
}

fn measure(mut bench: ResMut<Bench>, time: Res<Time<Real>>, all: Query<Entity>, placed: Query<(), With<Transform>>, mut exit: MessageWriter<AppExit>) {
    let ms = time.delta_secs() * 1000.0;
    if bench.loaded.is_none() {
        // Calm: more or less the same entities for a while (some live for a frame).
        let entities = all.iter().len() as u32;
        let same = entities.abs_diff(bench.entities) < 20 && entities > 1000;
        if !same {
            bench.entities = entities;
        }
        bench.calm = if same { bench.calm + ms / 1000.0 } else { 0.0 };
        let waited = bench.begun.elapsed().as_secs_f32();
        if bench.calm > CALM || waited > 120.0 {
            bench.loaded = Some(waited);
            info!("bench: ready after {waited:.1} s, {entities} entities");
        }
        return;
    }
    bench.frames.push(ms);
    let total: f32 = bench.frames.iter().sum::<f32>() / 1000.0;
    if total < bench.seconds {
        return;
    }
    // The first frames still have the end of the loading in them.
    let begun = bench.frames.len().min(30);
    let mut frames = bench.frames.split_off(begun);
    let last = frames.len() - 1;
    let mean = frames.iter().sum::<f32>() / frames.len() as f32;
    // In the order they came, to see what happened when.
    let times: Vec<f32> = frames.iter().map(|ms| (ms * 10.0).round() / 10.0).collect();
    let longer = |limit: f32| frames.iter().filter(|ms| **ms > limit).count();
    let (over_16, over_33) = (longer(1000.0 / 60.0), longer(1000.0 / 30.0));
    frames.sort_by(f32::total_cmp);
    let at = |part: f32| frames[(last as f32 * part) as usize];
    let result = json!({
        "route": bench.route, "speed": bench.speed, "seconds": total, "frames": frames.len(),
        "ready_after_s": bench.loaded, "entities": all.iter().len(), "with_transform": placed.iter().len(),
        "mean_ms": mean, "p50_ms": at(0.5), "p95_ms": at(0.95), "p99_ms": at(0.99), "max_ms": at(1.0),
        "over_16.7": over_16, "over_33.3": over_33,
    });
    println!("BENCH {result}");
    if let Some(out) = &bench.out {
        let mut result = result;
        result["times_ms"] = json!(times);
        if let Err(err) = std::fs::write(out, format!("{result}\n")) {
            error!("{out}: {err}");
        }
    }
    exit.write(AppExit::Success);
}
