//! The state machine, without Bevy: parameters, transitions, cross-fades,
//! blend spaces and clip times. The result of an update is the weight
//! and time of each node of Bevy's graph, plus the data for events and root
//! motion.
//!
//! Cross-fades: each layer keeps the active states in a stack, the last one is
//! the current one. When a transition starts, the weights at that moment of the
//! states already active become their base and go down together as
//! `base × (1 − α)`, while the new state rises as `α` (linear over the
//! transition time). So a transition that interrupts another starts
//! from the pose that is seen, without jumps.

use crate::blend::{BlendSpace2D, weights_1d};
use bevy::math::Vec2;
use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, LayerMode, Motion, ParamValue, Test};
use smallvec::SmallVec;

/// Minimum weight of the layers under an `Override` layer at full weight: with weight zero
/// Bevy would skip their clips even on the bones outside the mask.
const UNDER_OVERRIDE_FLOOR: f32 = 1e-4;

#[derive(Clone, Debug)]
pub struct ClipRt {
    pub name: String,
    pub duration: f32,
    pub looping: bool,
    pub speed: f32,
    pub root_motion: bool,
    pub events: Vec<EventRt>,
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

#[derive(Clone, Debug)]
pub struct StateRt {
    pub name: String,
    pub motion: MotionRt,
    pub speed: f32,
    pub speed_param: Option<usize>,
    /// The graph node for each clip of `motion`, in the same order.
    pub nodes: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct TransitionRt {
    pub from: Option<usize>,
    pub to: usize,
    pub conditions: Vec<(usize, Test)>,
    pub exit_time: Option<f32>,
    pub duration: f32,
}

#[derive(Clone, Debug)]
pub struct LayerRt {
    pub name: String,
    pub mode: LayerMode,
    pub weight: f32,
    pub weight_param: Option<usize>,
    pub fade: f32,
    pub default_state: usize,
    pub states: Vec<StateRt>,
    pub transitions: Vec<TransitionRt>,
}

/// The part of the definition the machine needs, with names resolved to
/// indices. The graph nodes are assigned by whoever builds the `AnimationGraph`.
#[derive(Clone, Debug, Default)]
pub struct MachineDef {
    pub params: Vec<(String, ParamValue)>,
    pub clips: Vec<ClipRt>,
    pub layers: Vec<LayerRt>,
    /// The "preview" node of each clip (full weight, no mask).
    pub preview_nodes: Vec<u32>,
    /// Number of graph nodes (valid indices `0..node_count`).
    pub node_count: usize,
}

impl MachineDef {
    /// Resolves the names. `durations` are the clip durations, in the order of
    /// `def.clips`. The definition must be valid (`validate` empty).
    pub fn from_def(def: &AnimGraphDef, durations: &[f32]) -> Self {
        let param = |name: &str| def.parameters.iter().position(|p| p.name == name);
        let clip = |name: &str| def.clips.iter().position(|c| c.name == name).unwrap_or(0);
        let clips = def
            .clips
            .iter()
            .zip(durations)
            .map(|(c, &duration)| ClipRt {
                name: c.name.clone(),
                duration: duration.max(1e-4),
                looping: c.looping,
                speed: c.speed,
                root_motion: c.root_motion,
                events: c.events.iter().map(|e| EventRt { time: e.time, name: e.name.clone(), sound: e.sound.clone() }).collect(),
            })
            .collect();
        let layers = def
            .layers
            .iter()
            .map(|l| {
                let state = |name: &str| l.states.iter().position(|s| s.name == name);
                LayerRt {
                    name: l.name.clone(),
                    mode: l.mode,
                    weight: l.weight,
                    weight_param: (!l.weight_param.is_empty()).then(|| param(&l.weight_param)).flatten(),
                    fade: l.fade.max(0.0),
                    default_state: state(&l.default_state).unwrap_or(0),
                    states: l
                        .states
                        .iter()
                        .map(|s| StateRt {
                            name: s.name.clone(),
                            motion: match &s.motion {
                                Motion::Clip(c) => MotionRt::Clip(clip(c)),
                                Motion::BlendSpace1D { param: p, points } => MotionRt::Blend1D {
                                    param: param(p).unwrap_or(0),
                                    positions: points.iter().map(|(x, _)| *x).collect(),
                                    clips: points.iter().map(|(_, c)| clip(c)).collect(),
                                },
                                Motion::BlendSpace2D { x, y, points } => MotionRt::Blend2D {
                                    x: param(x).unwrap_or(0),
                                    y: param(y).unwrap_or(0),
                                    space: BlendSpace2D::new(points.iter().map(|((x, y), _)| Vec2::new(*x, *y)).collect()),
                                    clips: points.iter().map(|(_, c)| clip(c)).collect(),
                                },
                            },
                            speed: s.speed,
                            speed_param: (!s.speed_param.is_empty()).then(|| param(&s.speed_param)).flatten(),
                            nodes: Vec::new(),
                        })
                        .collect(),
                    transitions: l
                        .transitions
                        .iter()
                        .filter_map(|t| {
                            Some(TransitionRt {
                                from: if t.from == ANY_STATE { None } else { Some(state(&t.from)?) },
                                to: state(&t.to)?,
                                conditions: t.when.iter().filter_map(|c| Some((param(&c.param)?, c.test))).collect(),
                                exit_time: t.exit_time,
                                duration: t.duration.max(0.0),
                            })
                        })
                        .collect(),
                }
            })
            .collect();
        Self { params: def.parameters.iter().map(|p| (p.name.clone(), p.default)).collect(), clips, layers, preview_nodes: Vec::new(), node_count: 0 }
    }

    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.iter().position(|(n, _)| n == name)
    }
}

/// Current values of the parameters, aligned with `MachineDef::params`. For
/// `Trigger`s the value is `Bool(on)`.
pub type ParamValues = Vec<ParamValue>;

pub fn default_params(def: &MachineDef) -> ParamValues {
    def.params.iter().map(|(_, v)| if matches!(v, ParamValue::Trigger) { ParamValue::Bool(false) } else { *v }).collect()
}

fn float(values: &ParamValues, index: usize) -> f32 {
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

/// Position in time of a clip inside a state.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipCursor {
    /// Seconds in the clip, after the update.
    pub time: f32,
    /// Seconds in the clip before the update.
    pub prev: f32,
    /// How many times the clip restarted from the beginning in this update.
    pub wraps: u32,
    /// Weight inside the state (blend space).
    pub weight: f32,
}

#[derive(Clone, Debug)]
pub struct StateInstance {
    pub state: usize,
    /// Seconds in the state.
    pub time: f32,
    /// Cycles covered (fraction = position in the cycle).
    pub phase: f32,
    pub fade_in: f32,
    pub fade_elapsed: f32,
    /// Weight at the start of the last transition (for the one exiting).
    pub base_weight: f32,
    pub weight: f32,
    pub cursors: SmallVec<[ClipCursor; 4]>,
}

impl StateInstance {
    fn new(def: &MachineDef, layer: usize, state: usize, fade_in: f32) -> Self {
        let n = def.layers[layer].states[state].motion.clips().len();
        Self {
            state,
            time: 0.0,
            phase: 0.0,
            fade_in,
            fade_elapsed: 0.0,
            base_weight: 0.0,
            weight: if fade_in > 0.0 { 0.0 } else { 1.0 },
            cursors: SmallVec::from_elem(ClipCursor::default(), n),
        }
    }

    /// Fraction of the cycle (0–1): for clips that do not restart it stays at 1.
    pub fn normalized(&self, def: &MachineDef, layer: usize) -> f32 {
        let state = &def.layers[layer].states[self.state];
        let looping = state.motion.clips().iter().all(|&c| def.clips[c].looping);
        if looping { self.phase.fract() } else { self.phase.clamp(0.0, 1.0) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LayerState {
    /// Active states; the last one is the current one.
    pub stack: Vec<StateInstance>,
    /// Effective weight of the layer (follows the wanted one with `fade`).
    pub weight: f32,
}

/// The state of a machine for an entity.
#[derive(Clone, Debug, Default)]
pub struct MachineState {
    pub layers: Vec<LayerState>,
    /// Preview of a single clip: (clip, cursor).
    pub preview: Option<(usize, ClipCursor)>,
}

impl MachineState {
    pub fn new(def: &MachineDef) -> Self {
        Self {
            layers: def
                .layers
                .iter()
                .enumerate()
                .map(|(i, l)| LayerState {
                    stack: vec![StateInstance::new(def, i, l.default_state, 0.0)],
                    weight: layer_target_weight(l, &default_params(def)),
                })
                .collect(),
            preview: None,
        }
    }

    pub fn current(&self, layer: usize) -> Option<&StateInstance> {
        self.layers.get(layer)?.stack.last()
    }

    /// Switches immediately to a state (editor, game), with a cross-fade.
    pub fn force_state(&mut self, def: &MachineDef, layer: usize, state: usize, duration: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            start_transition(def, layer, l, state, duration);
        }
    }
}

/// Contribution of a clip in an update: for events and root motion.
#[derive(Clone, Copy, Debug)]
pub struct Contribution {
    pub layer: usize,
    pub clip: usize,
    pub node: u32,
    /// Final weight of the node (the one given to Bevy).
    pub weight: f32,
    /// Weight inside the layer (sums to 1 over the layer's states and clips).
    pub layer_weight: f32,
    pub cursor: ClipCursor,
    /// The state is the layer's current one (not one exiting).
    pub newest: bool,
    /// The heaviest clip of its state (in a blend space, only one).
    pub dominant: bool,
}

impl Contribution {
    /// Events fire from the dominant clip of each state: immediately for the
    /// current state, as long as it weighs at least half for the exiting ones. So two
    /// clips of a blend space do not double the steps.
    pub fn fires_events(&self) -> bool {
        self.dominant && (self.newest || self.layer_weight >= 0.5)
    }
}

/// The output of an update.
#[derive(Clone, Debug, Default)]
pub struct FrameOutput {
    /// Weight and time of each graph node (weight 0 = off).
    pub nodes: Vec<(f32, f32)>,
    pub contributions: Vec<Contribution>,
    /// Transitions started: (layer, from, to).
    pub transitions: Vec<(usize, usize, usize)>,
}

fn layer_target_weight(layer: &LayerRt, params: &ParamValues) -> f32 {
    let factor = layer.weight_param.map_or(1.0, |p| float(params, p).clamp(0.0, 1.0));
    (layer.weight * factor).clamp(0.0, 1.0)
}

fn start_transition(def: &MachineDef, layer_index: usize, layer: &mut LayerState, to: usize, duration: f32) {
    for instance in &mut layer.stack {
        instance.base_weight = instance.weight;
    }
    let instance = StateInstance::new(def, layer_index, to, duration);
    if duration <= 0.0 {
        layer.stack.clear();
    }
    layer.stack.push(instance);
}

fn conditions_hold(conditions: &[(usize, Test)], params: &ParamValues) -> bool {
    conditions.iter().all(|&(p, test)| match test {
        Test::IsTrue | Test::Triggered => boolean(params, p),
        Test::IsFalse => !boolean(params, p),
        Test::Greater(x) => float(params, p) > x,
        Test::Less(x) => float(params, p) < x,
    })
}

/// Advances the machine by `dt` seconds. `Trigger`s are turned off at the end.
pub fn update(def: &MachineDef, state: &mut MachineState, params: &mut ParamValues, dt: f32, out: &mut FrameOutput) {
    out.nodes.clear();
    out.nodes.resize(def.node_count, (0.0, 0.0));
    out.contributions.clear();
    out.transitions.clear();
    let dt = dt.max(0.0);

    if let Some((clip, cursor)) = &mut state.preview {
        let rt = &def.clips[*clip];
        advance_cursor(cursor, rt, dt * rt.speed);
        if let Some(&node) = def.preview_nodes.get(*clip) {
            out.nodes[node as usize] = (1.0, cursor.time);
            out.contributions.push(Contribution {
                layer: 0,
                clip: *clip,
                node,
                weight: 1.0,
                layer_weight: 1.0,
                cursor: *cursor,
                newest: true,
                dominant: true,
            });
        }
        clear_triggers(def, params);
        return;
    }

    let mut consumed: SmallVec<[usize; 4]> = SmallVec::new();
    for (li, layer_def) in def.layers.iter().enumerate() {
        let layer = &mut state.layers[li];
        // Transitions from the current state, in order.
        if let Some(current) = layer.stack.last() {
            let normalized = current.normalized(def, li);
            let from = current.state;
            let in_transition = current.weight < 1.0 && layer.stack.len() > 1;
            let pick = layer_def.transitions.iter().find(|t| {
                let source_ok = match t.from {
                    Some(f) => f == from,
                    None => t.to != from && !in_transition,
                };
                source_ok && t.exit_time.is_none_or(|e| normalized >= e) && conditions_hold(&t.conditions, params)
            });
            if let Some(t) = pick {
                consumed.extend(t.conditions.iter().filter(|(_, test)| matches!(test, Test::Triggered)).map(|(p, _)| *p));
                let (to, duration) = (t.to, t.duration);
                start_transition(def, li, layer, to, duration);
                out.transitions.push((li, from, to));
            }
        }
        // Weight of the layer.
        let target = layer_target_weight(layer_def, params);
        layer.weight = if layer_def.fade > 0.0 {
            let step = dt / layer_def.fade;
            layer.weight + (target - layer.weight).clamp(-step, step)
        } else {
            target
        };
        // Cross-fade of the states.
        let newest = layer.stack.len() - 1;
        let alpha = {
            let top = &mut layer.stack[newest];
            top.fade_elapsed += dt;
            if top.fade_in > 0.0 { (top.fade_elapsed / top.fade_in).min(1.0) } else { 1.0 }
        };
        for (i, instance) in layer.stack.iter_mut().enumerate() {
            instance.weight = if i == newest { alpha } else { instance.base_weight * (1.0 - alpha) };
        }
        if alpha >= 1.0 && newest > 0 {
            layer.stack.drain(..newest);
        }
        // Time and weights inside the states.
        for instance in &mut layer.stack {
            advance_state(def, li, instance, params, dt);
        }
    }
    for p in consumed {
        if let Some(v) = params.get_mut(p) {
            *v = ParamValue::Bool(false);
        }
    }
    clear_triggers(def, params);

    // Node weights. Override layers: flat under a single Bevy Blend node,
    // each multiplied by (1 − weight) of the Override layers above it: with
    // nested masks (full body, upper body, arm) it is the same
    // thing as a per-bone overlay.
    let override_weights: SmallVec<[f32; 8]> =
        def.layers.iter().zip(&state.layers).map(|(d, s)| if d.mode == LayerMode::Override { s.weight } else { 0.0 }).collect();
    for (li, layer_def) in def.layers.iter().enumerate() {
        let layer = &state.layers[li];
        let factor = match layer_def.mode {
            LayerMode::Override => {
                let above: f32 = override_weights[li + 1..].iter().map(|w| 1.0 - w).product();
                let own = if li == 0 { 1.0 } else { layer.weight };
                (own * above).max(if li == 0 { UNDER_OVERRIDE_FLOOR } else { 0.0 })
            }
            LayerMode::Additive => layer.weight,
        };
        let newest = layer.stack.len().saturating_sub(1);
        for (n, instance) in layer.stack.iter().enumerate() {
            let state_def = &layer_def.states[instance.state];
            let dominant = instance.cursors.iter().enumerate().max_by(|a, b| a.1.weight.total_cmp(&b.1.weight)).map(|(k, _)| k);
            for (k, cursor) in instance.cursors.iter().enumerate() {
                let in_layer = instance.weight * cursor.weight;
                if in_layer <= 0.0 {
                    continue;
                }
                let Some(&node) = state_def.nodes.get(k) else { continue };
                let weight = in_layer * factor;
                if weight <= 0.0 {
                    continue;
                }
                out.nodes[node as usize] = (weight, cursor.time);
                out.contributions.push(Contribution {
                    layer: li,
                    clip: state_def.motion.clips()[k],
                    node,
                    weight,
                    layer_weight: in_layer,
                    cursor: *cursor,
                    newest: n == newest,
                    dominant: dominant == Some(k),
                });
            }
        }
    }
}

fn clear_triggers(def: &MachineDef, params: &mut ParamValues) {
    for (i, (_, default)) in def.params.iter().enumerate() {
        if matches!(default, ParamValue::Trigger) {
            params[i] = ParamValue::Bool(false);
        }
    }
}

/// Advances a cursor by `delta` seconds of the clip.
pub fn advance_cursor(cursor: &mut ClipCursor, clip: &ClipRt, delta: f32) {
    cursor.prev = cursor.time;
    cursor.wraps = 0;
    let mut t = cursor.time + delta;
    if clip.looping {
        while t >= clip.duration {
            t -= clip.duration;
            cursor.wraps += 1;
        }
        while t < 0.0 {
            t += clip.duration;
        }
    } else {
        t = t.clamp(0.0, clip.duration);
    }
    cursor.time = t;
}

fn advance_state(def: &MachineDef, layer: usize, instance: &mut StateInstance, params: &ParamValues, dt: f32) {
    let state = &def.layers[layer].states[instance.state];
    let speed = state.speed * state.speed_param.map_or(1.0, |p| float(params, p));
    let dt = dt * speed.max(0.0);
    instance.time += dt;
    match &state.motion {
        MotionRt::Clip(c) => {
            let clip = &def.clips[*c];
            let cursor = &mut instance.cursors[0];
            cursor.weight = 1.0;
            let delta = dt * clip.speed;
            advance_cursor(cursor, clip, delta);
            instance.phase += delta / clip.duration;
        }
        MotionRt::Blend1D { param, positions, clips } => {
            let weights = weights_1d(positions, float(params, *param));
            sync_blend(def, instance, clips, &weights, dt);
        }
        MotionRt::Blend2D { x, y, space, clips } => {
            let weights = space.weights(Vec2::new(float(params, *x), float(params, *y)));
            sync_blend(def, instance, clips, &weights, dt);
        }
    }
}

/// Blend space: a single phase for all clips, which advances with the weighted
/// average of their cycle speeds. Clips stay aligned (steps
/// land together) even if they last differently.
fn sync_blend(def: &MachineDef, instance: &mut StateInstance, clips: &[usize], weights: &crate::blend::Weights, dt: f32) {
    let rate: f32 = weights.iter().map(|&(i, w)| w * def.clips[clips[i]].speed / def.clips[clips[i]].duration).sum();
    let previous = instance.phase;
    instance.phase += dt * rate;
    for (k, cursor) in instance.cursors.iter_mut().enumerate() {
        let clip = &def.clips[clips[k]];
        cursor.weight = weights.iter().filter(|(i, _)| *i == k).map(|(_, w)| *w).sum();
        cursor.prev = cursor.time;
        if clip.looping {
            cursor.time = instance.phase.fract() * clip.duration;
            cursor.wraps = (instance.phase.floor() - previous.floor()).max(0.0) as u32;
        } else {
            cursor.time = instance.phase.clamp(0.0, 1.0) * clip.duration;
            cursor.wraps = 0;
        }
    }
}

/// The events of a clip passed between `prev` and `time` (with full loops).
pub fn crossed_events<'a>(clip: &'a ClipRt, cursor: &ClipCursor) -> impl Iterator<Item = &'a EventRt> + 'a {
    let (prev, time, wraps) = (cursor.prev, cursor.time, cursor.wraps);
    clip.events.iter().filter(move |e| {
        if wraps == 0 {
            // At the first update (prev = time = 0) the event at 0 counts.
            (e.time > prev || (prev == 0.0 && e.time == 0.0 && time > 0.0)) && e.time <= time
        } else {
            // From the previous position to the end, then from the start to now.
            e.time > prev || e.time <= time
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::animation::*;

    fn def() -> (AnimGraphDef, Vec<f32>) {
        let clip = |name: &str, looping: bool| ClipDef { name: name.into(), source: format!("m.glb#{name}"), looping, ..Default::default() };
        let mut walk = clip("walk", true);
        walk.events = vec![EventDef { time: 0.1, name: "step".into(), sound: String::new() }];
        let def = AnimGraphDef {
            model: "m.glb".into(),
            parameters: vec![
                ParamDef { name: "speed".into(), default: ParamValue::Float(0.0) },
                ParamDef { name: "jump".into(), default: ParamValue::Trigger },
                ParamDef { name: "wave".into(), default: ParamValue::Bool(false) },
            ],
            clips: vec![clip("idle", true), walk, clip("run", true), clip("jump", false), clip("wave", true)],
            layers: vec![
                LayerDef {
                    name: "Base".into(),
                    default_state: "Move".into(),
                    states: vec![
                        StateDef {
                            name: "Move".into(),
                            motion: Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.0, "walk".into()), (4.0, "run".into())] },
                            ..Default::default()
                        },
                        StateDef { name: "Jump".into(), motion: Motion::Clip("jump".into()), ..Default::default() },
                    ],
                    transitions: vec![
                        TransitionDef { from: "Move".into(), to: "Jump".into(), when: vec![Condition { param: "jump".into(), test: Test::Triggered }], duration: 0.2, ..Default::default() },
                        TransitionDef { from: "Jump".into(), to: "Move".into(), exit_time: Some(0.9), duration: 0.2, ..Default::default() },
                    ],
                    ..Default::default()
                },
                LayerDef {
                    name: "Upper".into(),
                    weight_param: "wave".into(),
                    fade: 0.5,
                    mask: vec!["spine".into()],
                    default_state: "Wave".into(),
                    states: vec![StateDef { name: "Wave".into(), motion: Motion::Clip("wave".into()), ..Default::default() }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(def.validate().is_empty(), "{:?}", def.validate());
        (def, vec![2.0, 1.0, 0.5, 1.0, 2.0])
    }

    fn machine() -> MachineDef {
        let (def, durations) = def();
        let mut m = MachineDef::from_def(&def, &durations);
        // Nodes: Move (3 clips) = 0..3, Jump = 3, Wave = 4.
        m.layers[0].states[0].nodes = vec![0, 1, 2];
        m.layers[0].states[1].nodes = vec![3];
        m.layers[1].states[0].nodes = vec![4];
        m.node_count = 5;
        m
    }

    #[test]
    fn blend_space_in_phase() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        p[0] = ParamValue::Float(2.5); // halfway between walk (1 s) and run (0.5 s)
        update(&m, &mut s, &mut p, 0.25, &mut out);
        let (ww, tw) = out.nodes[1];
        let (wr, tr) = out.nodes[2];
        assert!((ww - 0.5).abs() < 1e-4 && (wr - 0.5).abs() < 1e-4, "{:?}", out.nodes);
        // Mean cycle speed: 0.5/1 + 0.5/0.5 = 1.5 cycles/s → phase 0.375.
        assert!((tw / 1.0 - tr / 0.5).abs() < 1e-4, "same fraction of the cycle: {tw} {tr}");
        assert!((tw - 0.375).abs() < 1e-4);
    }

    #[test]
    fn trigger_transition_and_exit() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        p[1] = ParamValue::Bool(true);
        update(&m, &mut s, &mut p, 0.1, &mut out);
        assert_eq!(out.transitions, vec![(0, 0, 1)]);
        assert_eq!(p[1], ParamValue::Bool(false), "trigger consumed");
        // Halfway through the blend the two states share the weight.
        assert!((s.layers[0].stack[1].weight - 0.5).abs() < 1e-4);
        assert!((s.layers[0].stack[0].weight - 0.5).abs() < 1e-4);
        update(&m, &mut s, &mut p, 0.1, &mut out);
        assert_eq!(s.layers[0].stack.len(), 1, "blend finished");
        // The jump (1 s, no loop) goes back to Move after 90%.
        for _ in 0..6 {
            update(&m, &mut s, &mut p, 0.1, &mut out);
        }
        assert_eq!(s.current(0).unwrap().state, 1);
        // Transitions are checked at the start of the update: not at 0.8,
        // yes after the step that goes past 90%.
        update(&m, &mut s, &mut p, 0.2, &mut out);
        assert!(out.transitions.is_empty());
        update(&m, &mut s, &mut p, 0.01, &mut out);
        assert_eq!(out.transitions, vec![(0, 1, 0)]);
    }

    #[test]
    fn unused_trigger_turns_off() {
        let m = machine();
        let mut s = MachineState::new(&m);
        s.force_state(&m, 0, 1, 0.0);
        let mut p = default_params(&m);
        p[1] = ParamValue::Bool(true);
        let mut out = FrameOutput::default();
        update(&m, &mut s, &mut p, 0.01, &mut out);
        assert_eq!(p[1], ParamValue::Bool(false));
        assert!(out.transitions.is_empty());
    }

    #[test]
    fn override_layer_nested_weights() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        p[2] = ParamValue::Bool(true);
        let mut out = FrameOutput::default();
        update(&m, &mut s, &mut p, 0.25, &mut out);
        // Layer weight 0.5 halfway through the 0.5 s blend.
        assert!((s.layers[1].weight - 0.5).abs() < 1e-4);
        let base = out.nodes[0].0; // idle
        let wave = out.nodes[4].0;
        assert!((base - 0.5).abs() < 1e-4 && (wave - 0.5).abs() < 1e-4, "{:?}", out.nodes);
        update(&m, &mut s, &mut p, 1.0, &mut out);
        assert!((out.nodes[4].0 - 1.0).abs() < 1e-4);
        assert!(out.nodes[0].0 > 0.0, "the base stays above zero for the bones outside the mask");
    }

    #[test]
    fn events_crossed_with_loop() {
        let (_, durations) = def();
        let (d, _) = def();
        let m = MachineDef::from_def(&d, &durations);
        let walk = &m.clips[1];
        let mut cursor = ClipCursor { time: 0.9, ..Default::default() };
        advance_cursor(&mut cursor, walk, 0.25); // 0.9 → 0.15 passing through 0
        assert_eq!(cursor.wraps, 1);
        assert_eq!(crossed_events(walk, &cursor).count(), 1);
        advance_cursor(&mut cursor, walk, 0.25); // 0.15 → 0.4
        assert_eq!(crossed_events(walk, &cursor).count(), 0);
    }

    #[test]
    fn preview_of_a_clip() {
        let mut m = machine();
        m.preview_nodes = vec![0, 1, 2, 3, 4];
        let mut s = MachineState::new(&m);
        s.preview = Some((3, ClipCursor::default()));
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        update(&m, &mut s, &mut p, 2.0, &mut out);
        assert_eq!(out.nodes[3], (1.0, 1.0), "a clip without loop stops at the end");
        assert_eq!(out.contributions.len(), 1);
    }
}
