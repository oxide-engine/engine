//! The graph of a character while it runs, without Bevy's ECS: nodes that make
//! poses, state machines among them.
//!
//! A frame has three steps:
//!
//! 1. **prepare**, from the output towards the clips: transitions fire, fades
//!    advance, and every node learns how much it counts in the final pose;
//! 2. **advance**: the clips move in time. Those of the same group share one phase,
//!    which goes at the average of their speeds, so their steps land together
//!    wherever in the graph they are;
//! 3. **evaluate**, from the clips towards the output: only the nodes that count
//!    are sampled, blended and corrected. It is a step apart because root motion moves the
//!    character in between.
//!
//! **Fades of a state machine.** The active states are a stack, the last one is the
//! current one. When a transition starts, the weights of that moment go down
//! together as `base × (1 − α)` and the new state rises as `α`: a transition that
//! interrupts another starts from the pose on screen. An `Inertial` transition
//! drops the old states at once and leaves the rest to [`Inertializer`].

use crate::blend::{BlendSpace2D, Weights, weights_1d};
use crate::clip::ClipData;
use crate::correct::{FootIkRt, FootIkState, LookAtRt, LookAtState, Surroundings, TwoBoneIkRt, TwoBoneIkState};
use crate::inertia::Inertializer;
use crate::pose::{Pose, PosePool};
use crate::skeleton::Skeleton;
use bevy::math::Vec2;
use bevy::prelude::Transform;
use oxide_protocol::animation::{ParamValue, Test, TransitionBlend};
use smallvec::SmallVec;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// What does not change while it runs

#[derive(Clone, Debug)]
pub struct ClipRt {
    pub name: String,
    pub duration: f32,
    pub looping: bool,
    pub speed: f32,
    pub root_motion: bool,
    pub events: Vec<EventRt>,
    pub data: ClipData,
}

#[derive(Clone, Debug)]
pub struct EventRt {
    pub time: f32,
    pub name: String,
    pub sound: String,
}

#[derive(Clone, Debug)]
pub enum MotionRt {
    Clip(usize),
    Blend1D { param: usize, positions: Vec<f32>, clips: Vec<usize> },
    Blend2D { x: usize, y: usize, space: BlendSpace2D, clips: Vec<usize> },
}

impl MotionRt {
    pub fn clips(&self) -> &[usize] {
        match self {
            Self::Clip(c) => std::slice::from_ref(c),
            Self::Blend1D { clips, .. } | Self::Blend2D { clips, .. } => clips,
        }
    }
}

/// Plays a clip, or the clips of a blend space with one phase.
#[derive(Clone, Debug)]
pub struct PlayerRt {
    pub motion: MotionRt,
    pub speed: f32,
    pub speed_param: Option<usize>,
    /// Group of synchronization.
    pub group: Option<usize>,
    /// Gives the difference from these poses (one per clip), for an additive node.
    pub difference: Option<Vec<Arc<[Transform]>>>,
}

/// Where a weight comes from, besides its constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeightBy {
    Nothing,
    Param(usize),
    /// Value of a curve at the last frame.
    Curve(usize),
}

#[derive(Clone, Debug)]
pub struct WeightRt {
    pub value: f32,
    pub by: WeightBy,
    /// Seconds to go from 0 to 1.
    pub fade: f32,
}

/// How much of each bone a layer takes.
#[derive(Clone, Debug)]
pub struct MaskRt {
    pub bones: Arc<[f32]>,
    /// The value on the root motion bone.
    pub root: f32,
}

#[derive(Clone, Debug)]
pub enum NodeRt {
    /// The pose of the model at rest (or no difference).
    Rest { difference: bool },
    Player(PlayerRt),
    Machine(MachineRt),
    /// `pose` over `base`, on the bones of the mask.
    Blend { base: usize, pose: usize, weight: WeightRt, mask: Option<MaskRt> },
    /// The difference `pose` on top of `base`.
    Additive { base: usize, pose: usize, weight: WeightRt, mask: Option<MaskRt> },
    /// Absorbs the jumps of `pose` in so many seconds.
    Inertia { pose: usize, duration: f32 },
    /// The pose of a node of the main graph.
    Saved(usize),
    TwoBoneIk { pose: usize, weight: WeightRt, ik: TwoBoneIkRt },
    LookAt { pose: usize, weight: WeightRt, look: LookAtRt },
    FootIk { pose: usize, weight: WeightRt, feet: FootIkRt },
}

#[derive(Clone, Debug)]
pub struct StateRt {
    pub name: String,
    pub graph: GraphRt,
    /// Of all that is in the graph.
    pub speed: f32,
    pub speed_param: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct TransitionRt {
    pub from: Option<usize>,
    pub to: usize,
    pub conditions: Vec<(usize, Test)>,
    pub exit_time: Option<f32>,
    pub duration: f32,
    pub blend: TransitionBlend,
}

#[derive(Clone, Debug)]
pub struct MachineRt {
    /// Place in [`Program::machines`].
    pub id: usize,
    pub default_state: usize,
    pub states: Vec<StateRt>,
    pub transitions: Vec<TransitionRt>,
}

/// Nodes in order: the inputs of a node come before it.
#[derive(Clone, Debug, Default)]
pub struct GraphRt {
    pub nodes: Vec<NodeRt>,
    pub output: usize,
    /// Nodes that more than one other takes: evaluated once and kept.
    pub shared: Vec<usize>,
    /// Names of the nodes, for the editor.
    pub names: Vec<String>,
}

impl GraphRt {
    /// A graph of one node.
    pub fn single(node: NodeRt, name: &str) -> Self {
        Self { nodes: vec![node], names: vec![name.to_owned()], ..Default::default() }
    }

    fn players<'a>(&'a self, out: &mut Vec<&'a PlayerRt>) {
        for node in &self.nodes {
            match node {
                NodeRt::Player(player) => out.push(player),
                NodeRt::Machine(machine) => machine.states.iter().for_each(|s| s.graph.players(out)),
                _ => {}
            }
        }
    }
}

/// All a character needs to run its graph; shared by those that use the same one.
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub params: Vec<(String, ParamValue)>,
    pub curves: Vec<String>,
    pub groups: Vec<String>,
    pub clips: Vec<ClipRt>,
    /// Paths of the state machines (`Body`, `Body/Combat/Arms`), by [`MachineRt::id`].
    pub machines: Vec<String>,
    pub graph: GraphRt,
    /// Nodes of the main graph that states take, in order.
    pub saved: Vec<usize>,
    pub skeleton: Arc<Skeleton>,
    /// The pose of the model at rest.
    pub rest: Pose,
    pub zero: Pose,
}

impl Program {
    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|(n, _)| n == name)
    }

    pub fn curve_index(&self, name: &str) -> Option<usize> {
        self.curves.iter().position(|n| n == name)
    }

    /// The state machine with an id, wherever it is.
    pub fn machine(&self, id: usize) -> Option<&MachineRt> {
        fn find(graph: &GraphRt, id: usize) -> Option<&MachineRt> {
            graph.nodes.iter().find_map(|node| match node {
                NodeRt::Machine(m) if m.id == id => Some(m),
                NodeRt::Machine(m) => m.states.iter().find_map(|s| find(&s.graph, id)),
                _ => None,
            })
        }
        find(&self.graph, id)
    }

    /// The bones that some node corrects.
    pub fn corrected(&self) -> Vec<usize> {
        fn add(graph: &GraphRt, out: &mut Vec<usize>) {
            for node in &graph.nodes {
                match node {
                    NodeRt::TwoBoneIk { ik, .. } => out.extend(ik.chain),
                    NodeRt::LookAt { look, .. } => out.extend(look.bones.iter().map(|(bone, _)| *bone)),
                    NodeRt::FootIk { feet, .. } => out.extend(feet.pelvis.into_iter().chain(feet.legs.iter().flatten().copied())),
                    NodeRt::Machine(machine) => machine.states.iter().for_each(|s| add(&s.graph, out)),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        add(&self.graph, &mut out);
        out
    }

    /// The graph looks at the world around the character.
    pub fn needs_surroundings(&self) -> bool {
        fn any(graph: &GraphRt) -> bool {
            graph.nodes.iter().any(|node| match node {
                NodeRt::TwoBoneIk { .. } | NodeRt::LookAt { .. } | NodeRt::FootIk { .. } => true,
                NodeRt::Machine(machine) => machine.states.iter().any(|s| any(&s.graph)),
                _ => false,
            })
        }
        any(&self.graph)
    }

    /// Every player of the graph, those inside the states included.
    pub fn players(&self) -> Vec<&PlayerRt> {
        let mut out = Vec::new();
        self.graph.players(&mut out);
        out
    }
}

// ---------------------------------------------------------------------------
// Parameters

/// Current values of the parameters, aligned with [`Program::params`]. The value
/// of a `Trigger` is `Bool(on)`.
pub type ParamValues = Vec<ParamValue>;

pub fn default_params(program: &Program) -> ParamValues {
    program.params.iter().map(|(_, v)| if matches!(v, ParamValue::Trigger) { ParamValue::Bool(false) } else { *v }).collect()
}

pub fn float(values: &ParamValues, index: usize) -> f32 {
    match values.get(index) {
        Some(ParamValue::Float(x)) => *x,
        Some(ParamValue::Bool(b)) => f32::from(u8::from(*b)),
        _ => 0.0,
    }
}

fn boolean(values: &ParamValues, index: usize) -> bool {
    match values.get(index) {
        Some(ParamValue::Bool(b)) => *b,
        Some(ParamValue::Float(x)) => *x != 0.0,
        _ => false,
    }
}

fn conditions_hold(conditions: &[(usize, Test)], params: &ParamValues) -> bool {
    conditions.iter().all(|&(p, test)| match test {
        Test::IsTrue | Test::Triggered => boolean(params, p),
        Test::IsFalse => !boolean(params, p),
        Test::Greater(x) => float(params, p) > x,
        Test::Less(x) => float(params, p) < x,
    })
}

// ---------------------------------------------------------------------------
// What changes, for each character

/// Position in time of a clip.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipCursor {
    /// Seconds in the clip, after the update.
    pub time: f32,
    /// Seconds in the clip before the update.
    pub prev: f32,
    /// How many times the clip restarted from the beginning in this update.
    pub wraps: u32,
    /// Weight among the clips of its player.
    pub weight: f32,
}

/// How much a node counts, and for whom.
#[derive(Clone, Copy, Debug)]
pub struct Share {
    /// In the final pose.
    pub weight: f32,
    /// In the root motion.
    pub root: f32,
    /// Inside its state machine.
    pub local: f32,
    /// It is in the current state, not in one that goes away.
    pub newest: bool,
    pub machine: Option<usize>,
    /// Multiplies its time.
    pub speed: f32,
}

impl Share {
    const FULL: Self = Self { weight: 1.0, root: 1.0, local: 1.0, newest: true, machine: None, speed: 1.0 };

    fn scaled(self, k: f32) -> Self {
        Self { weight: self.weight * k, root: self.root * k, ..self }
    }

    /// Another node takes the same input.
    fn join(&mut self, other: Self) {
        *self = Self {
            weight: (self.weight + other.weight).min(1.0),
            root: (self.root + other.root).min(1.0),
            local: self.local.max(other.local),
            newest: self.newest || other.newest,
            ..other
        };
    }
}

#[derive(Clone, Debug)]
pub struct PlayerState {
    /// Position in the cycle, 0–1.
    pub phase: f32,
    /// Cycles done.
    pub cycles: u32,
    pub cursors: SmallVec<[ClipCursor; 4]>,
    pub share: Share,
    /// Cycles per second at this frame.
    rate: f32,
    wraps: u32,
}

impl PlayerState {
    fn new(player: &PlayerRt) -> Self {
        Self { phase: 0.0, cycles: 0, cursors: SmallVec::from_elem(ClipCursor::default(), player.motion.clips().len()), share: Share { weight: 0.0, root: 0.0, ..Share::FULL }, rate: 0.0, wraps: 0 }
    }

    /// Fraction of the cycle: a clip that does not restart stays at 1.
    pub fn normalized(&self, program: &Program, player: &PlayerRt) -> f32 {
        let looping = player.motion.clips().iter().all(|&c| program.clips[c].looping);
        if looping || self.cycles == 0 { self.phase } else { 1.0 }
    }

    /// Moves the phase to `phase` and the clips with it, without passing events.
    pub fn seek(&mut self, program: &Program, player: &PlayerRt, phase: f32) {
        self.cycles = phase.max(0.0) as u32;
        self.phase = phase.max(0.0).fract();
        self.wraps = 0;
        for (cursor, &clip) in self.cursors.iter_mut().zip(player.motion.clips()) {
            let time = time_in(&program.clips[clip], self.phase, self.cycles);
            *cursor = ClipCursor { time, prev: time, wraps: 0, weight: cursor.weight };
        }
    }

    pub fn dominant(&self) -> Option<usize> {
        self.cursors.iter().enumerate().max_by(|a, b| a.1.weight.total_cmp(&b.1.weight)).map(|(k, _)| k)
    }
}

#[derive(Clone, Debug)]
pub struct StateInstance {
    pub state: usize,
    pub graph: GraphState,
    /// Seconds in the state.
    pub time: f32,
    pub fade_in: f32,
    pub fade_elapsed: f32,
    /// Weight at the start of the last transition (for the ones going away).
    pub base_weight: f32,
    pub weight: f32,
    /// Fraction of the cycle of the clip that counts most.
    pub normalized: f32,
    /// That clip restarted in the last update: every exit time is behind it.
    wrapped: bool,
}

impl StateInstance {
    fn new(program: &Program, machine: &MachineRt, state: usize, params: &ParamValues, fade_in: f32) -> Self {
        Self {
            state,
            graph: GraphState::new(program, &machine.states[state].graph, params),
            time: 0.0,
            fade_in,
            fade_elapsed: 0.0,
            base_weight: 0.0,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            normalized: 0.0,
            wrapped: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MachineState {
    /// Active states; the last one is the current one.
    pub stack: Vec<StateInstance>,
    /// The last transition: its place in the list, and seconds since it fired.
    pub last_transition: Option<(usize, f32)>,
    /// The state changed at once in this frame.
    cut: bool,
    inertia: Option<Box<Inertializer>>,
}

impl MachineState {
    /// Goes to a state now, with a cross-fade.
    pub fn force(&mut self, program: &Program, machine: &MachineRt, state: usize, params: &ParamValues, duration: f32) {
        self.start(StateInstance::new(program, machine, state, params, duration), duration);
    }

    fn start(&mut self, instance: StateInstance, duration: f32) {
        for old in &mut self.stack {
            old.base_weight = old.weight;
        }
        if duration <= 0.0 {
            self.stack.clear();
        }
        self.stack.push(instance);
    }
}

#[derive(Clone, Debug)]
pub enum NodeState {
    Still,
    Player(PlayerState),
    Machine(MachineState),
    /// Weight of the moment, which follows the wanted one; `cut`: it jumped in this frame.
    Weight { now: f32, cut: bool },
    Inertia(Box<Inertializer>),
    /// The corrections follow their weight by themselves: here is the wanted one.
    TwoBoneIk(f32, TwoBoneIkState),
    LookAt(f32, LookAtState),
    FootIk(f32, FootIkState),
}

#[derive(Clone, Debug, Default)]
pub struct GraphState {
    pub nodes: Vec<NodeState>,
    /// How much each node counted in the last pose.
    pub weights: Vec<f32>,
}

impl GraphState {
    pub fn new(program: &Program, graph: &GraphRt, params: &ParamValues) -> Self {
        let nodes = graph
            .nodes
            .iter()
            .map(|node| match node {
                NodeRt::Rest { .. } | NodeRt::Saved(_) => NodeState::Still,
                NodeRt::Player(player) => NodeState::Player(PlayerState::new(player)),
                NodeRt::Machine(machine) => {
                    NodeState::Machine(MachineState { stack: vec![StateInstance::new(program, machine, machine.default_state, params, 0.0)], ..Default::default() })
                }
                NodeRt::Blend { weight, .. } | NodeRt::Additive { weight, .. } => NodeState::Weight { now: weight.wanted(params, &[]), cut: false },
                NodeRt::Inertia { .. } => NodeState::Inertia(Box::default()),
                NodeRt::TwoBoneIk { .. } => NodeState::TwoBoneIk(0.0, TwoBoneIkState::default()),
                NodeRt::LookAt { .. } => NodeState::LookAt(0.0, LookAtState::default()),
                NodeRt::FootIk { .. } => NodeState::FootIk(0.0, FootIkState::default()),
            })
            .collect();
        Self { nodes, weights: vec![0.0; graph.nodes.len()] }
    }

    /// Runs `f` on every player, those of the active states included.
    pub fn for_each_player<'a>(&mut self, graph: &'a GraphRt, f: &mut impl FnMut(&'a PlayerRt, &mut PlayerState)) {
        for (node, state) in graph.nodes.iter().zip(&mut self.nodes) {
            match (node, state) {
                (NodeRt::Player(player), NodeState::Player(state)) => f(player, state),
                (NodeRt::Machine(machine), NodeState::Machine(state)) => {
                    state.stack.iter_mut().for_each(|i| i.graph.for_each_player(&machine.states[i.state].graph, f));
                }
                _ => {}
            }
        }
    }

    /// Runs `f` on every state machine that is active.
    pub fn for_each_machine<'a>(&mut self, graph: &'a GraphRt, f: &mut impl FnMut(&'a MachineRt, &mut MachineState)) {
        for (node, state) in graph.nodes.iter().zip(&mut self.nodes) {
            if let (NodeRt::Machine(machine), NodeState::Machine(state)) = (node, state) {
                f(machine, state);
                state.stack.iter_mut().for_each(|i| i.graph.for_each_machine(&machine.states[i.state].graph, f));
            }
        }
    }

    /// The state of a machine, if it is active.
    pub fn machine<'a>(&'a self, graph: &GraphRt, id: usize) -> Option<&'a MachineState> {
        graph.nodes.iter().zip(&self.nodes).find_map(|(node, state)| {
            let (NodeRt::Machine(machine), NodeState::Machine(state)) = (node, state) else { return None };
            if machine.id == id {
                return Some(state);
            }
            state.stack.iter().rev().find_map(|i| i.graph.machine(&machine.states[i.state].graph, id))
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct GroupState {
    phase: f32,
    cycles: u32,
    wraps: u32,
    /// Something of the group was playing at the last update.
    active: bool,
    rate: f32,
    weight: f32,
}

/// A graph that runs, for a character.
#[derive(Clone, Debug, Default)]
pub struct ProgramState {
    pub graph: GraphState,
    groups: Vec<GroupState>,
    /// Which of [`Program::saved`] some active state takes.
    saved: Vec<bool>,
    /// Plays this clip alone, in the place of the graph.
    pub preview: Option<(usize, ClipCursor)>,
    /// Values of the curves at the last evaluation.
    pub curves: Vec<f32>,
    frame: u64,
}

impl ProgramState {
    pub fn new(program: &Program) -> Self {
        Self {
            graph: GraphState::new(program, &program.graph, &default_params(program)),
            groups: vec![GroupState::default(); program.groups.len()],
            saved: vec![false; program.saved.len()],
            preview: None,
            curves: vec![f32::NAN; program.curves.len()],
            frame: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Output of an update

/// A clip that counts in this frame: for events, root motion and the editor.
#[derive(Clone, Copy, Debug)]
pub struct Contribution {
    /// The innermost state machine it is in.
    pub machine: Option<usize>,
    pub clip: usize,
    /// In the final pose.
    pub weight: f32,
    /// Inside its state machine.
    pub local: f32,
    /// In the root motion.
    pub root: f32,
    pub cursor: ClipCursor,
    pub newest: bool,
    /// The heaviest clip of its player.
    pub dominant: bool,
}

impl Contribution {
    /// Events fire from the heaviest clip of each player: at once in the current
    /// state, and in one that goes away as long as it counts for half. So two
    /// clips of a blend space do not double the steps.
    pub fn fires_events(&self) -> bool {
        self.dominant && (self.newest || self.local >= 0.5)
    }
}

/// A transition that fired in this update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fired {
    pub machine: usize,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FrameOutput {
    pub contributions: Vec<Contribution>,
    pub transitions: Vec<Fired>,
    /// The root motion jumped to another animation: absorb it in these seconds.
    pub root_cut: Option<f32>,
}

// ---------------------------------------------------------------------------
// Prepare and advance

impl WeightRt {
    fn wanted(&self, params: &ParamValues, curves: &[f32]) -> f32 {
        let factor = match self.by {
            WeightBy::Nothing => 1.0,
            WeightBy::Param(p) => float(params, p),
            WeightBy::Curve(c) => curves.get(c).copied().filter(|v| !v.is_nan()).unwrap_or(0.0),
        };
        (self.value * factor.clamp(0.0, 1.0)).clamp(0.0, 1.0)
    }

    fn follow(&self, now: &mut f32, cut: &mut bool, cx: &Update) -> f32 {
        let wanted = self.wanted(cx.params, cx.curves);
        // More than a slow change of the parameter makes in a frame.
        *cut = self.fade <= 0.0 && (wanted - *now).abs() > 0.1;
        *now = if self.fade > 0.0 {
            let step = cx.dt / self.fade;
            *now + (wanted - *now).clamp(-step, step)
        } else {
            wanted
        };
        *now
    }
}

struct Update<'a> {
    program: &'a Program,
    params: &'a ParamValues,
    curves: &'a [f32],
    groups: &'a mut [GroupState],
    /// Poses of the main graph taken by the states: node, how much.
    saved: SmallVec<[(usize, Share); 4]>,
    consumed: SmallVec<[usize; 4]>,
    dt: f32,
    out: &'a mut FrameOutput,
}

/// Advances the graph by `dt` seconds. Triggers are turned off at the end.
pub fn update(program: &Program, state: &mut ProgramState, params: &mut ParamValues, dt: f32, out: &mut FrameOutput) {
    out.contributions.clear();
    out.transitions.clear();
    out.root_cut = None;
    let dt = dt.max(0.0);
    if let Some((clip, cursor)) = &mut state.preview {
        let rt = &program.clips[*clip];
        advance_cursor(cursor, rt, dt * rt.speed);
        out.contributions.push(Contribution { machine: None, clip: *clip, weight: 1.0, local: 1.0, root: 1.0, cursor: *cursor, newest: true, dominant: true });
        clear_triggers(program, params);
        return;
    }
    for group in &mut state.groups {
        (group.rate, group.weight) = (0.0, 0.0);
    }
    let mut cx = Update { program, params, curves: &state.curves, groups: &mut state.groups, saved: SmallVec::new(), consumed: SmallVec::new(), dt, out };
    prepare(&program.graph, &mut state.graph, Share::FULL, true, &mut cx);
    for (used, node) in state.saved.iter_mut().zip(&program.saved) {
        *used = cx.saved.iter().any(|(i, share)| i == node && share.weight > 0.0);
    }
    let consumed = std::mem::take(&mut cx.consumed);
    for group in cx.groups.iter_mut() {
        if group.weight <= 0.0 {
            group.active = false;
            continue;
        }
        if !group.active {
            *group = GroupState { active: true, ..*group };
            (group.phase, group.cycles) = (0.0, 0);
        }
        let phase = group.phase + dt * group.rate / group.weight;
        group.wraps = phase as u32;
        group.phase = phase.fract();
        group.cycles = group.cycles.saturating_add(group.wraps);
    }
    advance(&program.graph, &mut state.graph, &mut cx);
    for p in consumed {
        if let Some(v) = params.get_mut(p) {
            *v = ParamValue::Bool(false);
        }
    }
    clear_triggers(program, params);
}

fn clear_triggers(program: &Program, params: &mut ParamValues) {
    for (i, (_, default)) in program.params.iter().enumerate() {
        if matches!(default, ParamValue::Trigger) {
            params[i] = ParamValue::Bool(false);
        }
    }
}

fn prepare(graph: &GraphRt, state: &mut GraphState, share: Share, main: bool, cx: &mut Update) {
    let nothing = Share { weight: 0.0, root: 0.0, local: 0.0, newest: false, ..share };
    let mut shares: SmallVec<[Share; 8]> = SmallVec::from_elem(nothing, graph.nodes.len());
    let Some(output) = shares.get_mut(graph.output) else { return };
    *output = share;
    let mut joined = 0;
    for (i, (node, node_state)) in graph.nodes.iter().zip(&mut state.nodes).enumerate().rev() {
        let own = shares[i];
        state.weights[i] = own.weight;
        match (node, node_state) {
            (NodeRt::Player(player), NodeState::Player(state)) => prepare_player(player, state, own, cx),
            (NodeRt::Machine(machine), NodeState::Machine(state)) => prepare_machine(machine, state, own, cx),
            (NodeRt::Blend { base, pose, weight, mask }, NodeState::Weight { now, cut }) => {
                let w = weight.follow(now, cut, cx);
                let root = mask.as_ref().map_or(w, |m| w * m.root);
                let below = if mask.is_none() { 1.0 - w } else { 1.0 };
                shares[*base].join(Share { weight: own.weight * below, root: own.root * (1.0 - root), ..own });
                shares[*pose].join(Share { weight: own.weight * w, root: own.root * root, ..own });
            }
            (NodeRt::Additive { base, pose, weight, .. }, NodeState::Weight { now, cut }) => {
                let w = weight.follow(now, cut, cx);
                shares[*base].join(own);
                shares[*pose].join(Share { root: 0.0, ..own.scaled(w) });
            }
            (NodeRt::Inertia { pose, .. }, _) => shares[*pose].join(own),
            (NodeRt::Saved(node), _) => cx.saved.push((*node, Share { machine: None, local: 1.0, newest: true, speed: 1.0, ..own })),
            (NodeRt::TwoBoneIk { pose, weight, .. }, NodeState::TwoBoneIk(wanted, _))
            | (NodeRt::LookAt { pose, weight, .. }, NodeState::LookAt(wanted, _))
            | (NodeRt::FootIk { pose, weight, .. }, NodeState::FootIk(wanted, _)) => {
                *wanted = weight.wanted(cx.params, cx.curves);
                shares[*pose].join(own);
            }
            _ => {}
        }
        // What the states of this machine take: those nodes come later in this loop.
        if main && matches!(node, NodeRt::Machine(_)) {
            for &(node, share) in &cx.saved[joined..] {
                if share.weight > 0.0 && node < i {
                    shares[node].join(share);
                }
            }
            joined = cx.saved.len();
        }
    }
}

fn prepare_player(player: &PlayerRt, state: &mut PlayerState, share: Share, cx: &mut Update) {
    state.share = share;
    let clips = player.motion.clips();
    let weights: Weights = match &player.motion {
        MotionRt::Clip(_) => std::iter::once((0, 1.0)).collect(),
        MotionRt::Blend1D { param, positions, .. } => weights_1d(positions, float(cx.params, *param)),
        MotionRt::Blend2D { x, y, space, .. } => space.weights(Vec2::new(float(cx.params, *x), float(cx.params, *y))),
    };
    state.cursors.iter_mut().for_each(|c| c.weight = 0.0);
    let mut rate = 0.0;
    for &(k, w) in &weights {
        let clip = &cx.program.clips[clips[k]];
        state.cursors[k].weight += w;
        rate += w * clip.speed / clip.duration;
    }
    let speed = player.speed * player.speed_param.map_or(1.0, |p| float(cx.params, p));
    state.rate = rate * speed.max(0.0) * share.speed;
    if let Some(group) = player.group
        && share.weight > 0.0
    {
        cx.groups[group].rate += state.rate * share.weight;
        cx.groups[group].weight += share.weight;
    }
}

fn prepare_machine(machine: &MachineRt, state: &mut MachineState, share: Share, cx: &mut Update) {
    state.cut = false;
    if let Some((_, age)) = &mut state.last_transition {
        *age += cx.dt;
    }
    // The first transition of the list that can fire from the current state.
    if let Some(current) = state.stack.last() {
        let from = current.state;
        let fading = current.weight < 1.0 && state.stack.len() > 1;
        let pick = machine.transitions.iter().position(|t| {
            let source = match t.from {
                Some(f) => f == from,
                None => t.to != from && !fading,
            };
            source && t.exit_time.is_none_or(|e| current.normalized >= e || current.wrapped) && conditions_hold(&t.conditions, cx.params)
        });
        if let Some(index) = pick {
            let t = &machine.transitions[index];
            cx.consumed.extend(t.conditions.iter().filter(|(_, test)| matches!(test, Test::Triggered)).map(|(p, _)| *p));
            let inertial = t.blend == TransitionBlend::Inertial && t.duration > 0.0;
            let fade = if inertial { 0.0 } else { t.duration };
            state.start(StateInstance::new(cx.program, machine, t.to, cx.params, fade), fade);
            if inertial {
                state.inertia.get_or_insert_default().request(t.duration);
                if share.root > 0.0 {
                    cx.out.root_cut = Some(t.duration);
                }
            }
            state.cut = t.duration <= 0.0;
            state.last_transition = Some((index, 0.0));
            cx.out.transitions.push(Fired { machine: machine.id, from, to: t.to });
        }
    }
    // The cross-fade.
    let newest = state.stack.len() - 1;
    let alpha = {
        let top = &mut state.stack[newest];
        top.fade_elapsed += cx.dt;
        if top.fade_in > 0.0 { (top.fade_elapsed / top.fade_in).min(1.0) } else { 1.0 }
    };
    for (i, instance) in state.stack.iter_mut().enumerate() {
        instance.weight = if i == newest { alpha } else { instance.base_weight * (1.0 - alpha) };
    }
    if alpha >= 1.0 && newest > 0 {
        state.stack.drain(..newest);
    }
    let newest = state.stack.len() - 1;
    for (i, instance) in state.stack.iter_mut().enumerate() {
        let def = &machine.states[instance.state];
        let speed = share.speed * def.speed * def.speed_param.map_or(1.0, |p| float(cx.params, p)).max(0.0);
        instance.time += cx.dt * speed;
        let own = Share { speed, local: instance.weight, newest: share.newest && i == newest, machine: Some(machine.id), ..share.scaled(instance.weight) };
        prepare(&def.graph, &mut instance.graph, own, false, cx);
    }
}

fn time_in(clip: &ClipRt, phase: f32, cycles: u32) -> f32 {
    if clip.looping || cycles == 0 { phase * clip.duration } else { clip.duration }
}

fn advance(graph: &GraphRt, state: &mut GraphState, cx: &mut Update) {
    for (node, state) in graph.nodes.iter().zip(&mut state.nodes) {
        match (node, state) {
            (NodeRt::Player(player), NodeState::Player(state)) => advance_player(player, state, cx),
            (NodeRt::Machine(machine), NodeState::Machine(state)) => {
                for instance in &mut state.stack {
                    let graph = &machine.states[instance.state].graph;
                    advance(graph, &mut instance.graph, cx);
                    let lead = lead(cx.program, graph, &instance.graph);
                    (instance.normalized, instance.wrapped) = lead.map_or((1.0, false), |(_, n, w)| (n, w));
                }
            }
            _ => {}
        }
    }
}

fn advance_player(player: &PlayerRt, state: &mut PlayerState, cx: &mut Update) {
    let before = (state.phase, state.cycles);
    match player.group.map(|g| cx.groups[g]).filter(|g| g.active) {
        Some(group) => {
            (state.phase, state.cycles, state.wraps) = (group.phase, group.cycles, group.wraps);
        }
        None => {
            let phase = state.phase + cx.dt * state.rate;
            state.wraps = phase as u32;
            state.phase = phase.fract();
            state.cycles = state.cycles.saturating_add(state.wraps);
        }
    }
    let share = state.share;
    let dominant = state.dominant();
    for (k, &index) in player.motion.clips().iter().enumerate() {
        let clip = &cx.program.clips[index];
        let cursor = &mut state.cursors[k];
        cursor.prev = match player.group {
            // Just entered a group that was already going: from where the group was.
            Some(g) if cx.groups[g].active => {
                let group = cx.groups[g];
                let back = (group.phase + group.wraps as f32 - cx.dt * group.rate / group.weight.max(1e-6)).clamp(0.0, 1.0);
                time_in(clip, back, group.cycles - group.wraps.min(group.cycles))
            }
            _ => time_in(clip, before.0, before.1),
        };
        cursor.time = time_in(clip, state.phase, state.cycles);
        cursor.wraps = if clip.looping { state.wraps } else { 0 };
        let weight = share.weight * cursor.weight;
        if weight > 0.0 {
            cx.out.contributions.push(Contribution {
                machine: share.machine,
                clip: index,
                weight,
                local: share.local * cursor.weight,
                root: share.root * cursor.weight,
                cursor: *cursor,
                newest: share.newest,
                dominant: dominant == Some(k),
            });
        }
    }
}

/// The player that counts most in a graph: (weight, fraction of its cycle, restarted now).
fn lead(program: &Program, graph: &GraphRt, state: &GraphState) -> Option<(f32, f32, bool)> {
    let mut best: Option<(f32, f32, bool)> = None;
    for (node, state) in graph.nodes.iter().zip(&state.nodes) {
        let found = match (node, state) {
            (NodeRt::Player(player), NodeState::Player(state)) => Some((state.share.local, state.normalized(program, player), state.wraps > 0)),
            (NodeRt::Machine(machine), NodeState::Machine(state)) => state.stack.last().and_then(|i| lead(program, &machine.states[i.state].graph, &i.graph)),
            _ => None,
        };
        if let Some(found) = found
            && best.is_none_or(|b| found.0 > b.0)
        {
            best = Some(found);
        }
    }
    best
}

/// Advances a cursor by `delta` seconds of the clip.
pub fn advance_cursor(cursor: &mut ClipCursor, clip: &ClipRt, delta: f32) {
    cursor.prev = cursor.time;
    cursor.wraps = 0;
    let t = cursor.time + delta;
    if clip.looping {
        cursor.wraps = (t / clip.duration).max(0.0) as u32;
        cursor.time = t.rem_euclid(clip.duration);
    } else {
        cursor.time = t.clamp(0.0, clip.duration);
    }
}

/// The events of a clip passed between `prev` and `time` (with full loops).
pub fn crossed_events<'a>(clip: &'a ClipRt, cursor: &ClipCursor) -> impl Iterator<Item = &'a EventRt> + 'a {
    let (prev, time, wraps) = (cursor.prev, cursor.time, cursor.wraps);
    clip.events.iter().filter(move |e| {
        if wraps == 0 {
            // At the first update (prev = 0) the event at 0 counts.
            (e.time > prev || (prev == 0.0 && e.time == 0.0 && time > 0.0)) && e.time <= time
        } else {
            // From the previous position to the end, then from the start to now.
            e.time > prev || e.time <= time
        }
    })
}

// ---------------------------------------------------------------------------
// Evaluate

struct Evaluate<'a> {
    program: &'a Program,
    pool: &'a mut PosePool,
    around: &'a Surroundings<'a>,
    saved: Kept,
    dt: f32,
    frame: u64,
    /// Something above made the pose jump in this frame.
    cut: bool,
}

/// The pose of the frame, after [`update`]. `out` is written whole.
pub fn evaluate(program: &Program, state: &mut ProgramState, around: &Surroundings, dt: f32, pool: &mut PosePool, out: &mut Pose) {
    state.frame += 1;
    if let Some((clip, cursor)) = state.preview {
        program.clips[clip].data.sample(cursor.time, &program.rest, out);
    } else {
        let mut cx = Evaluate { program, pool, around, saved: Kept::new(), dt, frame: state.frame, cut: false };
        let mut kept = Kept::new();
        // First the poses that the states take from here.
        for (&node, _) in program.saved.iter().zip(&state.saved).filter(|(_, used)| **used) {
            let pose = evaluate_node(&program.graph, &mut state.graph, node, &mut kept, &mut cx);
            cx.saved.push((node, pose));
        }
        let pose = evaluate_node(&program.graph, &mut state.graph, program.graph.output, &mut kept, &mut cx);
        out.copy_from(&pose);
        cx.pool.give(pose);
        for (_, pose) in kept.into_iter().chain(std::mem::take(&mut cx.saved)) {
            cx.pool.give(pose);
        }
    }
    state.curves.clone_from(&out.curves);
}

type Kept = SmallVec<[(usize, Pose); 2]>;

fn evaluate_graph(graph: &GraphRt, state: &mut GraphState, cx: &mut Evaluate) -> Pose {
    let mut kept = Kept::new();
    let pose = evaluate_node(graph, state, graph.output, &mut kept, cx);
    kept.into_iter().for_each(|(_, pose)| cx.pool.give(pose));
    pose
}

fn evaluate_node(graph: &GraphRt, state: &mut GraphState, index: usize, kept: &mut Kept, cx: &mut Evaluate) -> Pose {
    if let Some((_, pose)) = kept.iter().find(|(i, _)| *i == index) {
        let mut copy = cx.pool.take();
        copy.copy_from(pose);
        return copy;
    }
    let pose = match &graph.nodes[index] {
        NodeRt::Rest { difference } => {
            let mut pose = cx.pool.take();
            pose.copy_from(if *difference { &cx.program.zero } else { &cx.program.rest });
            pose
        }
        NodeRt::Player(player) => match &state.nodes[index] {
            NodeState::Player(state) => evaluate_player(player, state, cx),
            _ => unreachable!("the state follows the graph"),
        },
        NodeRt::Machine(machine) => match &mut state.nodes[index] {
            NodeState::Machine(state) => evaluate_machine(machine, state, cx),
            _ => unreachable!("the state follows the graph"),
        },
        NodeRt::Saved(node) => {
            let mut pose = cx.pool.take();
            pose.copy_from(cx.saved.iter().find(|(i, _)| i == node).map_or(&cx.program.rest, |(_, pose)| pose));
            pose
        }
        NodeRt::Inertia { pose, duration } => {
            // The jumps from here up are its own: who takes this pose sees none.
            let outside = std::mem::replace(&mut cx.cut, false);
            let mut pose = evaluate_node(graph, state, *pose, kept, cx);
            let cut = std::mem::replace(&mut cx.cut, outside);
            if let NodeState::Inertia(inertia) = &mut state.nodes[index] {
                if cut {
                    inertia.request(*duration);
                }
                inertia.apply(&mut pose, cx.dt, cx.frame);
            }
            pose
        }
        NodeRt::TwoBoneIk { pose, ik, .. } => {
            let mut pose = evaluate_node(graph, state, *pose, kept, cx);
            if let NodeState::TwoBoneIk(weight, state) = &mut state.nodes[index] {
                ik.apply(state, *weight, &cx.program.skeleton, &mut pose.bones, cx.around, cx.dt);
            }
            pose
        }
        NodeRt::LookAt { pose, look, .. } => {
            let mut pose = evaluate_node(graph, state, *pose, kept, cx);
            if let NodeState::LookAt(weight, state) = &mut state.nodes[index] {
                look.apply(state, *weight, &cx.program.skeleton, &mut pose.bones, cx.around, cx.dt);
            }
            pose
        }
        NodeRt::FootIk { pose, feet, .. } => {
            let mut pose = evaluate_node(graph, state, *pose, kept, cx);
            if let NodeState::FootIk(weight, state) = &mut state.nodes[index] {
                feet.apply(state, *weight, &cx.program.skeleton, &mut pose.bones, cx.around, cx.dt);
            }
            pose
        }
        NodeRt::Blend { base, pose, mask, .. } => {
            let w = weight_of(state, index, cx);
            if w <= 0.0 {
                evaluate_node(graph, state, *base, kept, cx)
            } else if w >= 1.0 && mask.is_none() {
                evaluate_node(graph, state, *pose, kept, cx)
            } else {
                let mut below = evaluate_node(graph, state, *base, kept, cx);
                let above = evaluate_node(graph, state, *pose, kept, cx);
                match mask {
                    Some(mask) => below.blend_masked(&above, w, &mask.bones),
                    None => below.blend(&above, w),
                }
                cx.pool.give(above);
                below
            }
        }
        NodeRt::Additive { base, pose, mask, .. } => {
            let w = weight_of(state, index, cx);
            let mut below = evaluate_node(graph, state, *base, kept, cx);
            if w > 0.0 {
                let difference = evaluate_node(graph, state, *pose, kept, cx);
                below.add(&difference, w, mask.as_ref().map(|m| &*m.bones));
                cx.pool.give(difference);
            }
            below
        }
    };
    if graph.shared.contains(&index) {
        let mut copy = cx.pool.take();
        copy.copy_from(&pose);
        kept.push((index, copy));
    }
    pose
}

fn weight_of(state: &GraphState, index: usize, cx: &mut Evaluate) -> f32 {
    match state.nodes[index] {
        NodeState::Weight { now, cut } => {
            cx.cut |= cut;
            now
        }
        _ => 0.0,
    }
}

fn evaluate_player(player: &PlayerRt, state: &PlayerState, cx: &mut Evaluate) -> Pose {
    let program = cx.program;
    let sample = |k: usize, out: &mut Pose| {
        let clip = &program.clips[player.motion.clips()[k]];
        clip.data.sample(state.cursors[k].time, &program.rest, out);
        if let Some(reference) = &player.difference {
            out.subtract(&reference[k]);
        }
    };
    let playing: SmallVec<[(usize, f32); 4]> = state.cursors.iter().enumerate().filter(|(_, c)| c.weight > 1e-4).map(|(k, c)| (k, c.weight)).collect();
    let mut out = cx.pool.take();
    let Some((&(first, weight), rest)) = playing.split_first() else {
        out.copy_from(if player.difference.is_some() { &program.zero } else { &program.rest });
        return out;
    };
    sample(first, &mut out);
    if !rest.is_empty() {
        out.start_sum(weight);
        let mut other = cx.pool.take();
        let mut total = weight;
        for &(k, w) in rest {
            sample(k, &mut other);
            out.accumulate(&other, w);
            total += w;
        }
        out.finish_sum(total);
        cx.pool.give(other);
    }
    out
}

fn evaluate_machine(machine: &MachineRt, state: &mut MachineState, cx: &mut Evaluate) -> Pose {
    cx.cut |= state.cut;
    let graph_of = |instance: &mut StateInstance, cx: &mut Evaluate| evaluate_graph(&machine.states[instance.state].graph, &mut instance.graph, cx);
    let playing: SmallVec<[usize; 4]> = (0..state.stack.len()).filter(|&i| state.stack[i].weight > 0.0).collect();
    let mut pose = match playing.split_first() {
        Some((&first, rest)) if !rest.is_empty() => {
            let mut total = state.stack[first].weight;
            let mut sum = graph_of(&mut state.stack[first], cx);
            sum.start_sum(total);
            for &i in rest {
                let weight = state.stack[i].weight;
                let other = graph_of(&mut state.stack[i], cx);
                sum.accumulate(&other, weight);
                total += weight;
                cx.pool.give(other);
            }
            sum.finish_sum(total);
            sum
        }
        alone => {
            let index = alone.map_or(state.stack.len() - 1, |(&i, _)| i);
            graph_of(&mut state.stack[index], cx)
        }
    };
    // Only the machines with an inertial transition need to remember their poses.
    if machine.transitions.iter().any(|t| t.blend == TransitionBlend::Inertial) {
        state.inertia.get_or_insert_default().apply(&mut pose, cx.dt, cx.frame);
    }
    pose
}
