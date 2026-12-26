//! The [`Animator`] component and the systems that run it.
//!
//! Per frame, in `PostUpdate`, before Bevy's `AnimationSystems`:
//! 1. `drive_library`: loads and compiles the graphs (see `library.rs`);
//! 2. `bind_animators`: finds the model's `AnimationPlayer` (among the
//!    entity's descendants), gives it the graph, links the bones;
//! 3. `update_animators` (in parallel, one entity per task): parameters,
//!    transitions, blend spaces, times, events and root motion;
//! 4. `drive_players` (in parallel): weights and times in the `AnimationPlayer`s.
//!
//! Then Bevy samples the clips and writes the bones (in parallel per bone).
//! After that, before transform propagation: root motion is removed from the
//! pose and applied to the entity, then IK, look-at and events.

use crate::compile::CompiledGraph;
use crate::library::{AnimGraphLibrary, GraphRequests, GraphStatus};
use crate::machine::{self, ClipCursor, FrameOutput, MachineState, ParamValues};
use bevy::animation::graph::{AnimationGraphHandle, AnimationNodeIndex};
use bevy::animation::{AnimationPlayer, AnimationTargetId};
use bevy::prelude::*;
use oxide_protocol::animation::ParamValue;
use oxide_remote::editor::EditorState;
use std::collections::VecDeque;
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

/// Value of a parameter. `Trigger`s are `Bool(true)` for one update.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub enum AnimValue {
    Float(f32),
    Bool(bool),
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

    pub fn float(&self, name: &str) -> Option<f32> {
        self.params.iter().find(|p| p.name == name).and_then(|p| match p.value {
            AnimValue::Float(x) => Some(x),
            AnimValue::Bool(b) => Some(f32::from(u8::from(b))),
        })
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        self.params.iter().find(|p| p.name == name).map(|p| match p.value {
            AnimValue::Float(x) => x != 0.0,
            AnimValue::Bool(b) => b,
        })
    }
}

/// The internal state of an animated entity (not saved: it is rebuilt).
#[derive(Component, Default)]
pub struct AnimatorRuntime {
    pub key: String,
    pub compiled: Option<Arc<CompiledGraph>>,
    pub machine: MachineState,
    pub values: ParamValues,
    pub output: FrameOutput,
    /// Entity with the `AnimationPlayer`.
    pub player: Option<Entity>,
    /// Entity of each bone of the model's skeleton (indices of `Skeleton`).
    pub bones: Vec<Option<Entity>>,
    /// Root motion of the last update, in the space of the parent of the root
    /// bone: movement on the ground (X and Y) and rotation around Z.
    pub root_delta: (Vec3, f32),
    /// How much the clips with root motion weigh in the first layer (0–1).
    pub root_weight: f32,
    /// Root motion speed in the world (m/s), after it is applied.
    pub root_velocity: Vec3,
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

#[derive(Clone, Debug)]
pub struct FiredEvent {
    pub name: String,
    pub clip: String,
    pub layer: usize,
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

/// On the entity with the `AnimationPlayer`: who drives it.
#[derive(Component, Clone, Copy, Debug)]
pub struct DrivenBy(pub Entity);

/// On the root bone: its rest pose, to remove the root motion.
#[derive(Component, Clone, Copy, Debug)]
pub struct RootMotionBone {
    pub animator: Entity,
    pub rest: Transform,
}

const HISTORY: usize = 24;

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
    targets: Query<(&AnimationTargetId, &Transform)>,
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
        let mut root_bone = None;
        for e in std::iter::once(player).chain(children.iter_descendants(player)) {
            if let Ok((target, transform)) = targets.get(e)
                && let Some(i) = compiled.skeleton.by_target(target)
            {
                bones[i] = Some(e);
                if Some(i) == compiled.root_bone {
                    root_bone = Some((e, *transform));
                }
            }
        }
        commands.entity(player).insert((AnimationGraphHandle(compiled.graph.clone()), DrivenBy(entity), AnimationPlayer::default()));
        if let Some((bone, _)) = root_bone {
            let rest = compiled.root_bone.map(|r| compiled.skeleton.bones[r].rest).unwrap_or_default();
            commands.entity(bone).insert(RootMotionBone { animator: entity, rest });
        }
        // New state (new or reloaded graph); the game's parameters stay.
        let previous = (runtime.key == animator.graph).then(|| (runtime.machine.clone(), runtime.compiled.clone()));
        runtime.machine = MachineState::new(&compiled.machine);
        if let Some((old_machine, Some(old))) = previous {
            // Hot reload: restart from the states with the same name.
            for (li, layer) in compiled.machine.layers.iter().enumerate() {
                let Some(old_layer) = old.machine.layers.iter().position(|l| l.name == layer.name) else { continue };
                let Some(current) = old_machine.current(old_layer) else { continue };
                let name = &old.machine.layers[old_layer].states[current.state].name;
                if let Some(state) = layer.states.iter().position(|s| &s.name == name) {
                    runtime.machine.force_state(&compiled.machine, li, state, 0.0);
                }
            }
        }
        runtime.values = machine::default_params(&compiled.machine);
        runtime.key = animator.graph.clone();
        runtime.player = Some(player);
        runtime.bones = bones;
        runtime.compiled = Some(compiled);
    }
}

/// The state machine of each entity, in parallel.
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
        let def = &compiled.machine;
        // While the level is being edited, the parameters were left by a stopped
        // game (e.g. "not touching the ground"): show the initial pose.
        if editing && !runtime.real_time {
            runtime.machine = MachineState::new(def);
            runtime.values = machine::default_params(def);
            runtime.dt = 0.0;
            machine::update(def, &mut runtime.machine, &mut runtime.values, 0.0, &mut runtime.output);
            runtime.root_delta = (Vec3::ZERO, 0.0);
            runtime.root_weight = 0.0;
            runtime.fired.clear();
            return;
        }
        // Parameters from the component (by name).
        let mut triggered = false;
        for param in &animator.params {
            let Some(i) = def.param_index(&param.name) else { continue };
            let is_trigger = matches!(def.params[i].1, ParamValue::Trigger);
            runtime.values[i] = match (param.value, def.params[i].1) {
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
            let _ = is_trigger;
        }
        let dt = if animator.paused { 0.0 } else { (if runtime.real_time { dt_real } else { dt_game }) * animator.speed.max(0.0) };
        runtime.dt = dt;
        machine::update(def, &mut runtime.machine, &mut runtime.values, dt, &mut runtime.output);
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
            runtime.root_delta = (Vec3::ZERO, 0.0);
            runtime.root_weight = 0.0;
            runtime.fired.clear();
            return;
        }
        // Events: from the dominant clip of each state (see `fires_events`), one
        // event per name and layer.
        runtime.fired.clear();
        for contribution in &runtime.output.contributions {
            if !contribution.fires_events() {
                continue;
            }
            let clip = &def.clips[contribution.clip];
            for event in machine::crossed_events(clip, &contribution.cursor) {
                if runtime.fired.iter().any(|f| f.layer == contribution.layer && f.name == event.name) {
                    continue;
                }
                runtime.fired.push(FiredEvent {
                    name: event.name.clone(),
                    clip: clip.name.clone(),
                    layer: contribution.layer,
                    sound: event.sound.clone(),
                    weight: contribution.layer_weight,
                });
            }
        }
        // Root motion: the clips of the first layer that ask for it.
        let mut delta = Vec3::ZERO;
        let mut yaw = 0.0;
        let mut weight = 0.0;
        for c in runtime.output.contributions.iter().filter(|c| c.layer == 0) {
            let clip = &compiled.clips[c.clip];
            let wants = def.clips[c.clip].root_motion || runtime.machine.preview.is_some();
            let (Some(track), true) = (&clip.root, wants) else { continue };
            let (d, y) = track.delta(c.cursor.prev, c.cursor.time, c.cursor.wraps);
            delta += d * c.layer_weight;
            yaw += y * c.layer_weight;
            weight += c.layer_weight;
        }
        runtime.root_delta = (delta, yaw);
        runtime.root_weight = weight.min(1.0);
    });
}

/// Weights and times in the `AnimationPlayer`s, in parallel. All clips are
/// paused for Bevy: the state machine keeps the time.
pub(crate) fn drive_players(mut players: Query<(&mut AnimationPlayer, &DrivenBy)>, runtimes: Query<&AnimatorRuntime>) {
    players.par_iter_mut().for_each(|(mut player, driven)| {
        let Ok(runtime) = runtimes.get(driven.0) else { return };
        if runtime.compiled.is_none() {
            return;
        }
        for (index, &(weight, time)) in runtime.output.nodes.iter().enumerate() {
            let node = AnimationNodeIndex::new(index);
            if weight > 0.0 {
                let active = player.play(node);
                active.set_weight(weight).seek_to(time).pause();
            } else if let Some(active) = player.animation_mut(node)
                && active.weight() != 0.0
            {
                active.set_weight(0.0);
            }
        }
    });
}

/// Removes from the pose of the root bone the movement on the ground and the
/// rotation around Z (they go to the entity, or nowhere). In parallel.
pub(crate) fn strip_root_motion(mut bones: Query<(&mut Transform, &RootMotionBone)>, runtimes: Query<&AnimatorRuntime>) {
    bones.par_iter_mut().for_each(|(mut transform, bone)| {
        if runtimes.get(bone.animator).is_err() {
            return;
        }
        let t = transform.translation;
        let stripped = bone.rest.translation.with_z(t.z);
        let rotation = crate::curves::strip_yaw(transform.rotation, bone.rest.rotation);
        if transform.translation != stripped || transform.rotation != rotation {
            transform.translation = stripped;
            transform.rotation = rotation;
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
        let Some(compiled) = runtime.compiled.clone() else { continue };
        let Some(root) = compiled.root_bone else { continue };
        if animator.root_motion == RootMotionMode::Ignore || runtime.in_place || runtime.root_weight <= 0.0 || runtime.dt <= 0.0 {
            continue;
        }
        // From the space of the root bone's parent (the armature) to the world.
        let parent = compiled.skeleton.bones[root].parent.and_then(|p| runtime.bones[p]).or(runtime.player);
        let Some(frame) = parent.and_then(|p| globals.get(p).ok()) else { continue };
        let (scale, rotation, _) = frame.to_scale_rotation_translation();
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
                    // Mixed at the step with what the character wants by then.
                    input.root_motion = oxide_physics::RootMotion { velocity, weight: runtime.root_weight };
                    runtime.root_given = Some(e);
                    if yaw != 0.0
                        && let Ok(mut t) = transforms.get_mut(e)
                    {
                        t.rotate_z(yaw);
                    }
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
            runtime.machine.preview = None;
            true
        }
        Some(name) => match compiled.clip_index(name) {
            Some(index) => {
                runtime.machine.preview = Some((index, ClipCursor::default()));
                true
            }
            None => false,
        },
    }
}
