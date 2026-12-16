//! Benchmark of Avian, the discarded candidate: kept to repeat the comparison.
//! See `bench_common` for the scenes and the arguments.
//!
//! ```text
//! cargo run --release -p oxide_physics --features bench-avian --example bench_avian -- --scene pile --threads 4
//! ```

#[path = "bench_common/mod.rs"]
mod common;

use avian3d::prelude::*;
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use common::*;
use std::time::Instant;

fn main() {
    let args = Args::parse();
    let mut app = headless_app(args.threads);
    // Without interpolation: here only the step counts.
    app.add_plugins(PhysicsPlugins::default().build().disable::<PhysicsInterpolationPlugin>());
    app.insert_resource(Gravity(oxide_axes::DOWN * 9.81));
    if let Some(substeps) = args.substeps {
        app.insert_resource(SubstepCount(substeps));
    }
    let world = app.world_mut();
    match args.scene {
        SceneKind::Pile => {
            for (center, half) in pile_walls(args.bodies) {
                world.spawn((RigidBody::Static, Collider::cuboid(half.x * 2.0, half.y * 2.0, half.z * 2.0), Transform::from_translation(center)));
            }
            for body in pile_bodies(args.bodies) {
                let collider = if body.is_box {
                    Collider::cuboid(body.size * 2.0, body.size * 2.0, body.size * 2.0)
                } else {
                    Collider::sphere(body.size)
                };
                world.spawn((RigidBody::Dynamic, collider, Transform::from_translation(body.position)));
            }
        }
        SceneKind::Queries => {
            for body in static_colliders(args.bodies) {
                let collider = if body.is_box {
                    Collider::cuboid(body.size * 2.0, body.size * 2.0, body.size * 2.0)
                } else {
                    Collider::sphere(body.size)
                };
                world.spawn((RigidBody::Static, collider, Transform::from_translation(body.position)));
            }
            let extent = static_extent(args.bodies);
            app.insert_resource(Workload {
                rays: probes(args.rays, extent, 1),
                casts: probes(args.shape_casts, extent, 2),
                overlaps: overlap_points(args.overlaps, extent),
                extent,
            });
            app.add_systems(FixedUpdate, run_queries);
        }
    }
    let extra = format!("substeps {}", args.substeps.unwrap_or(SubstepCount::default().0));
    run("avian", &args, app, &extra);
}

#[derive(Resource)]
struct Workload {
    rays: Vec<Probe>,
    casts: Vec<Probe>,
    overlaps: Vec<Vec3>,
    extent: f32,
}

/// The queries, split into blocks on the threads of the `ComputeTaskPool`.
fn run_queries(spatial: SpatialQuery, workload: Res<Workload>, mut stats: ResMut<QueryStats>) {
    let start = Instant::now();
    let pool = ComputeTaskPool::get();
    let filter = SpatialQueryFilter::default();
    let max = workload.extent * 2.0;
    let rays: usize = workload
        .rays
        .par_chunk_map(pool, 256, |_, chunk| {
            chunk
                .iter()
                .filter(|p| spatial.cast_ray(p.origin, p.direction, max, true, &filter).is_some())
                .count()
        })
        .into_iter()
        .sum();
    let ball = Collider::sphere(0.25);
    let config = ShapeCastConfig::from_max_distance(max);
    let casts: usize = workload
        .casts
        .par_chunk_map(pool, 64, |_, chunk| {
            chunk
                .iter()
                .filter(|p| spatial.cast_shape(&ball, p.origin, Quat::IDENTITY, p.direction, &config, &filter).is_some())
                .count()
        })
        .into_iter()
        .sum();
    let probe = Collider::cuboid(1.5, 1.5, 1.5);
    let overlaps: usize = workload
        .overlaps
        .par_chunk_map(pool, 64, |_, chunk| {
            chunk
                .iter()
                .map(|p| spatial.shape_intersections(&probe, *p, Quat::IDENTITY, &filter).len())
                .sum::<usize>()
        })
        .into_iter()
        .sum();
    stats.last = start.elapsed();
    stats.hits = rays + casts + overlaps;
}
