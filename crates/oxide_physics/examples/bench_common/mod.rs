//! Common part of the physics benchmarks (`bench_avian`, `bench_rapier`).
//!
//! Each engine builds the same two scenes with the same positions:
//!
//! - `pile`: thousands of boxes and spheres that fall into a tub and stack up;
//! - `queries`: thousands of static colliders queried at every step with
//!   raycast, shape cast and overlap, run in parallel on the `ComputeTaskPool`.
//!
//! Time advances by 1/60 s at every `app.update()` and physics runs in the fixed
//! schedule: one update = one step. The wall time of every update and the CPU
//! time of the process are measured, and their ratio tells how many cores
//! were really busy.
//!
//! The number of threads must be chosen at process start (rayon's global pool
//! is configured only once): to compare 1, 4 and N threads the binary is
//! launched several times, as `crates/oxide_physics/bench.ps1` does, or by hand:
//!
//! ```text
//! cargo run --release -p oxide_physics --example bench_avian -- --scene pile --threads 4
//! ```

#![allow(dead_code)]

use bevy::app::{TaskPoolOptions, TaskPoolPlugin};
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use std::time::{Duration, Instant};

pub const DT: f32 = 1.0 / 60.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SceneKind {
    Pile,
    Queries,
}

#[derive(Clone, Debug)]
pub struct Args {
    pub scene: SceneKind,
    pub threads: usize,
    pub bodies: usize,
    pub steps: usize,
    pub warmup: usize,
    pub rays: usize,
    pub shape_casts: usize,
    pub overlaps: usize,
    /// Avian only: solver sub-steps (the engine's default if absent).
    pub substeps: Option<u32>,
}

impl Args {
    pub fn parse() -> Self {
        let mut args = Args {
            scene: SceneKind::Pile,
            threads: available_threads(),
            bodies: 0,
            steps: 0,
            warmup: 30,
            rays: 10_000,
            shape_casts: 2_000,
            overlaps: 2_000,
            substeps: None,
        };
        let raw: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        let value = |i: usize| raw.get(i + 1).cloned().unwrap_or_else(|| panic!("missing value for {}", raw[i]));
        while i < raw.len() {
            match raw[i].as_str() {
                "--scene" => {
                    args.scene = match value(i).as_str() {
                        "pile" => SceneKind::Pile,
                        "queries" => SceneKind::Queries,
                        other => panic!("unknown scene: {other} (pile | queries)"),
                    }
                }
                "--threads" => {
                    let v = value(i);
                    args.threads = if v == "all" { available_threads() } else { v.parse().expect("--threads") }
                }
                "--bodies" => args.bodies = value(i).parse().expect("--bodies"),
                "--steps" => args.steps = value(i).parse().expect("--steps"),
                "--warmup" => args.warmup = value(i).parse().expect("--warmup"),
                "--rays" => args.rays = value(i).parse().expect("--rays"),
                "--shape-casts" => args.shape_casts = value(i).parse().expect("--shape-casts"),
                "--overlaps" => args.overlaps = value(i).parse().expect("--overlaps"),
                "--substeps" => args.substeps = Some(value(i).parse().expect("--substeps")),
                other => panic!("unknown argument: {other}"),
            }
            i += 2;
        }
        assert!(
            (1..=4 * available_threads()).contains(&args.threads),
            "--threads {} out of range (1..={})",
            args.threads,
            4 * available_threads()
        );
        if args.bodies == 0 {
            args.bodies = match args.scene {
                SceneKind::Pile => 4_000,
                SceneKind::Queries => 20_000,
            };
        }
        if args.steps == 0 {
            args.steps = match args.scene {
                SceneKind::Pile => 600,
                SceneKind::Queries => 300,
            };
        }
        args
    }
}

pub fn available_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

/// App without a window with the requested number of threads, both for Bevy's pools
/// and for rayon's global one (which Rapier and parry use with `parallel`).
pub fn headless_app(threads: usize) -> App {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global()
        .expect("rayon pool already configured");
    // `TaskPoolOptions::with_num_threads(n)` splits n between the IO, async and
    // compute pools: with 4, compute would get 2. Here compute (the one used
    // by physics) gets exactly `threads` threads.
    let mut options = TaskPoolOptions::default();
    options.min_total_threads = threads + 2;
    options.max_total_threads = threads + 2;
    options.io.max_threads = 1;
    options.async_compute.max_threads = 1;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins.set(TaskPoolPlugin { task_pool_options: options }))
    .add_plugins(TransformPlugin)
    // Avian (colliders from meshes) listens to the events of `Mesh` assets.
    .add_plugins(AssetPlugin::default())
    .init_asset::<Mesh>()
    .insert_resource(Time::<Fixed>::from_seconds(DT as f64))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(DT)));
    app
}

/// A body of the `pile` scene.
#[derive(Clone, Copy)]
pub struct BodySpawn {
    pub position: Vec3,
    pub is_box: bool,
    /// Half the side for boxes, radius for spheres.
    pub size: f32,
}

/// Inner width of the tub of the `pile` scene.
pub fn pile_half_extent(bodies: usize) -> f32 {
    // About 12 bodies per square metre of floor per layer, ~20 layers.
    ((bodies as f32 / 20.0).sqrt() * 0.6).max(4.0)
}

/// Deterministic positions: a grid above the tub, with a small
/// offset to avoid perfect (and unstable) piles of aligned objects.
pub fn pile_bodies(bodies: usize) -> Vec<BodySpawn> {
    let half = pile_half_extent(bodies) - 0.5;
    let per_side = ((half * 2.0) / 0.9).floor().max(1.0) as usize;
    let per_layer = per_side * per_side;
    let mut rng = Lcg(42);
    (0..bodies)
        .map(|i| {
            let layer = i / per_layer;
            let in_layer = i % per_layer;
            let x = -half + (in_layer % per_side) as f32 * 0.9 + rng.next() * 0.1;
            let y = -half + (in_layer / per_side) as f32 * 0.9 + rng.next() * 0.1;
            let z = 1.0 + layer as f32 * 0.9;
            BodySpawn { position: Vec3::new(x, y, z), is_box: i % 2 == 0, size: 0.35 }
        })
        .collect()
}

/// Static walls of the tub: (centre, half of the dimensions).
pub fn pile_walls(bodies: usize) -> Vec<(Vec3, Vec3)> {
    let h = pile_half_extent(bodies);
    let height = 40.0;
    vec![
        (Vec3::new(0.0, 0.0, -0.5), Vec3::new(h + 1.0, h + 1.0, 0.5)),
        (Vec3::new(h + 0.5, 0.0, height / 2.0), Vec3::new(0.5, h + 1.0, height / 2.0)),
        (Vec3::new(-h - 0.5, 0.0, height / 2.0), Vec3::new(0.5, h + 1.0, height / 2.0)),
        (Vec3::new(0.0, h + 0.5, height / 2.0), Vec3::new(h + 1.0, 0.5, height / 2.0)),
        (Vec3::new(0.0, -h - 0.5, height / 2.0), Vec3::new(h + 1.0, 0.5, height / 2.0)),
    ]
}

/// Static colliders of the `queries` scene: a sparse 3D grid.
pub fn static_colliders(count: usize) -> Vec<BodySpawn> {
    let side = (count as f32).cbrt().ceil() as usize;
    let mut rng = Lcg(7);
    (0..count)
        .map(|i| {
            let x = (i % side) as f32;
            let y = ((i / side) % side) as f32;
            let z = (i / (side * side)) as f32;
            let jitter = Vec3::new(rng.next(), rng.next(), rng.next()) * 0.8;
            BodySpawn {
                position: Vec3::new(x, y, z) * 2.0 + jitter,
                is_box: i % 2 == 0,
                size: 0.3 + rng.next() * 0.3,
            }
        })
        .collect()
}

/// Side of the cube occupied by the static colliders.
pub fn static_extent(count: usize) -> f32 {
    (count as f32).cbrt().ceil() * 2.0
}

/// A query of the `queries` scene: origin and direction.
#[derive(Clone, Copy)]
pub struct Probe {
    pub origin: Vec3,
    pub direction: Dir3,
}

/// Rays that start from a face of the volume and cross it.
pub fn probes(count: usize, extent: f32, seed: u64) -> Vec<Probe> {
    let mut rng = Lcg(seed);
    (0..count)
        .map(|_| {
            let origin = Vec3::new(rng.next() * extent, rng.next() * extent, -2.0);
            let target = Vec3::new(rng.next() * extent, rng.next() * extent, extent + 2.0);
            Probe { origin, direction: Dir3::new(target - origin).unwrap_or(Dir3::Z) }
        })
        .collect()
}

/// Points for the overlap queries, inside the volume.
pub fn overlap_points(count: usize, extent: f32) -> Vec<Vec3> {
    let mut rng = Lcg(99);
    (0..count).map(|_| Vec3::new(rng.next(), rng.next(), rng.next()) * extent).collect()
}

/// Minimal deterministic pseudo-random generator.
pub struct Lcg(pub u64);

impl Lcg {
    /// A number in [0, 1).
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

/// Time spent in queries during the last step, and how many hit.
#[derive(Resource, Default)]
pub struct QueryStats {
    pub last: Duration,
    pub hits: usize,
}

/// Runs the steps and prints the results.
pub fn run(engine: &str, args: &Args, mut app: App, extra: &str) {
    app.init_resource::<QueryStats>();
    app.finish();
    app.cleanup();
    for _ in 0..args.warmup {
        app.update();
    }
    let mut steps = Vec::with_capacity(args.steps);
    let mut queries = Vec::with_capacity(args.steps);
    let mut hits = 0;
    let cpu_start = process_cpu_time();
    let wall_start = Instant::now();
    for _ in 0..args.steps {
        let start = Instant::now();
        app.update();
        steps.push(start.elapsed());
        let stats = app.world().resource::<QueryStats>();
        queries.push(stats.last);
        hits = stats.hits;
    }
    let wall = wall_start.elapsed();
    let cpu = process_cpu_time() - cpu_start;

    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut sorted: Vec<f64> = steps.iter().map(|d| ms(*d)).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
    let median = sorted[sorted.len() / 2];
    let p95 = sorted[(sorted.len() as f64 * 0.95) as usize - 1];
    let query_mean = queries.iter().map(|d| ms(*d)).sum::<f64>() / queries.len() as f64;
    let cores = cpu.as_secs_f64() / wall.as_secs_f64();
    let scene = match args.scene {
        SceneKind::Pile => "pile",
        SceneKind::Queries => "queries",
    };
    println!(
        "| {engine} | {scene} | {bodies} | {threads} | {mean:.3} | {median:.3} | {p95:.3} | {fps:.0} | {query} | {cores:.2} | {extra} |",
        bodies = args.bodies,
        threads = args.threads,
        fps = 1000.0 / mean,
        query = if args.scene == SceneKind::Queries { format!("{query_mean:.3} ({hits} hit)") } else { "-".into() },
    );
}

/// CPU time (user + kernel) of the whole process.
pub fn process_cpu_time() -> Duration {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut creation, &mut exit, &mut kernel, &mut user)
            .expect("GetProcessTimes");
    }
    let hundreds = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
    Duration::from_nanos((hundreds(kernel) + hundreds(user)) * 100)
}
