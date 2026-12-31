//! The [`Animator`] component and the systems that run it.
//!
//! Per frame, in `PostUpdate`:
//! 1. `drive_library`: loads and compiles the graphs (see `library.rs`);
//! 2. `bind_animators`: finds the model (the first `AnimationPlayer` among the
//!    entity's descendants) and its bones;
//! 3. `update_animators` (in parallel, one entity per task): parameters,
//!    transitions, weights, times, events and root motion;
//! 4. `apply_root_motion`: the character moves;
//! 5. `evaluate_poses` (in parallel, one entity per task): the clips that count are
//!    sampled, blended and corrected (IK, look-at, feet), and the pose goes to the
//!    bones;
//! 6. `emit_events`.
//!
//! All of it before transform propagation. Bevy's own
//! `animate_targets` has nothing to do on these models: their `AnimationPlayer`
//! has no graph.

use crate::compile::CompiledGraph;
#[cfg(feature = "physics")]
use crate::correct::Ground;
use crate::correct::Surroundings;
use crate::library::{AnimGraphLibrary, GraphRequests, GraphStatus};
use crate::graph::{self, ClipCursor, FrameOutput, ParamValues, ProgramState};
use crate::matching::{Steering, follow_wish};
use crate::pose::{Pose, PosePool};
use bevy::animation::{AnimationPlayer, AnimationTargetId};
use bevy::ecs::entity::{EntityMapper, MapEntities};
use bevy::ecs::system::SystemParam;
use bevy::mesh::morph::MorphWeights;
use bevy::prelude::*;
use oxide_protocol::animation::ParamValue;
use oxide_remote::editor::EditorState;
use smallvec::SmallVec;
use std::collections::VecDeque;
use bevy::utils::Parallel;
use std::sync::Arc;

/// An entity animated by a state machine (`.oxanim`). The model (a glTF scene
/// with an `AnimationPlayer`) can be the entity itself or a descendant.
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use oxide_animation::prelude::*;
/// fn drive(mut q: Query<&mut Animator>) {
///     for mut animator in &mut q {
///         animator.set_float("speed", 3.0);
///         animator.trigger("jump");
///         animator.set_point("look_at", Vec3::new(3.0, 0.0, 1.5));
///     }
/// }
/// ```
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
pub struct Animator {
    /// Path of the `.oxanim` in the Content (or of a glTF: its clips, one per
    /// state, to try them out).
    pub graph: String,
    /// Parameters set by the game. Those of the definition that are missing
    /// take their default value.
    #[entities]
    pub params: Vec<AnimParam>,
    /// Multiplies the time of all clips.
    pub speed: f32,
    pub paused: bool,
    pub root_motion: RootMotionMode,
}

impl Default for Animator {
    fn default() -> Self {
        Self { graph: String::new(), params: Vec::new(), speed: 1.0, paused: false, root_motion: RootMotionMode::Apply }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct AnimParam {
    pub name: String,
    pub value: AnimValue,
}

impl MapEntities for AnimParam {
    fn map_entities<M: EntityMapper>(&mut self, mapper: &mut M) {
        if let AnimValue::Entity(entity) = &mut self.value {
            *entity = mapper.get_mapped(*entity);
        }
    }
}

/// Value of a parameter. `Trigger`s are `Bool(true)` for one update.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub enum AnimValue {
    Float(f32),
    Bool(bool),
    /// For a `Target`: a point in the world.
    Point(Vec3),
    /// For a `Target`: an object to follow, with its rotation.
    Entity(Entity),
    /// For a `Target`: nothing, the nodes that use it let go.
    Nothing,
}

#[derive(Reflect, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootMotionMode {
    /// Clips with `root_motion: true` move the entity: the character
    /// controller if there is one (on the entity or an ancestor), otherwise the
    /// `Transform`.
    #[default]
    Apply,
    /// Everything stays in place; the displacement is read from [`AnimatorRuntime`].
    Ignore,
}

impl Animator {
    pub fn new(graph: impl Into<String>) -> Self {
        Self { graph: graph.into(), ..default() }
    }

    fn slot(&mut self, name: &str) -> &mut AnimValue {
        let index = match self.params.iter().position(|p| p.name == name) {
            Some(i) => i,
            None => {
                self.params.push(AnimParam { name: name.to_owned(), value: AnimValue::Float(0.0) });
                self.params.len() - 1
            }
        };
        &mut self.params[index].value
    }

    pub fn set_float(&mut self, name: &str, value: f32) {
        let slot = self.slot(name);
        if *slot != AnimValue::Float(value) {
            *slot = AnimValue::Float(value);
        }
    }

    pub fn set_bool(&mut self, name: &str, value: bool) {
        let slot = self.slot(name);
        if *slot != AnimValue::Bool(value) {
            *slot = AnimValue::Bool(value);
        }
    }

    /// Turns on a `Trigger` for the next update.
    pub fn trigger(&mut self, name: &str) {
        self.set_bool(name, true);
    }

    /// Where a `Target` is, in the world.
    pub fn set_point(&mut self, name: &str, point: Vec3) {
        self.set_value(name, AnimValue::Point(point));
    }

    /// The object a `Target` follows; `None`: the nodes that use it let go.
    pub fn set_entity(&mut self, name: &str, entity: Option<Entity>) {
        self.set_value(name, entity.map_or(AnimValue::Nothing, AnimValue::Entity));
    }

    fn set_value(&mut self, name: &str, value: AnimValue) {
        let slot = self.slot(name);
        if *slot != value {
            *slot = value;
        }
    }

    pub fn float(&self, name: &str) -> Option<f32> {
        self.params.iter().find(|p| p.name == name).and_then(|p| match p.value {
            AnimValue::Float(x) => Some(x),
            AnimValue::Bool(b) => Some(f32::from(u8::from(b))),
            _ => None,
        })
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        self.params.iter().find(|p| p.name == name).and_then(|p| match p.value {
            AnimValue::Float(x) => Some(x != 0.0),
            AnimValue::Bool(b) => Some(b),
            _ => None,
        })
    }
}

/// The internal state of an animated entity (not saved: it is rebuilt).
#[derive(Component, Default)]
pub struct AnimatorRuntime {
    pub key: String,
    pub compiled: Option<Arc<CompiledGraph>>,
    pub state: ProgramState,
    pub values: ParamValues,
    pub output: FrameOutput,
    /// The local pose of the last frame.
    pub pose: Pose,
    /// Entity with the `AnimationPlayer`.
    pub player: Option<Entity>,
    /// Entity of each bone of the model's skeleton (indices of `Skeleton`).
    pub bones: Vec<Option<Entity>>,
    /// Root motion of the last update, in the space of the model: movement on the
    /// ground (X and Y) and rotation around Z.
    pub root_delta: (Vec3, f32),
    /// The same movement for the clips that move the legs, whether or not they are given
    /// to the character: how it has to go for its feet to stay where they stand.
    went: Vec3,
    /// How much the clips with root motion weigh in the first layer (0–1).
    pub root_weight: f32,
    /// How much of it comes from motion matching: those clips also turn the character.
    root_matched: f32,
    /// Where the preview sends the character: metres per second ahead and to the right,
    /// degrees per second.
    pub steer: Option<[f32; 3]>,
    /// How fast it should go by now, there: see [`follow_wish`].
    steered: Vec2,
    /// Root motion speed in the world (m/s), after it is applied.
    pub root_velocity: Vec3,
    /// An inertial transition: the root motion of the old animation, and how it leaves.
    root_ease: Option<RootEase>,
    root_speed: RootSpeed,
    /// The character that the root motion was given to, until it is taken back.
    pub root_given: Option<Entity>,
    /// Events fired in the last update.
    pub fired: Vec<FiredEvent>,
    /// The latest events, for the editor.
    pub history: VecDeque<String>,
    pub error: Option<String>,
    /// Real time instead of game time (editor preview,
    /// which animates even with the simulation paused).
    pub real_time: bool,
    /// Preview: the character stays still even with root motion.
    pub in_place: bool,
    pub dt: f32,
}

impl AnimatorRuntime {
    /// Value of a curve of the clips in the last pose. `None` if nothing that plays has it.
    pub fn curve(&self, name: &str) -> Option<f32> {
        let index = self.compiled.as_ref()?.program.curve_index(name)?;
        self.pose.curves.get(index).copied().filter(|v| !v.is_nan())
    }

    /// Rotation and scale from the model to the world, by where the armature above the root
    /// bone is and where it is at rest.
    pub(crate) fn model_frame(&self, global: impl Fn(Entity) -> Option<GlobalTransform>) -> Option<(Quat, Vec3)> {
        let compiled = self.compiled.as_ref()?;
        let root = compiled.root_bone?;
        let (entity, own) = match compiled.skeleton.bones[root].parent.and_then(|parent| self.bones[parent]) {
            Some(parent) => (parent, compiled.skeleton.above_at_rest(root)),
            None => (self.player?, self.pose.bones.get(root).copied().unwrap_or_default()),
        };
        let (scale, rotation, _) = global(entity)?.to_scale_rotation_translation();
        Some((rotation * own.rotation.inverse(), scale / own.scale.abs().max(Vec3::splat(1e-6))))
    }
}

/// Movement and rotation per second of the root in an update.
#[derive(Clone, Copy, Debug, Default)]
struct RootSpeed {
    velocity: Vec3,
    yaw: f32,
    weight: f32,
    /// See [`AnimatorRuntime::went`].
    went: Vec3,
}

/// The speed of the character goes from the old animation to the new one in the
/// time of the inertial transition.
#[derive(Clone, Copy, Debug)]
struct RootEase {
    from: RootSpeed,
    elapsed: f32,
    duration: f32,
}

#[derive(Clone, Debug)]
pub struct FiredEvent {
    pub name: String,
    pub clip: String,
    /// The state machine it comes from.
    pub machine: Option<usize>,
    pub sound: String,
    pub weight: f32,
}

/// Message (and event on the entity) for every notify fired.
#[derive(Message, EntityEvent, Clone, Debug)]
pub struct AnimNotify {
    pub entity: Entity,
    pub name: String,
    pub clip: String,
    /// Sound from the Content requested by the event (empty if none).
    pub sound: String,
    /// Position of the character when it fired.
    pub position: Vec3,
}

const HISTORY: usize = 24;
/// The clips of motion matching turn the character as a person does; what is left keeps it
/// exactly where the game wants it.
#[cfg(feature = "physics")]
const MATCHED_TURNS: f32 = 0.8;

pub(crate) fn request_graphs(
    mut requests: ResMut<GraphRequests>,
    animators: Query<(&Animator, Option<&AnimatorRuntime>)>,
    library: Res<AnimGraphLibrary>,
) {
    for (animator, runtime) in &animators {
        if animator.graph.is_empty() {
            continue;
        }
        let bound = runtime.is_some_and(|r| r.key == animator.graph);
        if !bound || library.get(&animator.graph).is_none() {
            requests.0.push(animator.graph.clone());
        }
    }
}

/// Links entities to the ready graphs and to their models.
pub(crate) fn bind_animators(
    mut commands: Commands,
    library: Res<AnimGraphLibrary>,
    mut animators: Query<(Entity, &Animator, Option<&mut AnimatorRuntime>)>,
    children: Query<&Children>,
    players: Query<(), With<AnimationPlayer>>,
    targets: Query<&AnimationTargetId>,
) {
    for (entity, animator, runtime) in &mut animators {
        if animator.graph.is_empty() {
            continue;
        }
        let entry = library.get(&animator.graph);
        let compiled = entry.and_then(|e| e.compiled.clone());
        let error = entry.and_then(|e| match &e.status {
            GraphStatus::Failed(errors) => Some(errors.join("; ")),
            _ => None,
        });
        let Some(mut runtime) = runtime else {
            commands.entity(entity).insert(AnimatorRuntime { key: animator.graph.clone(), error, ..default() });
            continue;
        };
        if runtime.error != error {
            runtime.error = error;
        }
        let Some(compiled) = compiled else {
            continue;
        };
        let same = runtime.key == animator.graph && runtime.compiled.as_ref().is_some_and(|c| c.generation == compiled.generation);
        let player_alive = runtime.player.is_some_and(|p| players.get(p).is_ok());
        if same && player_alive {
            continue;
        }
        // The model: the first AnimationPlayer between the entity and its descendants.
        let player = std::iter::once(entity).chain(children.iter_descendants(entity)).find(|e| players.get(*e).is_ok());
        let Some(player) = player else {
            // The scene has not appeared yet.
            continue;
        };
        let mut bones = vec![None; compiled.skeleton.bones.len()];
        for e in std::iter::once(player).chain(children.iter_descendants(player)) {
            if let Ok(target) = targets.get(e)
                && let Some(i) = compiled.skeleton.by_target(target)
            {
                bones[i] = Some(e);
            }
        }
        // New state (new or reloaded graph); the game's parameters stay.
        let previous = (runtime.key == animator.graph).then(|| (runtime.state.clone(), runtime.compiled.clone()));
        runtime.state = ProgramState::new(&compiled.program);
        runtime.values = graph::default_params(&compiled.program);
        if let Some((old_state, Some(old))) = previous {
            resume(&compiled, &mut runtime, &old, &old_state);
        }
        runtime.key = animator.graph.clone();
        runtime.player = Some(player);
        runtime.bones = bones;
        runtime.compiled = Some(compiled);
    }
}

/// Hot reload: the state machines start again from the states with the same names.
fn resume(compiled: &CompiledGraph, runtime: &mut AnimatorRuntime, old: &CompiledGraph, old_state: &ProgramState) {
    let program = &compiled.program;
    let values = &runtime.values;
    runtime.state.graph.for_each_machine(&program.graph, &mut |machine, state| {
        let name = &program.machines[machine.id];
        let Some(id) = old.program.machines.iter().position(|n| n == name) else { return };
        let (Some(was), Some(now)) = (old.program.machine(id), old_state.graph.machine(&old.program.graph, id).and_then(|s| s.stack.last())) else { return };
        if let Some(index) = machine.states.iter().position(|s| s.name == was.states[now.state].name) {
            state.force(program, machine, index, values, 0.0);
        }
    });
}

/// The state machines of each entity, in parallel.
pub(crate) fn update_animators(
    time: Res<Time>,
    real: Res<Time<Real>>,
    editor: Option<Res<EditorState>>,
    mut animators: Query<(&mut Animator, &mut AnimatorRuntime)>,
) {
    let dt_game = time.delta_secs();
    let editing = dt_game == 0.0 && editor.is_some_and(|editor| !editor.playing);
    let dt_real = real.delta_secs();
    animators.par_iter_mut().for_each(|(mut animator, mut runtime)| {
        let runtime = &mut *runtime;
        let Some(compiled) = runtime.compiled.clone() else { return };
        if runtime.key != animator.graph {
            return;
        }
        let def = &compiled.program;
        // While the level is being edited, the parameters were left by a stopped
        // game (e.g. "not touching the ground"): show the initial pose.
        if editing && !runtime.real_time {
            runtime.state = ProgramState::new(def);
            runtime.values = graph::default_params(def);
            runtime.dt = 0.0;
            graph::update(def, &mut runtime.state, &mut runtime.values, 0.0, &mut runtime.output);
            (runtime.root_delta, runtime.went) = ((Vec3::ZERO, 0.0), Vec3::ZERO);
            runtime.root_weight = 0.0;
            runtime.fired.clear();
            return;
        }
        // Parameters from the component (by name).
        let mut triggered = false;
        for param in &animator.params {
            let Some(i) = def.param_index(&param.name) else { continue };
            runtime.values[i] = match (param.value, def.params[i].1) {
                // Where the targets are is read later, when everything has moved.
                (_, ParamValue::Target) | (AnimValue::Point(_) | AnimValue::Entity(_) | AnimValue::Nothing, _) => continue,
                (AnimValue::Bool(b), ParamValue::Trigger) => {
                    triggered |= b;
                    ParamValue::Bool(b)
                }
                (AnimValue::Float(x), ParamValue::Trigger) => ParamValue::Bool(x != 0.0),
                (AnimValue::Float(x), ParamValue::Float(_)) => ParamValue::Float(x),
                (AnimValue::Bool(b), ParamValue::Float(_)) => ParamValue::Float(f32::from(u8::from(b))),
                (AnimValue::Bool(b), ParamValue::Bool(_)) => ParamValue::Bool(b),
                (AnimValue::Float(x), ParamValue::Bool(_)) => ParamValue::Bool(x != 0.0),
            };
        }
        let dt = if animator.paused { 0.0 } else { (if runtime.real_time { dt_real } else { dt_game }) * animator.speed.max(0.0) };
        runtime.dt = dt;
        if let Some([ahead, right, turn]) = runtime.steer {
            let RootSpeed { velocity, yaw, weight, .. } = runtime.root_speed;
            let wanted = Vec2::new(ahead, right);
            // As a character of the game does. Clips that do not move it do not hold it back.
            let real = if weight > 0.0 { velocity.truncate() } else { runtime.steered };
            runtime.steered = follow_wish(runtime.steered, real, wanted, 0.2, dt);
            runtime.state.steering = Steering {
                velocity: runtime.steered,
                wanted_velocity: wanted,
                turning: yaw,
                wanted_turn: turn.to_radians() * 0.5,
                velocity_halflife: 0.2,
                turn_halflife: 0.15,
            };
        } else {
            runtime.steered = Vec2::ZERO;
        }
        graph::update(def, &mut runtime.state, &mut runtime.values, dt, &mut runtime.output);
        // Triggers last one update: they are also turned off in the component.
        if triggered {
            for param in animator.params.iter_mut() {
                if let Some(i) = def.param_index(&param.name)
                    && matches!(def.params[i].1, ParamValue::Trigger)
                {
                    param.value = AnimValue::Bool(false);
                }
            }
        }
        if dt <= 0.0 {
            (runtime.root_delta, runtime.went) = ((Vec3::ZERO, 0.0), Vec3::ZERO);
            runtime.root_weight = 0.0;
            runtime.fired.clear();
            return;
        }
        // Events: from the heaviest clip of each player (see `fires_events`), one
        // event per name and state machine.
        runtime.fired.clear();
        for contribution in &runtime.output.contributions {
            if !contribution.fires_events() {
                continue;
            }
            let clip = &def.clips[contribution.clip];
            for event in graph::crossed_events(clip, &contribution.cursor) {
                if runtime.fired.iter().any(|f| f.machine == contribution.machine && f.name == event.name) {
                    continue;
                }
                runtime.fired.push(FiredEvent {
                    name: event.name.clone(),
                    clip: clip.name.clone(),
                    machine: contribution.machine,
                    sound: event.sound.clone(),
                    weight: contribution.local,
                });
            }
        }
        // Root motion: the clips that move the root bone and ask for it.
        let mut delta = Vec3::ZERO;
        let mut yaw = 0.0;
        let mut weight = 0.0;
        let mut matched = 0.0;
        for c in runtime.output.contributions.iter().filter(|c| c.root > 0.0) {
            let clip = &compiled.clips[c.clip];
            let wants = def.clips[c.clip].root_motion || runtime.state.preview.is_some();
            let (Some(track), true) = (&clip.root, wants) else { continue };
            let (d, y) = track.delta(c.cursor.prev, c.cursor.time, c.cursor.wraps);
            delta += d * c.root;
            yaw += y * c.root;
            weight += c.root;
            matched += if c.matched { c.root } else { 0.0 };
        }
        runtime.root_matched = matched;
        // Where the legs go, for the feet that are held.
        let (mut went, mut legs) = (Vec3::ZERO, 0.0);
        let feet = def.standing.len();
        for c in runtime.output.contributions.iter().filter(|_| feet > 0) {
            let weight = c.feet[..feet].iter().sum::<f32>();
            legs += weight;
            if let Some(track) = compiled.clips[c.clip].root.as_ref().filter(|_| weight > 0.0) {
                went += track.delta(c.cursor.prev, c.cursor.time, c.cursor.wraps).0 * weight;
            }
        }
        went /= f32::max(legs, 1e-4);
        let mut weight = weight.min(1.0);
        if let Some(duration) = runtime.output.root_cut {
            runtime.root_ease = Some(RootEase { from: runtime.root_speed, elapsed: 0.0, duration });
        }
        if let Some(ease) = &mut runtime.root_ease {
            ease.elapsed += dt;
            let k = (ease.elapsed / ease.duration).min(1.0);
            let k = k * k * (3.0 - 2.0 * k);
            delta = (ease.from.velocity * dt).lerp(delta, k);
            went = (ease.from.went * dt).lerp(went, k);
            yaw = ease.from.yaw * dt * (1.0 - k) + yaw * k;
            weight = ease.from.weight * (1.0 - k) + weight * k;
            if k >= 1.0 {
                runtime.root_ease = None;
            }
        }
        runtime.root_speed = RootSpeed { velocity: delta / dt, yaw: yaw / dt, weight, went: went / dt };
        (runtime.root_delta, runtime.went) = ((delta, yaw), went);
        runtime.root_weight = weight;
    });
}

/// The transform in the world of an entity, from the `Transform`s of this frame up to
/// `top` and the `GlobalTransform` of the last one above it.
fn world_of(entity: Entity, top: Entity, transforms: &Query<&mut Transform>, parents: &Query<&ChildOf>, globals: &Query<&GlobalTransform>) -> Transform {
    let mut out = Transform::IDENTITY;
    let mut cursor = Some(entity);
    let mut above = false;
    while let Some(e) = cursor {
        if above {
            return globals.get(e).map(GlobalTransform::compute_transform).unwrap_or_default().mul_transform(out);
        }
        out = transforms.get(e).copied().unwrap_or_default().mul_transform(out);
        above = e == top;
        cursor = parents.get(e).ok().map(ChildOf::parent);
    }
    out
}

/// What the nodes of the graph see of the world.
#[derive(SystemParam)]
pub(crate) struct WorldAround<'w, 's> {
    parents: Query<'w, 's, &'static ChildOf>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    #[cfg(feature = "physics")]
    characters: Query<'w, 's, (&'static oxide_physics::CharacterState, Option<&'static oxide_physics::StandingOn>)>,
    #[cfg(feature = "physics")]
    physics: oxide_physics::PhysicsQuery<'w, 's>,
}

impl WorldAround<'_, '_> {
    /// The entity and what is above it.
    fn line(&self, entity: Entity) -> Vec<Entity> {
        let mut out = vec![entity];
        while let Some(parent) = out.last().and_then(|e| self.parents.get(*e).ok()) {
            out.push(parent.parent());
        }
        out
    }

    /// Evaluates the pose with what the character has around.
    fn evaluate(&self, entity: Entity, animator: &Animator, runtime: &mut AnimatorRuntime, transforms: &Query<&mut Transform>, pool: &mut PosePool) {
        let Some(compiled) = &runtime.compiled else { return };
        let program = &compiled.program;
        if !program.needs_surroundings() {
            return graph::evaluate(program, &mut runtime.state, &Surroundings::NOTHING, runtime.dt, pool, &mut runtime.pose);
        }
        let line = self.line(entity);
        let world = |e: Entity| world_of(e, entity, transforms, &self.parents, &self.globals);
        // The space of the first bone.
        let model = match runtime.player.filter(|p| *p != entity).and_then(|p| self.parents.get(p).ok()) {
            Some(parent) => world(parent.parent()),
            None => line.get(1).and_then(|p| self.globals.get(*p).ok()).map(GlobalTransform::compute_transform).unwrap_or_default(),
        };
        let targets: SmallVec<[Option<Transform>; 8]> = program
            .params
            .iter()
            .map(|(name, _)| match animator.params.iter().find(|p| p.name == *name)?.value {
                AnimValue::Point(point) => Some(Transform::from_translation(point)),
                AnimValue::Entity(e) => self.globals.get(e).ok().map(GlobalTransform::compute_transform),
                _ => None,
            })
            .collect();
        let going = model.rotation * (runtime.went * model.scale);
        #[cfg(feature = "physics")]
        {
            let character = line.iter().find_map(|e| self.characters.get(*e).ok());
            let airborne = character.is_some_and(|(state, _)| !state.grounded);
            let carried = character.and_then(|(_, floor)| floor).map_or(Vec3::ZERO, |floor| floor.taken);
            let filter = oxide_physics::QueryFilter::excluding(line).without_sensors();
            let ground = |origin: Vec3, reach: f32, layers: Option<u32>| {
                let filter = oxide_physics::QueryFilter { layers, ..filter.clone() };
                let hit = self.physics.raycast(origin, Dir3::NEG_Z, reach, &filter)?;
                // Started inside a collider: the ground is higher than the ray.
                (hit.distance > 0.0).then_some(Ground { height: hit.point.z, normal: hit.normal })
            };
            let around = Surroundings { model, body: world(entity), airborne, carried, going, targets: &targets, ground: &ground };
            graph::evaluate(program, &mut runtime.state, &around, runtime.dt, pool, &mut runtime.pose);
        }
        #[cfg(not(feature = "physics"))]
        {
            let around = Surroundings { model, body: world(entity), going, targets: &targets, ..Surroundings::NOTHING };
            graph::evaluate(program, &mut runtime.state, &around, runtime.dt, pool, &mut runtime.pose);
        }
    }
}

/// Makes the pose of each entity and writes it on its bones, in parallel.
pub(crate) fn evaluate_poses(
    mut animators: Query<(Entity, &Animator, &mut AnimatorRuntime)>,
    transforms: Query<&mut Transform>,
    morphs: Query<&mut MorphWeights>,
    around: WorldAround,
    pools: Local<Parallel<PosePool>>,
) {
    animators.par_iter_mut().for_each(|(entity, animator, mut runtime)| {
        let runtime = &mut *runtime;
        if runtime.key != animator.graph {
            return;
        }
        around.evaluate(entity, animator, runtime, &transforms, &mut pools.borrow_local_mut());
        let Some(compiled) = &runtime.compiled else { return };
        for ((bone, pose), _) in runtime.bones.iter().zip(&runtime.pose.bones).zip(&compiled.animated).filter(|(_, animated)| **animated) {
            // SAFETY: each bone belongs to a single skeleton and each skeleton to a
            // single animated entity: the parallel tasks write disjoint `Transform`s.
            if let Some(mut transform) = bone.and_then(|b| unsafe { transforms.get_unchecked(b).ok() }) {
                transform.set_if_neq(*pose);
            }
        }
        for &(bone, at, count) in &compiled.morphs.meshes {
            // SAFETY: as above, the mesh is a node of this skeleton only.
            if let Some(mut weights) = runtime.bones[bone].and_then(|b| unsafe { morphs.get_unchecked(b).ok() }) {
                let wanted = &runtime.pose.morphs[at..at + count];
                if weights.weights().iter().zip(wanted).any(|(a, b)| a != b) {
                    weights.weights_mut().iter_mut().zip(wanted).for_each(|(a, b)| *a = *b);
                }
            }
        }
    });
}

/// Root motion moves the entity: speed of the character controller (mixed
/// with the one wanted by the game according to the weight of the clips) or `Transform`.
#[allow(clippy::type_complexity)]
pub(crate) fn apply_root_motion(
    mut animators: Query<(Entity, &Animator, &mut AnimatorRuntime)>,
    globals: Query<&GlobalTransform>,
    mut transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    copies: Query<(), With<oxide_net::Copied>>,
    #[cfg(feature = "physics")] mut inputs: Query<&mut oxide_physics::CharacterInput>,
) {
    for (entity, animator, mut runtime) in &mut animators {
        runtime.root_velocity = Vec3::ZERO;
        #[cfg(feature = "physics")]
        if let Some(mut input) = runtime.root_given.take().and_then(|given| inputs.get_mut(given).ok()) {
            input.root_motion = default();
        }
        if animator.root_motion == RootMotionMode::Ignore || runtime.in_place || runtime.root_weight <= 0.0 || runtime.dt <= 0.0 {
            continue;
        }
        let Some((rotation, scale)) = runtime.model_frame(|e| globals.get(e).ok().copied()) else { continue };
        let (delta, yaw) = runtime.root_delta;
        let world = rotation * (delta * scale);
        let world = world.with_z(0.0);
        let velocity = world / runtime.dt;
        runtime.root_velocity = velocity;
        // The entity that moves: the first character controller from here upwards.
        #[cfg(feature = "physics")]
        {
            let mut cursor = Some(entity);
            let mut moved = false;
            while let Some(e) = cursor {
                if let Ok(mut input) = inputs.get_mut(e) {
                    // Mixed at the step with what the character wants by then. It turns at
                    // the step too: what is drawn is between two of them, and is put back.
                    input.root_motion = oxide_physics::RootMotion {
                        velocity,
                        weight: runtime.root_weight,
                        turning: yaw / runtime.dt,
                        turns: runtime.root_matched.min(1.0) * MATCHED_TURNS,
                    };
                    runtime.root_given = Some(e);
                    moved = true;
                    break;
                }
                cursor = parents.get(e).ok().map(ChildOf::parent);
            }
            if moved {
                continue;
            }
        }
        let _ = &parents;
        // In somebody else's match it goes where the server takes it, with the same clip.
        if copies.contains(entity) {
            continue;
        }
        if let Ok(mut t) = transforms.get_mut(entity) {
            t.translation += world;
            if yaw != 0.0 {
                t.rotate_z(yaw);
            }
        }
    }
}

/// Messages and events for the notifies fired.
pub(crate) fn emit_events(
    mut commands: Commands,
    mut animators: Query<(Entity, &mut AnimatorRuntime, Option<&GlobalTransform>)>,
    mut messages: MessageWriter<AnimNotify>,
) {
    for (entity, mut runtime, global) in &mut animators {
        if runtime.fired.is_empty() {
            continue;
        }
        let position = global.map(GlobalTransform::translation).unwrap_or_default();
        let fired = std::mem::take(&mut runtime.fired);
        for event in &fired {
            let notify = AnimNotify { entity, name: event.name.clone(), clip: event.clip.clone(), sound: event.sound.clone(), position };
            messages.write(notify.clone());
            commands.trigger(notify);
            if runtime.history.len() >= HISTORY {
                runtime.history.pop_front();
            }
            runtime.history.push_back(format!("{} ({})", event.name, event.clip));
        }
        runtime.fired = fired;
        runtime.fired.clear();
    }
}

/// Preview of a single clip (overrides the state machine). `None` goes back
/// to the state machine.
pub fn preview_clip(runtime: &mut AnimatorRuntime, clip: Option<&str>) -> bool {
    let Some(compiled) = runtime.compiled.clone() else { return false };
    match clip {
        None => {
            runtime.state.preview = None;
            true
        }
        Some(name) => match compiled.clip_index(name) {
            Some(index) => {
                runtime.state.preview = Some((index, ClipCursor::default()));
                true
            }
            None => false,
        },
    }
}
