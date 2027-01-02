//! Oxide's physics.
//!
//! Underneath is [Rapier](https://rapier.rs) through `bevy_rapier3d` (chosen
//! with the numbers of `docs/physics.md`), but the game only uses the types of this
//! crate:
//!
//! - components: [`RigidBody`], [`Collider`], [`PhysicsMaterial`], [`Mass`],
//!   [`Damping`], [`Sensor`], [`CollisionLayers`], [`Velocity`];
//! - forces and impulses: [`Forces`];
//! - a body put somewhere else, at rest: [`PlaceBody`];
//! - sensor messages: [`TriggerEntered`], [`TriggerExited`];
//! - the collision of imported models: [`ModelCollider`], [`NoCollision`];
//! - queries: the `SystemParam` [`PhysicsQuery`];
//! - where the world that stands still changed: [`StillChanged`];
//! - kinematic character controller: [`CharacterController`];
//! - global settings: the [`PhysicsSettings`] resource.
//!
//! The simulation runs at a fixed step in `FixedUpdate` (fixed-step
//! gameplay must be put `.before(PhysicsSystems)`) and moving bodies are
//! interpolated between two steps. It uses virtual time: with the simulation
//! paused (the editor pauses it at startup) physics is still.

pub mod character;
pub mod components;
pub mod forces;
pub mod heightfield;
pub mod model;
pub mod place;
pub mod query;
pub mod replay;
pub mod still;
mod volumes;
#[cfg(test)]
mod tests;

use bevy::ecs::entity::EntityHashSet;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_rapier3d::prelude as rp;
use bevy_rapier3d::rapier;
use bevy_transform_interpolation::prelude::TransformInterpolationPlugin;
use bevy_transform_interpolation::{RotationEasingState, ScaleEasingState, TranslationEasingState};
use bevy::remote::BrpResult;
use bevy::tasks::available_parallelism;
use oxide_axes::DOWN;
use oxide_protocol::{PhysicsDebugDraw, methods};
use oxide_remote::{OxideRemotePlugin, internal_error, parse_params};
use serde_json::Value;
use std::sync::Arc;

pub use character::{CharacterController, CharacterInput, CharacterPresentationSystems, CharacterState, CharacterSystems, RootMotion, StandingOn};
pub use components::{
    Collider, CollisionLayers, Damping, Held, Mass, PhysicsMaterial, RigidBody, Sensor, TriggerEntered, TriggerExited,
    Velocity,
};
pub use forces::{Forces, follow_moved_bodies};
pub use heightfield::{ColliderOf, Heightfield, HeightfieldCollider};
pub use model::{ModelCollider, ModelCollision, ModelShape, NoCollision};
pub use place::{PlaceBody, place_body};
pub use query::{PhysicsQuery, QueryFilter, RayHit, ShapeHit};
pub use replay::{CharacterHistory, CharacterNow};
pub use still::{StillBodies, StillChanged};

/// Prefixes of the type paths of the engine's internal types. They must not be saved
/// in scenes nor preserved by hot-restart: they are rebuilt from our
/// components.
pub const ENGINE_TYPE_PREFIXES: &[&str] = &["bevy_rapier3d::", "rapier3d::", "parry3d::", "bevy_transform_interpolation::"];

/// The game uses physics through this plugin (`OxidePlugins` adds it
/// by itself when the `physics` feature of `oxide_runtime` is active).
#[derive(Default)]
pub struct OxidePhysicsPlugin;

/// Global settings of the simulation, editable from the inspector.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct PhysicsSettings {
    /// Acceleration of gravity (m/s²): downwards is -Z.
    pub gravity: Vec3,
    /// Solver iterations (sub-steps) for every fixed step: the more there are,
    /// the more stable the stacks and the more it costs.
    pub solver_iterations: u32,
    /// Draws colliders and contacts (also with `oxide.physics.debug_draw`).
    pub debug_draw: bool,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self { gravity: DOWN * 9.81, solver_iterations: 4, debug_draw: false }
    }
}

/// The physics step in `FixedUpdate`: synchronization, simulation and
/// writing of results. Game systems that move bodies at a fixed step
/// go before it, those that read the results after.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhysicsSystems;

/// What the simulation waits for: until all of it has arrived bodies and characters stay
/// where they are, as in a paused game.
///
/// A terrain comes from its file in its own time. Whoever stood on it was already
/// falling, was under it when it arrived and fell for ever.
#[derive(Resource, Default, Debug)]
pub struct PhysicsWaits {
    entities: EntityHashSet,
    models: usize,
}

impl PhysicsWaits {
    /// Nothing moves until [`PhysicsWaits::arrived`] is called for the same entity.
    pub fn wait_for(&mut self, entity: Entity) {
        self.entities.insert(entity);
    }

    pub fn arrived(&mut self, entity: Entity) {
        self.entities.remove(&entity);
    }

    /// Forgets the entities that `keep` refuses (those no longer in the level).
    pub fn retain(&mut self, keep: impl Fn(Entity) -> bool) {
        self.entities.retain(|&entity| keep(entity));
    }

    /// How many models of the level still have to get their collision: apart
    /// from the entities, which whoever waits for them prunes.
    pub fn models_missing(&mut self, count: usize) {
        self.models = count;
    }

    pub fn is_waiting(&self) -> bool {
        self.models > 0 || !self.entities.is_empty()
    }
}

/// Run condition: nothing is missing, bodies may move.
pub(crate) fn everything_arrived(waits: Res<PhysicsWaits>) -> bool {
    !waits.is_waiting()
}

impl Plugin for OxidePhysicsPlugin {
    fn build(&self, app: &mut App) {
        configure_rayon();
        // Colliders from meshes read the `Mesh` assets; in apps without
        // rendering (tests, server) they are created here.
        if !app.is_plugin_added::<AssetPlugin>() {
            app.add_plugins(AssetPlugin::default());
        }
        if !app.world().contains_resource::<Assets<Mesh>>() {
            app.init_asset::<Mesh>();
        }
        app.add_plugins(rp::RapierPhysicsPlugin::<rp::NoUserData>::default().in_fixed_schedule())
            .add_plugins(TransformInterpolationPlugin::default())
            .insert_resource(rp::TimestepMode::Fixed { dt: 1.0 / 64.0, substeps: 1 })
            .configure_sets(
                FixedUpdate,
                (rp::PhysicsSet::SyncBackend, rp::PhysicsSet::StepSimulation, rp::PhysicsSet::Writeback)
                    .in_set(PhysicsSystems),
            )
            .init_resource::<PhysicsWaits>()
            .configure_sets(FixedUpdate, PhysicsSystems.run_if(everything_arrived))
            // Rapier propagates the transforms at every fixed step but does not
            // mark the trees that changed: Bevy skips those that are not marked.
            // With several steps in a frame, a body with children went back to
            // where the first step had found it.
            .add_systems(
                FixedUpdate,
                bevy::transform::systems::mark_dirty_trees
                    .in_set(rp::PhysicsSet::SyncBackend)
                    .before(rp::RapierTransformPropagateSet),
            )
            .init_resource::<SteppedSinceShown>()
            .add_systems(FixedUpdate, (|mut stepped: ResMut<SteppedSinceShown>| stepped.0 = true).in_set(rp::PhysicsSet::StepSimulation))
            .register_type::<PhysicsSettings>()
            .init_resource::<PhysicsSettings>()
            .add_plugins((components::plugin, character::plugin, forces::plugin, volumes::plugin, replay::plugin, still::plugin))
            .add_systems(FixedUpdate, still::find_changes.after(PhysicsSystems).run_if(everything_arrived))
            .add_systems(PreUpdate, apply_settings)
            // While the game is stopped (the editor between two Plays) or waits,
            // colliders still reach Rapier and the queries see them.
            .add_systems(
                PostUpdate,
                (
                    bevy::transform::systems::mark_dirty_trees,
                    rp::RapierPhysicsPlugin::<rp::NoUserData>::get_systems(rp::PhysicsSet::SyncBackend),
                    show_to_queries,
                    still::find_changes,
                )
                    .chain()
                    .run_if(nothing_moves)
                    .before(bevy::transform::TransformSystems::Propagate),
            )
            // Teleports: see `reset_easing_on_teleport`.
            .add_systems(RunFixedMainLoop, reset_easing_on_teleport.in_set(RunFixedMainLoopSystems::BeforeFixedMainLoop))
            .add_systems(FixedFirst, follow_fixed_timestep);
        // Debug drawing needs the gizmos, which are missing in apps without
        // rendering (tests, server).
        if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
            app.add_plugins(rp::RapierDebugRenderPlugin { enabled: false, ..default() })
                .add_systems(PostUpdate, apply_debug_draw);
        }
    }
}

/// Rapier's parallel solver uses rayon's global pool. With SMT the
/// second thread of each core does not help, quite the opposite: on the 5950X 16 threads
/// take 6.5 ms per step, 32 take 7.4 burning twice the CPU (see
/// `docs/physics.md`). So one thread per physical core is used, estimated as
/// half the logical processors from 8 units up. `RAYON_NUM_THREADS`
/// remains the way to choose it by hand.
///
/// Not in a browser: there rayon goes on with the only thread there is, but not after somebody
/// asked it for more.
fn configure_rayon() {
    if cfg!(target_arch = "wasm32") || std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }
    let logical = available_parallelism();
    let threads = if logical >= 8 { logical / 2 } else { logical };
    // Fails only if the pool already exists (a second `App` in the same process).
    let _ = rayon::ThreadPoolBuilder::new().num_threads(threads).build_global();
}

/// An interpolated body moved by the game in `Update` (new game,
/// respawn, loading) must stay where the game put it. The interpolation
/// library notices only after the fixed step, and meanwhile
/// `FixedFirst` puts back the end-of-interpolation position: the teleport
/// would be lost. Here, before the step, the interpolation is reset for bodies
/// far from the segment they were travelling. Small moves of a dynamic body (for
/// example only the rotation written by gameplay) do not count: the simulation
/// moves it. A kinematic body is moved by the game alone, so any place that is not
/// the one the interpolation showed is where the game wants it, however near.
fn reset_easing_on_teleport(
    mut bodies: Query<(
        &Transform,
        Option<&RigidBody>,
        &mut TranslationEasingState,
        Option<&mut RotationEasingState>,
        Option<&mut ScaleEasingState>,
    )>,
    time: Res<Time<Fixed>>,
) {
    // The fixed step has not taken this frame's time yet: it is the fraction
    // the interpolation used for what is on screen.
    let shown = time.overstep_fraction();
    for (transform, body, mut easing, rotation, scale) in &mut bodies {
        if body == Some(&RigidBody::Kinematic) {
            if let Some(mut rotation) = rotation
                && let (Some(start), Some(end)) = (rotation.start, rotation.end)
                && transform.rotation != start.slerp(end, shown)
            {
                (rotation.start, rotation.end) = (None, None);
            }
            if let Some(mut scale) = scale
                && let (Some(start), Some(end)) = (scale.start, scale.end)
                && transform.scale != start.lerp(end, shown)
            {
                (scale.start, scale.end) = (None, None);
            }
            if let (Some(start), Some(end)) = (easing.start, easing.end)
                && transform.translation != start.lerp(end, shown)
            {
                (easing.start, easing.end) = (None, None);
            }
            continue;
        }
        let (Some(start), Some(end)) = (easing.start, easing.end) else { continue };
        let segment = end - start;
        let t = if segment.length_squared() > 0.0 {
            ((transform.translation - start).dot(segment) / segment.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if transform.translation.distance(start + segment * t) > character::TELEPORT_DISTANCE {
            easing.start = None;
            easing.end = None;
        }
    }
}

fn nothing_moves(time: Res<Time<Virtual>>, waits: Res<PhysicsWaits>) -> bool {
    time.is_paused() || waits.is_waiting()
}

/// The simulation has taken a step since [`show_to_queries`] last ran.
#[derive(Resource, Default)]
struct SteppedSinceShown(bool);

/// Where the queries last saw a collider, and with which shape.
struct SeenAt {
    place: rapier::math::Pose,
    shape: rapier::geometry::SharedShape,
}

impl SeenAt {
    fn same_as(&self, other: &Self) -> bool {
        self.place == other.place && Arc::ptr_eq(&self.shape.0, &other.shape.0)
    }
}

/// While time is paused the fixed step does not run, so new colliders would
/// never reach the queries and every ray would miss them: the editor could not
/// measure a river bed, the shore or anything else in a level opened between two
/// Plays. Here what was added or moved goes to the tree of the queries, and
/// nothing else: no step runs, and Rapier finds the changes when time runs again.
///
/// (Rapier's collision-only step does not fit. It uses the changes up without
/// telling the islands: a body asleep that was put somewhere else called itself
/// awake but was never moved again, and bodies that no longer touched stayed
/// tied together.)
fn show_to_queries(
    mut contexts: Query<(Entity, &mut rp::RapierContextSimulation, &mut rp::RapierContextColliders, &mut rp::RapierRigidBodySet)>,
    mut seen: Local<HashMap<(Entity, rapier::geometry::ColliderHandle), SeenAt>>,
    mut stepped: ResMut<SteppedSinceShown>,
) {
    // The steps moved the colliders in the tree by themselves.
    if std::mem::take(&mut stepped.0) {
        seen.clear();
    }
    for (context, mut simulation, mut colliders, mut set) in &mut contexts {
        // A kinematic body gets to its place in a step: it is put there.
        let moved: Vec<_> = set
            .bodies
            .iter()
            .filter(|(_, body)| body.is_kinematic() && body.position() != body.next_position())
            .map(|(handle, body)| (handle, *body.next_position()))
            .collect();
        for (handle, pose) in moved {
            if let Some(body) = set.bodies.get_mut(handle) {
                body.set_position(pose, true);
            }
        }
        set.propagate_modified_body_positions_to_colliders(&mut colliders);
        let parameters = simulation.integration_parameters;
        for (handle, collider) in colliders.colliders.iter() {
            let now = SeenAt { place: *collider.position(), shape: collider.shared_shape().clone() };
            if !collider.is_enabled() || seen.get(&(context, handle)).is_some_and(|before| before.same_as(&now)) {
                continue;
            }
            simulation.broad_phase.set_aabb(&parameters, handle, collider.compute_broad_phase_aabb(&parameters, &set.bodies));
            seen.insert((context, handle), now);
        }
        seen.retain(|(of, handle), _| *of != context || colliders.colliders.contains(*handle));
    }
}

/// The level was put back as it was before Play: the next one starts from rest.
///
/// The bodies inside Rapier outlive a Play. Their speed is not in the level
/// (a [`Velocity`] component is, and it is given back to them at the first step),
/// and what they rested on may be edited before the next Play: they start awake
/// and still. Whatever was drawn between two steps is forgotten too, or the first
/// step would take it for the place of the body.
pub fn play_stopped(world: &mut World) {
    let mut sets = world.query::<&mut rp::RapierRigidBodySet>();
    for mut set in sets.iter_mut(world) {
        let handles: Vec<_> = set.bodies.iter().filter(|(_, body)| !body.is_fixed()).map(|(handle, _)| handle).collect();
        for handle in handles {
            if let Some(body) = set.bodies.get_mut(handle) {
                body.set_linvel(Vec3::ZERO, true);
                body.set_angvel(Vec3::ZERO, true);
                body.wake_up(true);
            }
        }
    }
    let mut easings = world.query::<(
        Option<&mut TranslationEasingState>,
        Option<&mut RotationEasingState>,
        Option<&mut ScaleEasingState>,
    )>();
    for (translation, rotation, scale) in easings.iter_mut(world) {
        if let Some(mut easing) = translation {
            *easing = default();
        }
        if let Some(mut easing) = rotation {
            *easing = default();
        }
        if let Some(mut easing) = scale {
            *easing = default();
        }
    }
}

/// Rapier takes a step as long as Bevy's fixed step, even if the game changes it.
fn follow_fixed_timestep(fixed: Res<Time<Fixed>>, mut mode: ResMut<rp::TimestepMode>) {
    let dt = fixed.timestep().as_secs_f32();
    if !matches!(*mode, rp::TimestepMode::Fixed { dt: current, .. } if current == dt) {
        *mode = rp::TimestepMode::Fixed { dt, substeps: 1 };
    }
}

fn apply_settings(
    settings: Res<PhysicsSettings>,
    mut configs: Query<&mut rp::RapierConfiguration>,
    mut contexts: Query<&mut rp::RapierContextSimulation>,
    mut applied: Local<bool>,
) {
    // Rapier's context is born in `PreStartup`: it is applied as soon as it is there.
    if *applied && !settings.is_changed() {
        return;
    }
    let mut any = false;
    for mut config in &mut configs {
        config.gravity = settings.gravity;
        any = true;
    }
    for mut context in &mut contexts {
        context.integration_parameters.num_solver_iterations = settings.solver_iterations.max(1) as usize;
    }
    *applied = any;
}

fn apply_debug_draw(settings: Res<PhysicsSettings>, mut debug: ResMut<rp::DebugRenderContext>) {
    if debug.enabled != settings.debug_draw {
        debug.enabled = settings.debug_draw;
    }
}

/// Adds the BRP methods of physics (`oxide.physics.*`).
pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin.with_method(methods::PHYSICS_DEBUG_DRAW, debug_draw_method)
}

/// `oxide.physics.debug_draw`: `{"enabled": bool}` sets it, without
/// parameters it toggles it. Replies with the current state.
fn debug_draw_method(In(params): In<Option<Value>>, settings: Option<ResMut<PhysicsSettings>>) -> BrpResult {
    let mut settings = settings.ok_or_else(|| internal_error("physics is not enabled in this game"))?;
    let enabled = match params {
        Some(Value::Null) | None => !settings.debug_draw,
        params => parse_params::<PhysicsDebugDraw>(params)?.enabled,
    };
    settings.debug_draw = enabled;
    serde_json::to_value(PhysicsDebugDraw { enabled }).map_err(|err| internal_error(err.to_string()))
}

/// How the threads of the machine are shared out.
///
/// The compute pool, which runs the systems and splits their queries, has a few threads and
/// not one per core: Bevy cuts the work in as many pieces as there are threads, and in a level
/// of thousands of objects with a different set of components each a frame was thousands of
/// tasks of a microsecond, that woke up twenty threads to do nothing. On a 5950X the same scene
/// goes from 9.1 ms per frame with 26 threads to 8.4 with 6. The main thread and the one of the
/// renderer work too, and Rapier has its own (see `docs/physics.md`).
pub fn task_pool_options() -> bevy::app::TaskPoolOptions {
    let mut options = bevy::app::TaskPoolOptions::default();
    options.io.max_threads = 2;
    options.async_compute.max_threads = 2;
    options.compute.max_threads = (available_parallelism() / 4).clamp(4, 6);
    // With fewer than 8 cores Bevy's split stays.
    if available_parallelism() < 8 {
        return bevy::app::TaskPoolOptions::default();
    }
    options
}
