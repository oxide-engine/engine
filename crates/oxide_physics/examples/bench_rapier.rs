//! Benchmark di Rapier (bevy_rapier3d), il motore usato da oxide_physics.
//! Vedi `bench_common` per le scene e gli argomenti.
//!
//! ```text
//! cargo run --release -p oxide_physics --example bench_rapier -- --scene pile --threads 4
//! ```

#[path = "bench_common/mod.rs"]
mod common;

use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use bevy_rapier3d::prelude::*;
use common::*;
use std::time::Instant;

fn main() {
    let args = Args::parse();
    let mut app = headless_app(args.threads);
    app.add_plugins(RapierPhysicsPlugin::<NoUserData>::default().in_fixed_schedule())
        .insert_resource(TimestepMode::Fixed { dt: DT, substeps: 1 });
    // The context of the physics is born in `PreStartup`.
    app.add_systems(Startup, |mut configurations: Query<&mut RapierConfiguration>| {
        for mut configuration in &mut configurations {
            configuration.gravity = oxide_axes::DOWN * 9.81;
        }
    });
    let world = app.world_mut();
    match args.scene {
        SceneKind::Pile => {
            for (center, half) in pile_walls(args.bodies) {
                world.spawn((RigidBody::Fixed, Collider::cuboid(half.x, half.y, half.z), Transform::from_translation(center)));
            }
            for body in pile_bodies(args.bodies) {
                let collider = if body.is_box {
                    Collider::cuboid(body.size, body.size, body.size)
                } else {
                    Collider::ball(body.size)
                };
                world.spawn((RigidBody::Dynamic, collider, Transform::from_translation(body.position)));
            }
        }
        SceneKind::Queries => {
            for body in static_colliders(args.bodies) {
                let collider = if body.is_box {
                    Collider::cuboid(body.size, body.size, body.size)
                } else {
                    Collider::ball(body.size)
                };
                world.spawn((RigidBody::Fixed, collider, Transform::from_translation(body.position)));
            }
            let extent = static_extent(args.bodies);
            app.insert_resource(Workload {
                rays: probes(args.rays, extent, 1),
                casts: probes(args.shape_casts, extent, 2),
                overlaps: overlap_points(args.overlaps, extent),
                extent,
            });
            // Dopo il passo, come per Avian le interrogazioni vedono lo stato aggiornato.
            app.add_systems(FixedUpdate, run_queries.after(PhysicsSet::Writeback));
        }
    }
    let iterations = app
        .world_mut()
        .query::<&RapierContextSimulation>()
        .iter(app.world())
        .next()
        .map(|s| s.integration_parameters.num_solver_iterations)
        .unwrap_or(4);
    run("rapier", &args, app, &format!("solver iterations {iterations}"));
}

#[derive(Resource)]
struct Workload {
    rays: Vec<Probe>,
    casts: Vec<Probe>,
    overlaps: Vec<Vec3>,
    extent: f32,
}

fn run_queries(context: ReadRapierContext, workload: Res<Workload>, mut stats: ResMut<QueryStats>) {
    let Ok(context) = context.single() else {
        return;
    };
    let start = Instant::now();
    let pool = ComputeTaskPool::get();
    let max = workload.extent * 2.0;
    let rays: usize = workload
        .rays
        .par_chunk_map(pool, 256, |_, chunk| {
            chunk
                .iter()
                .filter(|p| context.cast_ray(p.origin, *p.direction, max, true, QueryFilter::default()).is_some())
                .count()
        })
        .into_iter()
        .sum();
    let ball = Collider::ball(0.25);
    let options = ShapeCastOptions::with_max_time_of_impact(max);
    let casts: usize = workload
        .casts
        .par_chunk_map(pool, 64, |_, chunk| {
            chunk
                .iter()
                .filter(|p| {
                    context
                        .cast_shape(p.origin, Quat::IDENTITY, *p.direction, &ball, options, QueryFilter::default())
                        .is_some()
                })
                .count()
        })
        .into_iter()
        .sum();
    let probe = Collider::cuboid(0.75, 0.75, 0.75);
    let overlaps: usize = workload
        .overlaps
        .par_chunk_map(pool, 64, |_, chunk| {
            chunk
                .iter()
                .map(|p| {
                    let mut n = 0;
                    context.intersect_shape(*p, Quat::IDENTITY, &probe, QueryFilter::default(), |_, _| {
                        n += 1;
                        true
                    });
                    n
                })
                .sum::<usize>()
        })
        .into_iter()
        .sum();
    stats.last = start.elapsed();
    stats.hits = rays + casts + overlaps;
}
