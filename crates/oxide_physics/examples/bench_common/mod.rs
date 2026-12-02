//! Parte comune dei benchmark di fisica (`bench_avian`, `bench_rapier`).
//!
//! Ogni motore costruisce le stesse due scene con le stesse posizioni:
//!
//! - `pile`: migliaia di box e sfere che cadono in una vasca e si impilano;
//! - `queries`: migliaia di collider statici interrogati a ogni passo con
//!   raycast, shape cast e overlap, eseguiti in parallelo sul `ComputeTaskPool`.
//!
//! Il tempo avanza di 1/60 s a ogni `app.update()` e la fisica gira nello
//! schedule fisso: un update = un passo. Si misura il tempo di parete di ogni
//! update e il tempo di CPU del processo, il cui rapporto dice quanti core
//! sono stati occupati davvero.
//!
//! Il numero di thread va scelto all'avvio del processo (il pool globale di
//! rayon si configura una volta sola): per confrontare 1, 4 e N thread si
//! lancia il binario più volte, come fa `crates/oxide_physics/bench.ps1`, o a mano:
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
    /// Solo Avian: sotto-passi del solver (default del motore se assente).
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
        let value = |i: usize| raw.get(i + 1).cloned().unwrap_or_else(|| panic!("manca il valore di {}", raw[i]));
        while i < raw.len() {
            match raw[i].as_str() {
                "--scene" => {
                    args.scene = match value(i).as_str() {
                        "pile" => SceneKind::Pile,
                        "queries" => SceneKind::Queries,
                        other => panic!("scena sconosciuta: {other} (pile | queries)"),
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
                other => panic!("argomento sconosciuto: {other}"),
            }
            i += 2;
        }
        assert!(
            (1..=4 * available_threads()).contains(&args.threads),
            "--threads {} fuori scala (1..={})",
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

/// App senza finestra con il numero di thread chiesto, sia per i pool di Bevy
/// sia per quello globale di rayon (che Rapier e parry usano con `parallel`).
pub fn headless_app(threads: usize) -> App {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build_global()
        .expect("pool di rayon già configurato");
    // `TaskPoolOptions::with_num_threads(n)` divide n fra i pool IO, async e
    // compute: con 4 al compute ne andrebbero 2. Qui il compute (quello usato
    // dalla fisica) riceve esattamente `threads` thread.
    let mut options = TaskPoolOptions::default();
    options.min_total_threads = threads + 2;
    options.max_total_threads = threads + 2;
    options.io.max_threads = 1;
    options.async_compute.max_threads = 1;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins.set(TaskPoolPlugin { task_pool_options: options }))
    .add_plugins(TransformPlugin)
    // Avian (collider dalle mesh) ascolta gli eventi degli asset `Mesh`.
    .add_plugins(AssetPlugin::default())
    .init_asset::<Mesh>()
    .insert_resource(Time::<Fixed>::from_seconds(DT as f64))
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(DT)));
    app
}

/// Un corpo della scena `pile`.
#[derive(Clone, Copy)]
pub struct BodySpawn {
    pub position: Vec3,
    pub is_box: bool,
    /// Metà del lato per i box, raggio per le sfere.
    pub size: f32,
}

/// Larghezza interna della vasca della scena `pile`.
pub fn pile_half_extent(bodies: usize) -> f32 {
    // Circa 12 corpi per metro quadro di fondo per strato, ~20 strati.
    ((bodies as f32 / 20.0).sqrt() * 0.6).max(4.0)
}

/// Posizioni deterministiche: una griglia sopra la vasca, con un piccolo
/// sfasamento per evitare pile perfette (e instabili) di oggetti allineati.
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
            let z = -half + (in_layer / per_side) as f32 * 0.9 + rng.next() * 0.1;
            let y = 1.0 + layer as f32 * 0.9;
            BodySpawn { position: Vec3::new(x, y, z), is_box: i % 2 == 0, size: 0.35 }
        })
        .collect()
}

/// Pareti statiche della vasca: (centro, metà delle dimensioni).
pub fn pile_walls(bodies: usize) -> Vec<(Vec3, Vec3)> {
    let h = pile_half_extent(bodies);
    let height = 40.0;
    vec![
        (Vec3::new(0.0, -0.5, 0.0), Vec3::new(h + 1.0, 0.5, h + 1.0)),
        (Vec3::new(h + 0.5, height / 2.0, 0.0), Vec3::new(0.5, height / 2.0, h + 1.0)),
        (Vec3::new(-h - 0.5, height / 2.0, 0.0), Vec3::new(0.5, height / 2.0, h + 1.0)),
        (Vec3::new(0.0, height / 2.0, h + 0.5), Vec3::new(h + 1.0, height / 2.0, 0.5)),
        (Vec3::new(0.0, height / 2.0, -h - 0.5), Vec3::new(h + 1.0, height / 2.0, 0.5)),
    ]
}

/// Collider statici della scena `queries`: una griglia 3D sparsa.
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

/// Lato del cubo occupato dai collider statici.
pub fn static_extent(count: usize) -> f32 {
    (count as f32).cbrt().ceil() * 2.0
}

/// Una interrogazione della scena `queries`: origine e direzione.
#[derive(Clone, Copy)]
pub struct Probe {
    pub origin: Vec3,
    pub direction: Dir3,
}

/// Raggi che partono da una faccia del volume e lo attraversano.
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

/// Punti per le query di overlap, dentro il volume.
pub fn overlap_points(count: usize, extent: f32) -> Vec<Vec3> {
    let mut rng = Lcg(99);
    (0..count).map(|_| Vec3::new(rng.next(), rng.next(), rng.next()) * extent).collect()
}

/// Generatore pseudo-casuale minimo e deterministico.
pub struct Lcg(pub u64);

impl Lcg {
    /// Un numero in [0, 1).
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

/// Tempo speso nelle interrogazioni durante l'ultimo passo, e quante hanno colpito.
#[derive(Resource, Default)]
pub struct QueryStats {
    pub last: Duration,
    pub hits: usize,
}

/// Esegue i passi e stampa i risultati.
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

/// Tempo di CPU (utente + kernel) di tutto il processo.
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
