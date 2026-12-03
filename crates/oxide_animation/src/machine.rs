//! La macchina a stati, senza Bevy: parametri, transizioni, dissolvenze,
//! blend space e tempi delle clip. Il risultato di un aggiornamento è il peso
//! e il tempo di ogni nodo del grafo di Bevy, più i dati per eventi e root
//! motion.
//!
//! Dissolvenze: ogni layer tiene gli stati attivi in una pila, l'ultimo è
//! quello corrente. Quando parte una transizione, i pesi del momento degli
//! stati già attivi diventano la loro base e scendono insieme come
//! `base × (1 − α)`, mentre lo stato nuovo sale come `α` (lineare nel tempo
//! della transizione). Così una transizione che ne interrompe un'altra parte
//! dalla posa che si vede, senza salti.

use crate::blend::{BlendSpace2D, weights_1d};
use bevy::math::Vec2;
use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, LayerMode, Motion, ParamValue, Test};
use smallvec::SmallVec;

/// Peso minimo dei layer sotto un layer `Override` a peso pieno: con peso zero
/// Bevy salterebbe le loro clip anche sulle ossa fuori dalla maschera.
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
    /// Il nodo del grafo per ogni clip di `motion`, nello stesso ordine.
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

/// La parte della definizione che serve alla macchina, con i nomi risolti in
/// indici. I nodi del grafo li assegna chi costruisce l'`AnimationGraph`.
#[derive(Clone, Debug, Default)]
pub struct MachineDef {
    pub params: Vec<(String, ParamValue)>,
    pub clips: Vec<ClipRt>,
    pub layers: Vec<LayerRt>,
    /// Il nodo "anteprima" di ogni clip (peso pieno, nessuna maschera).
    pub preview_nodes: Vec<u32>,
    /// Numero di nodi del grafo (indici validi `0..node_count`).
    pub node_count: usize,
}

impl MachineDef {
    /// Risolve i nomi. `durations` sono le durate delle clip, nell'ordine di
    /// `def.clips`. La definizione deve essere valida (`validate` vuoto).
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

/// Valori correnti dei parametri, allineati a `MachineDef::params`. Per i
/// `Trigger` il valore è `Bool(acceso)`.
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

/// Posizione nel tempo di una clip dentro uno stato.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipCursor {
    /// Secondi nella clip, dopo l'aggiornamento.
    pub time: f32,
    /// Secondi nella clip prima dell'aggiornamento.
    pub prev: f32,
    /// Quante volte la clip è ripartita da capo in questo aggiornamento.
    pub wraps: u32,
    /// Peso dentro lo stato (blend space).
    pub weight: f32,
}

#[derive(Clone, Debug)]
pub struct StateInstance {
    pub state: usize,
    /// Secondi nello stato.
    pub time: f32,
    /// Cicli percorsi (frazione = posizione nel ciclo).
    pub phase: f32,
    pub fade_in: f32,
    pub fade_elapsed: f32,
    /// Peso all'inizio dell'ultima transizione (per chi sta uscendo).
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

    /// Frazione del ciclo (0–1): per le clip che non ripartono resta a 1.
    pub fn normalized(&self, def: &MachineDef, layer: usize) -> f32 {
        let state = &def.layers[layer].states[self.state];
        let looping = state.motion.clips().iter().all(|&c| def.clips[c].looping);
        if looping { self.phase.fract() } else { self.phase.clamp(0.0, 1.0) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct LayerState {
    /// Stati attivi; l'ultimo è il corrente.
    pub stack: Vec<StateInstance>,
    /// Peso effettivo del layer (segue quello voluto con `fade`).
    pub weight: f32,
}

/// Lo stato di una macchina per un'entità.
#[derive(Clone, Debug, Default)]
pub struct MachineState {
    pub layers: Vec<LayerState>,
    /// Anteprima di una sola clip: (clip, cursore).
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

    /// Passa subito a uno stato (editor, gioco), con una dissolvenza.
    pub fn force_state(&mut self, def: &MachineDef, layer: usize, state: usize, duration: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            start_transition(def, layer, l, state, duration);
        }
    }
}

/// Contributo di una clip in un aggiornamento: per eventi e root motion.
#[derive(Clone, Copy, Debug)]
pub struct Contribution {
    pub layer: usize,
    pub clip: usize,
    pub node: u32,
    /// Peso finale del nodo (quello dato a Bevy).
    pub weight: f32,
    /// Peso dentro il layer (somma 1 sugli stati e sulle clip del layer).
    pub layer_weight: f32,
    pub cursor: ClipCursor,
    /// Lo stato è il corrente del layer (non uno in uscita).
    pub newest: bool,
    /// La clip più pesante del suo stato (in un blend space, una sola).
    pub dominant: bool,
}

impl Contribution {
    /// Gli eventi scattano dalla clip dominante di ogni stato: subito per lo
    /// stato corrente, finché pesa almeno metà per quelli in uscita. Così due
    /// clip di un blend space non doppiano i passi.
    pub fn fires_events(&self) -> bool {
        self.dominant && (self.newest || self.layer_weight >= 0.5)
    }
}

/// L'uscita di un aggiornamento.
#[derive(Clone, Debug, Default)]
pub struct FrameOutput {
    /// Peso e tempo di ogni nodo del grafo (peso 0 = spento).
    pub nodes: Vec<(f32, f32)>,
    pub contributions: Vec<Contribution>,
    /// Transizioni partite: (layer, da, a).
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

/// Avanza la macchina di `dt` secondi. I `Trigger` si spengono alla fine.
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
        // Transizioni dallo stato corrente, in ordine.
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
        // Peso del layer.
        let target = layer_target_weight(layer_def, params);
        layer.weight = if layer_def.fade > 0.0 {
            let step = dt / layer_def.fade;
            layer.weight + (target - layer.weight).clamp(-step, step)
        } else {
            target
        };
        // Dissolvenza degli stati.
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
        // Tempo e pesi dentro gli stati.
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

    // Pesi dei nodi. Layer Override: piatti sotto un solo nodo Blend di Bevy,
    // ognuno moltiplicato per (1 − peso) dei layer Override sopra di lui: con
    // le maschere annidate (corpo intero, parte superiore, braccio) è la stessa
    // cosa di una sovrapposizione per osso.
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

/// Avanza un cursore di `delta` secondi della clip.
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

/// Blend space: una sola fase per tutte le clip, che avanza con la media
/// pesata delle loro velocità di ciclo. Le clip restano allineate (i passi
/// cadono insieme) anche se durano diversamente.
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

/// Gli eventi di una clip passati fra `prev` e `time` (con i giri completi).
pub fn crossed_events<'a>(clip: &'a ClipRt, cursor: &ClipCursor) -> impl Iterator<Item = &'a EventRt> + 'a {
    let (prev, time, wraps) = (cursor.prev, cursor.time, cursor.wraps);
    clip.events.iter().filter(move |e| {
        if wraps == 0 {
            // Al primo aggiornamento (prev = time = 0) l'evento a 0 conta.
            (e.time > prev || (prev == 0.0 && e.time == 0.0 && time > 0.0)) && e.time <= time
        } else {
            // Dalla posizione di prima alla fine, poi dall'inizio a ora.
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
        // Nodi: Move (3 clip) = 0..3, Jump = 3, Wave = 4.
        m.layers[0].states[0].nodes = vec![0, 1, 2];
        m.layers[0].states[1].nodes = vec![3];
        m.layers[1].states[0].nodes = vec![4];
        m.node_count = 5;
        m
    }

    #[test]
    fn blend_space_in_fase() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        p[0] = ParamValue::Float(2.5); // a metà fra walk (1 s) e run (0,5 s)
        update(&m, &mut s, &mut p, 0.25, &mut out);
        let (ww, tw) = out.nodes[1];
        let (wr, tr) = out.nodes[2];
        assert!((ww - 0.5).abs() < 1e-4 && (wr - 0.5).abs() < 1e-4, "{:?}", out.nodes);
        // Velocità di ciclo media: 0,5/1 + 0,5/0,5 = 1,5 cicli/s → fase 0,375.
        assert!((tw / 1.0 - tr / 0.5).abs() < 1e-4, "stessa frazione del ciclo: {tw} {tr}");
        assert!((tw - 0.375).abs() < 1e-4);
    }

    #[test]
    fn trigger_transizione_e_uscita() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        p[1] = ParamValue::Bool(true);
        update(&m, &mut s, &mut p, 0.1, &mut out);
        assert_eq!(out.transitions, vec![(0, 0, 1)]);
        assert_eq!(p[1], ParamValue::Bool(false), "trigger consumato");
        // A metà dissolvenza i due stati si dividono il peso.
        assert!((s.layers[0].stack[1].weight - 0.5).abs() < 1e-4);
        assert!((s.layers[0].stack[0].weight - 0.5).abs() < 1e-4);
        update(&m, &mut s, &mut p, 0.1, &mut out);
        assert_eq!(s.layers[0].stack.len(), 1, "dissolvenza finita");
        // Il salto (1 s, senza loop) torna a Move dopo il 90%.
        for _ in 0..6 {
            update(&m, &mut s, &mut p, 0.1, &mut out);
        }
        assert_eq!(s.current(0).unwrap().state, 1);
        // Le transizioni si controllano all'inizio dell'aggiornamento: a 0,8 no,
        // dopo il passo che porta oltre il 90% sì.
        update(&m, &mut s, &mut p, 0.2, &mut out);
        assert!(out.transitions.is_empty());
        update(&m, &mut s, &mut p, 0.01, &mut out);
        assert_eq!(out.transitions, vec![(0, 1, 0)]);
    }

    #[test]
    fn trigger_non_usato_si_spegne() {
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
    fn layer_override_pesi_annidati() {
        let m = machine();
        let mut s = MachineState::new(&m);
        let mut p = default_params(&m);
        p[2] = ParamValue::Bool(true);
        let mut out = FrameOutput::default();
        update(&m, &mut s, &mut p, 0.25, &mut out);
        // Peso del layer a 0,5 dopo metà della dissolvenza di 0,5 s.
        assert!((s.layers[1].weight - 0.5).abs() < 1e-4);
        let base = out.nodes[0].0; // idle
        let wave = out.nodes[4].0;
        assert!((base - 0.5).abs() < 1e-4 && (wave - 0.5).abs() < 1e-4, "{:?}", out.nodes);
        update(&m, &mut s, &mut p, 1.0, &mut out);
        assert!((out.nodes[4].0 - 1.0).abs() < 1e-4);
        assert!(out.nodes[0].0 > 0.0, "la base resta sopra zero per le ossa fuori dalla maschera");
    }

    #[test]
    fn eventi_attraversati_con_giro() {
        let (_, durations) = def();
        let (d, _) = def();
        let m = MachineDef::from_def(&d, &durations);
        let walk = &m.clips[1];
        let mut cursor = ClipCursor { time: 0.9, ..Default::default() };
        advance_cursor(&mut cursor, walk, 0.25); // 0,9 → 0,15 passando dallo 0
        assert_eq!(cursor.wraps, 1);
        assert_eq!(crossed_events(walk, &cursor).count(), 1);
        advance_cursor(&mut cursor, walk, 0.25); // 0,15 → 0,4
        assert_eq!(crossed_events(walk, &cursor).count(), 0);
    }

    #[test]
    fn anteprima_di_una_clip() {
        let mut m = machine();
        m.preview_nodes = vec![0, 1, 2, 3, 4];
        let mut s = MachineState::new(&m);
        s.preview = Some((3, ClipCursor::default()));
        let mut p = default_params(&m);
        let mut out = FrameOutput::default();
        update(&m, &mut s, &mut p, 2.0, &mut out);
        assert_eq!(out.nodes[3], (1.0, 1.0), "clip senza loop ferma alla fine");
        assert_eq!(out.contributions.len(), 1);
    }
}
