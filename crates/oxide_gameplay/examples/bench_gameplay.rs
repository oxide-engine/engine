//! Gameplay framework measurements (see docs/gameplay-framework.md):
//!
//! - navmesh generation of a large level with N threads;
//! - pathfinding, serial and parallel;
//! - per-frame cost of input with many actions.
//!
//! ```powershell
//! cargo run --release -p oxide_gameplay --example bench_gameplay -- 16
//! ```

use std::time::Instant;

use bevy::input::ButtonInput;
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice, TaskPoolBuilder};
use oxide_gameplay::input::{ActionDef, ActionKind, ActionState, InjectedInput, InputMap, InputSource, RawInput, evaluate};
use oxide_gameplay::nav::build::{NavGeometry, NavShape, build};
use oxide_gameplay::nav::NavMeshSettings;

/// Simple, repeatable pseudo-random generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % 1_000_000) as f32 / 1_000_000.0
    }
}

fn level(size: f32, boxes: usize) -> NavGeometry {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut shapes = vec![NavShape::Box {
        center: Vec3::new(0.0, 0.0, -0.1),
        rotation: Quat::IDENTITY,
        half: Vec3::new(size / 2.0, size / 2.0, 0.1),
    }];
    for i in 0..boxes {
        let at = Vec2::new(rng.next() - 0.5, rng.next() - 0.5) * (size - 4.0);
        let half = Vec3::new(0.3 + rng.next() * 1.5, 0.3 + rng.next() * 1.5, 0.1 + rng.next() * 1.5);
        let rotation = Quat::from_rotation_z(rng.next() * std::f32::consts::TAU);
        shapes.push(if i % 10 == 0 {
            NavShape::Cylinder { center: at.extend(half.z), rotation: Quat::IDENTITY, half_height: half.z, radius: half.x }
        } else {
            NavShape::Box { center: at.extend(half.z), rotation, half }
        });
    }
    NavGeometry { shapes }
}

fn main() {
    let threads: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(4);
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(threads).build());
    let pool = ComputeTaskPool::get();
    println!("compute pool threads: {}", pool.thread_num());

    for (size, boxes) in [(20.0, 20), (100.0, 400), (200.0, 1500), (1000.0, 37_500)] {
        let geometry = level(size, boxes);
        let settings = NavMeshSettings::default();
        // The largest takes long enough by itself.
        let runs = if size > 500.0 { 1 } else { 3 };
        if runs > 1 {
            let _ = build(&geometry, &settings); // warm-up
        }
        let started = Instant::now();
        let mut mesh = build(&geometry, &settings);
        for _ in 1..runs {
            mesh = build(&geometry, &settings);
        }
        let build_ms = started.elapsed().as_secs_f64() * 1000.0 / runs as f64;

        // Paths between random points.
        let mut rng = Rng(42);
        let queries: Vec<(Vec3, Vec3)> = (0..1000)
            .map(|_| {
                let a = Vec3::new(rng.next() - 0.5, rng.next() - 0.5, 0.0) * (size - 4.0);
                let b = Vec3::new(rng.next() - 0.5, rng.next() - 0.5, 0.0) * (size - 4.0);
                (a, b)
            })
            .collect();
        let started = Instant::now();
        let paths: Vec<Vec<Vec3>> = queries.iter().filter_map(|(a, b)| mesh.find_path(*a, *b)).collect();
        let serial_us = started.elapsed().as_secs_f64() * 1e6 / queries.len() as f64;
        let found = paths.len();
        let metres = paths.iter().flat_map(|path| path.windows(2)).map(|step| step[0].distance(step[1])).sum::<f32>() / found.max(1) as f32;
        let started = Instant::now();
        let found_par: usize = queries
            .par_chunk_map(pool, 16, |_, chunk| chunk.iter().filter(|(a, b)| mesh.find_path(*a, *b).is_some()).count())
            .into_iter()
            .sum();
        let parallel_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(found, found_par);
        println!(
            "level {size}×{size} m, {boxes} obstacles: {} squares, {} walkable surfaces, {} regions, \
             build {build_ms:.1} ms; 1000 paths: {found} found, {metres:.2} m on average, \
             {serial_us:.0} µs each in series, {parallel_ms:.1} ms all in parallel",
            mesh.count(),
            mesh.walkable_nodes(),
            mesh.region_count(),
        );
    }

    // Input: 200 actions, 3 bindings each, two contexts.
    let mut map = InputMap::default();
    map.add_context("gameplay", 0, true).add_context("menu", 10, true);
    for i in 0..200 {
        let context = if i % 2 == 0 { "gameplay" } else { "menu" };
        map.add_action(
            ActionDef::new(format!("action{i}"), if i % 3 == 0 { ActionKind::Axis2D } else { ActionKind::Button }, context)
                .bind(KeyCode::KeyA)
                .bind(InputSource::WASD)
                .bind(GamepadButton::South),
        );
    }
    let mut keys = ButtonInput::<KeyCode>::default();
    keys.press(KeyCode::KeyW);
    let raw = RawInput { keys: Some(&keys), mouse: None, motion: Vec2::ZERO, wheel: Vec2::ZERO, gamepads: Vec::new() };
    let mut state = ActionState::default();
    let injected = InjectedInput::default();
    evaluate(&map, &raw, &injected, &mut state, 0.016);
    let frames = 10_000;
    let started = Instant::now();
    for _ in 0..frames {
        evaluate(&map, &raw, &injected, &mut state, 0.016);
    }
    println!("input: 200 actions × 3 bindings, {:.1} µs per frame", started.elapsed().as_secs_f64() * 1e6 / frames as f64);
}
