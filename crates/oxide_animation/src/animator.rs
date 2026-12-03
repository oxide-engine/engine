//! Il componente [`Animator`] e i sistemi che lo fanno girare.
//!
//! Per frame, in `PostUpdate`, prima dell'`AnimationSystems` di Bevy:
//! 1. `drive_library`: carica e compila i grafi (vedi `library.rs`);
//! 2. `bind_animators`: trova l'`AnimationPlayer` del modello (nei discendenti
//!    dell'entità), gli dà il grafo, collega le ossa;
//! 3. `update_animators` (in parallelo, un'entità per task): parametri,
//!    transizioni, blend space, tempi, eventi e root motion;
//! 4. `drive_players` (in parallelo): pesi e tempi negli `AnimationPlayer`.
//!
//! Poi Bevy campiona le clip e scrive le ossa (in parallelo per osso). Dopo,
//! prima della propagazione dei transform: root motion tolto dalla posa e
//! applicato all'entità, IK e look-at, eventi.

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

/// Un'entità animata da una macchina a stati (`.oxanim`). Il modello (scena
/// glTF con `AnimationPlayer`) può essere l'entità stessa o un discendente.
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
    /// Percorso del `.oxanim` nel Content (o di un glTF: le sue clip una per
    /// stato, per provarle).
    pub graph: String,
    /// Parametri impostati dal gioco. Quelli della definizione che mancano
    /// valgono il loro default.
    pub params: Vec<AnimParam>,
    /// Moltiplica il tempo di tutte le clip.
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

/// Valore di un parametro. I `Trigger` sono `Bool(true)` per un aggiornamento.
#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
pub enum AnimValue {
    Float(f32),
    Bool(bool),
}

#[derive(Reflect, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootMotionMode {
    /// Le clip con `root_motion: true` muovono l'entità: il character
    /// controller se c'è (nell'entità o in un antenato), altrimenti il
    /// `Transform`.
    #[default]
    Apply,
    /// Tutto resta sul posto; lo spostamento si legge da [`AnimatorRuntime`].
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

    /// Accende un `Trigger` per il prossimo aggiornamento.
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

/// Lo stato interno di un'entità animata (non salvato: si ricostruisce).
#[derive(Component, Default)]
pub struct AnimatorRuntime {
    pub key: String,
    pub compiled: Option<Arc<CompiledGraph>>,
    pub machine: MachineState,
    pub values: ParamValues,
    pub output: FrameOutput,
    /// Entità con l'`AnimationPlayer`.
    pub player: Option<Entity>,
    /// Entità di ogni osso dello scheletro del modello (indici di `Skeleton`).
    pub bones: Vec<Option<Entity>>,
    /// Root motion dell'ultimo aggiornamento, nello spazio del genitore
    /// dell'osso radice: spostamento orizzontale e rotazione intorno a Y.
    pub root_delta: (Vec3, f32),
    /// Quanto le clip con root motion pesano nel primo layer (0–1).
    pub root_weight: f32,
    /// Velocità del root motion nel mondo (m/s), dopo l'applicazione.
    pub root_velocity: Vec3,
    /// Eventi scattati nell'ultimo aggiornamento.
    pub fired: Vec<FiredEvent>,
    /// Gli ultimi eventi, per l'editor.
    pub history: VecDeque<String>,
    pub error: Option<String>,
    /// Il tempo reale invece di quello del gioco (anteprima dell'editor,
    /// che anima anche con la simulazione in pausa).
    pub real_time: bool,
    /// Anteprima: il personaggio resta fermo anche con root motion.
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

/// Messaggio (e evento sull'entità) per ogni notify scattato.
#[derive(Message, EntityEvent, Clone, Debug)]
pub struct AnimNotify {
    pub entity: Entity,
    pub name: String,
    pub clip: String,
    /// Suono del Content chiesto dall'evento (vuoto se nessuno).
    pub sound: String,
    /// Posizione del personaggio quando è scattato.
    pub position: Vec3,
}

/// Sull'entità con l'`AnimationPlayer`: chi la guida.
#[derive(Component, Clone, Copy, Debug)]
pub struct DrivenBy(pub Entity);

/// Sull'osso radice: la sua posa di riposo, per togliere il root motion.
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

/// Collega le entità ai grafi pronti e ai loro modelli.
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
        // Il modello: il primo AnimationPlayer fra l'entità e i discendenti.
        let player = std::iter::once(entity).chain(children.iter_descendants(entity)).find(|e| players.get(*e).is_ok());
        let Some(player) = player else {
            // La scena non è ancora comparsa.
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
        // Stato nuovo (grafo nuovo o ricaricato); i parametri del gioco restano.
        let previous = (runtime.key == animator.graph).then(|| (runtime.machine.clone(), runtime.compiled.clone()));
        runtime.machine = MachineState::new(&compiled.machine);
        if let Some((old_machine, Some(old))) = previous {
            // Ricarica a caldo: si riparte dagli stati con lo stesso nome.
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

/// La macchina a stati di ogni entità, in parallelo.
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
        // Mentre si modifica il livello i parametri li ha lasciati un gioco
        // fermo (es. "non tocca terra"): si mostra la posa iniziale.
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
        // Parametri dal componente (per nome).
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
        // I trigger valgono un aggiornamento: si spengono anche nel componente.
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
        // Eventi: dalla clip dominante di ogni stato (vedi `fires_events`), un
        // evento per nome e layer.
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
        // Root motion: le clip del primo layer che lo chiedono.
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

/// Pesi e tempi negli `AnimationPlayer`, in parallelo. Tutte le clip sono in
/// pausa per Bevy: il tempo lo tiene la macchina a stati.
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

/// Toglie dalla posa dell'osso radice lo spostamento orizzontale e la
/// rotazione intorno a Y (vanno all'entità, o si buttano). In parallelo.
pub(crate) fn strip_root_motion(mut bones: Query<(&mut Transform, &RootMotionBone)>, runtimes: Query<&AnimatorRuntime>) {
    bones.par_iter_mut().for_each(|(mut transform, bone)| {
        if runtimes.get(bone.animator).is_err() {
            return;
        }
        let t = transform.translation;
        let stripped = Vec3::new(bone.rest.translation.x, t.y, bone.rest.translation.z);
        let rotation = crate::curves::strip_yaw(transform.rotation, bone.rest.rotation);
        if transform.translation != stripped || transform.rotation != rotation {
            transform.translation = stripped;
            transform.rotation = rotation;
        }
    });
}

/// Il root motion muove l'entità: velocità del character controller (mista
/// con quella voluta dal gioco secondo il peso delle clip) o `Transform`.
#[allow(clippy::type_complexity)]
pub(crate) fn apply_root_motion(
    mut animators: Query<(Entity, &Animator, &mut AnimatorRuntime)>,
    globals: Query<&GlobalTransform>,
    mut transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    #[cfg(feature = "physics")] mut inputs: Query<&mut oxide_physics::CharacterInput>,
) {
    for (entity, animator, mut runtime) in &mut animators {
        runtime.root_velocity = Vec3::ZERO;
        let Some(compiled) = runtime.compiled.clone() else { continue };
        let Some(root) = compiled.root_bone else { continue };
        if animator.root_motion == RootMotionMode::Ignore || runtime.in_place || runtime.root_weight <= 0.0 || runtime.dt <= 0.0 {
            continue;
        }
        // Dallo spazio del genitore dell'osso radice (l'armatura) al mondo.
        let parent = compiled.skeleton.bones[root].parent.and_then(|p| runtime.bones[p]).or(runtime.player);
        let Some(frame) = parent.and_then(|p| globals.get(p).ok()) else { continue };
        let (scale, rotation, _) = frame.to_scale_rotation_translation();
        let (delta, yaw) = runtime.root_delta;
        let world = rotation * (delta * scale);
        let world = Vec3::new(world.x, 0.0, world.z);
        let velocity = world / runtime.dt;
        runtime.root_velocity = velocity;
        // L'entità che si muove: il primo character controller da qui in su.
        #[cfg(feature = "physics")]
        {
            let mut cursor = Some(entity);
            let mut moved = false;
            while let Some(e) = cursor {
                if let Ok(mut input) = inputs.get_mut(e) {
                    let w = runtime.root_weight;
                    let wanted = Vec3::new(input.velocity.x, 0.0, input.velocity.z);
                    let mixed = wanted * (1.0 - w) + velocity;
                    input.velocity = Vec3::new(mixed.x, input.velocity.y, mixed.z);
                    if yaw != 0.0
                        && let Ok(mut t) = transforms.get_mut(e)
                    {
                        t.rotate_y(yaw);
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
        if let Ok(mut t) = transforms.get_mut(entity) {
            t.translation += world;
            if yaw != 0.0 {
                t.rotate_y(yaw);
            }
        }
    }
}

/// Messaggi ed eventi per i notify scattati.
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

/// Anteprima di una sola clip (scavalca la macchina a stati). `None` torna
/// alla macchina a stati.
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
