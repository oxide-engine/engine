//! Animation: the format of the state machines (`.oxanim`, RON) and the game's
//! BRP methods (`oxide_animation`). See `docs/animation.md`.
//!
//! The types live here, not in the runtime crate, because the `.oxanim` file is
//! also read by the editor (Asset Editor, Animation panel) and by the asset
//! database (glTF dependencies), which do not link Bevy.
//!
//! ```ron
//! (
//!     model: "characters/mannequin/UAL1_Standard_RM.glb",
//!     root_bone: "root",
//!     parameters: [
//!         (name: "speed", default: Float(0.0)),
//!         (name: "jump", default: Trigger),
//!     ],
//!     clips: [
//!         (name: "idle", source: "characters/mannequin/UAL1_Standard_RM.glb#Idle_Loop"),
//!         (name: "walk", source: "characters/mannequin/UAL1_Standard_RM.glb#Walk_Loop",
//!          events: [(time: 0.1, name: "footstep", sound: "audio/step.wav")]),
//!     ],
//!     layers: [(
//!         name: "Base",
//!         default_state: "Locomotion",
//!         states: [
//!             (name: "Locomotion", motion: BlendSpace1D(param: "speed", points: [(0.0, "idle"), (1.0, "walk")])),
//!             (name: "Jump", motion: Clip("jump")),
//!         ],
//!         transitions: [
//!             (from: "Locomotion", to: "Jump", when: [(param: "jump", test: Triggered)], duration: 0.1),
//!             (from: "Jump", to: "Locomotion", exit_time: Some(0.9), duration: 0.25),
//!         ],
//!     )],
//! )
//! ```

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Extension of the state machine files.
pub const GRAPH_EXTENSION: &str = "oxanim";
/// Path of the component an entity uses to run a state machine.
pub const ANIMATOR: &str = "oxide_animation::animator::Animator";
/// The `from` state of a transition that starts from any state.
pub const ANY_STATE: &str = "*";

pub mod methods {
    /// No parameters. Replies with [`super::AnimatorList`]: the entities
    /// animated by the scene, with current state and parameters.
    pub const LIST: &str = "oxide.animation.list";
    /// Parameters: [`super::EntityRef`]. Replies with [`super::AnimatorState`].
    pub const INSPECT: &str = "oxide.animation.inspect";
    /// Parameters: [`super::SetParam`]. Changes a parameter of an entity.
    pub const SET_PARAM: &str = "oxide.animation.set_param";
    /// Parameters: [`super::GraphRef`]. Replies with [`super::GraphInfo`]:
    /// definition, errors, resolved clips and bones of the model.
    pub const GRAPH: &str = "oxide.animation.graph";
    /// Parameters: [`super::SaveGraph`]. Writes the definition into the Content
    /// (RON); the game hot-reloads it.
    pub const SAVE_GRAPH: &str = "oxide.animation.save_graph";
    /// Parameters: [`super::PreviewOpen`]. Prepares the Asset Editor preview:
    /// the model in a studio outside the scene, filmed by a camera that
    /// renders into an image.
    pub const PREVIEW_OPEN: &str = "oxide.animation.preview.open";
    /// Parameters: [`super::PreviewControl`]. Clip, time, play/pause, loop,
    /// parameters, framing.
    pub const PREVIEW_SET: &str = "oxide.animation.preview.set";
    /// No parameters. Replies with [`super::PreviewFrame`]: the state of the
    /// preview and where to read the latest image. The studio renders only
    /// while someone calls this method.
    pub const PREVIEW_FRAME: &str = "oxide.animation.preview.frame";
    /// No parameters. Removes the preview studio.
    pub const PREVIEW_CLOSE: &str = "oxide.animation.preview.close";
}

// ---------------------------------------------------------------------------
// The `.oxanim` file

/// An animation state machine: clips, parameters and layers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AnimGraphDef {
    /// glTF in the Content with the model: reference skeleton (masks,
    /// retarget) and preview model.
    pub model: String,
    /// Name of the root motion bone (usually the root of the skeleton).
    /// Empty: no root motion; the bone is left untouched.
    pub root_bone: String,
    pub parameters: Vec<ParamDef>,
    pub clips: Vec<ClipDef>,
    /// In order: layers after the first one override (`Override`) or add to
    /// (`Additive`) the ones before.
    pub layers: Vec<LayerDef>,
}

/// A parameter the game uses to drive the machine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParamDef {
    pub name: String,
    #[serde(default)]
    pub default: ParamValue,
}

/// Value of a parameter. `Trigger` lasts for a single update: the first
/// transition that uses it consumes it, otherwise it switches off by itself.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum ParamValue {
    Float(f32),
    Bool(bool),
    Trigger,
}

impl Default for ParamValue {
    fn default() -> Self {
        Self::Float(0.0)
    }
}

impl ParamValue {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Float(_) => "float",
            Self::Bool(_) => "bool",
            Self::Trigger => "trigger",
        }
    }
}

/// A clip used by the machine, taken from a glTF in the Content.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ClipDef {
    /// Name by which states and blend spaces use it.
    pub name: String,
    /// `path.glb#AnimationName` (or `#3`, the index).
    pub source: String,
    pub looping: bool,
    /// Playback speed (1 = the speed of the file).
    pub speed: f32,
    /// The movement of this clip's root bone moves the entity (root
    /// motion). Without it, the clip stays in place.
    pub root_motion: bool,
    /// The clip comes from a humanoid skeleton different from the model's:
    /// it is converted (retargeted) on load.
    pub retarget: bool,
    /// Events (notifies) at times of the clip: steps, hits, sounds.
    pub events: Vec<EventDef>,
    /// Values that go with the clip (how much a foot is planted, how open a
    /// hand is): blended like the pose, read by the game and by the weights of
    /// the graph.
    pub curves: Vec<CurveDef>,
}

impl Default for ClipDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            source: String::new(),
            looping: true,
            speed: 1.0,
            root_motion: false,
            retarget: false,
            events: Vec::new(),
            curves: Vec::new(),
        }
    }
}

impl ClipDef {
    /// (glTF, animation) of `source`.
    pub fn source_parts(&self) -> Option<(&str, &str)> {
        let (file, clip) = self.source.rsplit_once('#')?;
        (!file.is_empty() && !clip.is_empty()).then_some((file, clip))
    }
}

/// An event at a time of the clip.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EventDef {
    /// Seconds from the start of the clip.
    pub time: f32,
    pub name: String,
    /// Sound in the Content to play at the character's position (empty:
    /// none). Volume and bus are the defaults (`SFX`).
    pub sound: String,
}

/// A curve of a clip. Clips that name the same curve blend their values; one
/// without it counts as zero.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CurveDef {
    pub name: String,
    /// (second, value), in order of time: straight lines between them.
    pub keys: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum LayerMode {
    /// Replaces the pose of the layers below (on the bones of the mask), with
    /// the weight of the layer.
    #[default]
    Override,
    /// Adds the difference between the clip and its reference pose.
    Additive,
}

/// A layer: a state machine that animates all the bones or only those of
/// the mask.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LayerDef {
    pub name: String,
    pub mode: LayerMode,
    pub weight: f32,
    /// What multiplies the weight: a parameter (`Float` between 0 and 1, or
    /// `Bool`) or a curve of the clips. Empty: nothing.
    pub weight_param: String,
    /// Seconds to follow a change of weight (0 = immediately).
    pub fade: f32,
    /// Bones (with all descendants) animated by the layer; empty = all.
    pub mask: Vec<String>,
    /// Bones (with descendants) removed from the mask.
    pub mask_exclude: Vec<String>,
    /// `Additive` only: the reference pose, clip and second. Empty: the first
    /// frame of each clip.
    pub reference: Option<(String, f32)>,
    pub default_state: String,
    pub states: Vec<StateDef>,
    /// Evaluated in order: the first one whose conditions are all true fires.
    pub transitions: Vec<TransitionDef>,
}

impl Default for LayerDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            mode: LayerMode::Override,
            weight: 1.0,
            weight_param: String::new(),
            fade: 0.2,
            mask: Vec::new(),
            mask_exclude: Vec::new(),
            reference: None,
            default_state: String::new(),
            states: Vec::new(),
            transitions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StateDef {
    pub name: String,
    pub motion: Motion,
    /// Speed of the state (multiplies that of the clips).
    pub speed: f32,
    /// `Float` parameter that multiplies the speed (empty: none).
    pub speed_param: String,
    /// Group of synchronization (empty: none). The clips of a group share one
    /// phase wherever they are, also in different layers: their steps land
    /// together, and a state enters where the others of the group are.
    pub sync: String,
}

impl Default for StateDef {
    fn default() -> Self {
        Self { name: String::new(), motion: Motion::Clip(String::new()), speed: 1.0, speed_param: String::new(), sync: String::new() }
    }
}

/// What a state plays.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Motion {
    Clip(String),
    /// Clips laid out on an axis: weighs the two nearest to the parameter value.
    /// Looping clips stay in phase (same fraction of the cycle).
    BlendSpace1D { param: String, points: Vec<(f32, String)> },
    /// Clips on a plane: Delaunay triangulation and barycentric weights; outside
    /// the covered plane the nearest point of the border applies.
    BlendSpace2D { x: String, y: String, points: Vec<((f32, f32), String)> },
}

impl Motion {
    /// The clips used, in order.
    pub fn clips(&self) -> Vec<&str> {
        match self {
            Self::Clip(clip) => vec![clip.as_str()],
            Self::BlendSpace1D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
            Self::BlendSpace2D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
        }
    }

    /// The parameters read.
    pub fn params(&self) -> Vec<&str> {
        match self {
            Self::Clip(_) => Vec::new(),
            Self::BlendSpace1D { param, .. } => vec![param.as_str()],
            Self::BlendSpace2D { x, y, .. } => vec![x.as_str(), y.as_str()],
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Clip(_) => "clip",
            Self::BlendSpace1D { .. } => "blend_space_1d",
            Self::BlendSpace2D { .. } => "blend_space_2d",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TransitionDef {
    /// Starting state, or [`ANY_STATE`].
    pub from: String,
    pub to: String,
    /// All true. Empty with `exit_time`: it passes at the end of the state.
    pub when: Vec<Condition>,
    /// Fraction of the cycle of the starting state (0–1) before which the
    /// transition does not fire.
    pub exit_time: Option<f32>,
    /// Seconds to go from one state to the other.
    pub duration: f32,
    pub blend: TransitionBlend,
}

impl Default for TransitionDef {
    fn default() -> Self {
        Self { from: String::new(), to: String::new(), when: Vec::new(), exit_time: None, duration: 0.2, blend: TransitionBlend::CrossFade }
    }
}

/// How a transition goes from one pose to the other.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum TransitionBlend {
    /// Both states play, one fades into the other.
    #[default]
    CrossFade,
    /// Only the new state plays: the difference from the old pose dies out,
    /// starting from the speed it had. For quick changes of movement; it costs
    /// one animation and not two.
    Inertial,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Condition {
    pub param: String,
    pub test: Test,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Test {
    IsTrue,
    IsFalse,
    Greater(f32),
    Less(f32),
    /// A `Trigger` set in this update (it consumes it).
    Triggered,
}

impl AnimGraphDef {
    pub fn param(&self, name: &str) -> Option<&ParamDef> {
        self.parameters.iter().find(|p| p.name == name)
    }

    pub fn clip(&self, name: &str) -> Option<&ClipDef> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// Some clip has this curve.
    pub fn has_curve(&self, name: &str) -> bool {
        self.clips.iter().any(|clip| clip.curves.iter().any(|curve| curve.name == name))
    }

    /// The names of the curves of the clips, each one once.
    pub fn curve_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for curve in self.clips.iter().flat_map(|clip| &clip.curves) {
            if !out.contains(&curve.name) {
                out.push(curve.name.clone());
            }
        }
        out
    }

    /// The glTFs in the Content in use (model and clip sources), without duplicates.
    pub fn dependencies(&self) -> Vec<String> {
        let mut out = BTreeSet::new();
        if !self.model.is_empty() {
            out.insert(self.model.clone());
        }
        for clip in &self.clips {
            if let Some((file, _)) = clip.source_parts() {
                out.insert(file.to_owned());
            }
        }
        out.into_iter().collect()
    }

    /// The errors of the definition (wrong names, misplaced values). A
    /// definition with errors is not used: the previous one stays.
    pub fn validate(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut seen = BTreeSet::new();
        for param in &self.parameters {
            if param.name.is_empty() {
                errors.push("a parameter has no name".to_owned());
            } else if !seen.insert(param.name.as_str()) {
                errors.push(format!("parameter \"{}\" is defined twice", param.name));
            }
        }
        let mut clip_names = BTreeSet::new();
        for clip in &self.clips {
            if clip.name.is_empty() {
                errors.push("a clip has no name".to_owned());
            } else if !clip_names.insert(clip.name.as_str()) {
                errors.push(format!("clip \"{}\" is defined twice", clip.name));
            }
            if clip.source_parts().is_none() {
                errors.push(format!("clip \"{}\": source must be \"file.glb#Animation\", not \"{}\"", clip.name, clip.source));
            }
            if !(clip.speed.is_finite() && clip.speed > 0.0) {
                errors.push(format!("clip \"{}\": speed must be greater than 0", clip.name));
            }
            if clip.events.iter().any(|e| e.name.is_empty() || !e.time.is_finite() || e.time < 0.0) {
                errors.push(format!("clip \"{}\": every event needs a name and a time >= 0", clip.name));
            }
            for curve in &clip.curves {
                if curve.name.is_empty() || curve.keys.is_empty() {
                    errors.push(format!("clip \"{}\": every curve needs a name and at least one key", clip.name));
                } else if self.param(&curve.name).is_some() {
                    errors.push(format!("curve \"{}\" of clip \"{}\" has the name of a parameter", curve.name, clip.name));
                }
                if curve.keys.iter().any(|(t, v)| !t.is_finite() || !v.is_finite()) || curve.keys.windows(2).any(|k| k[1].0 <= k[0].0) {
                    errors.push(format!("curve \"{}\" of clip \"{}\": the keys must be in order of time", curve.name, clip.name));
                }
            }
        }
        if self.layers.is_empty() {
            errors.push("the graph has no layers".to_owned());
        }
        if self.layers.len() > 32 {
            errors.push("at most 32 layers".to_owned());
        }
        let param_kind = |name: &str| self.param(name).map(|p| p.default);
        let mut layer_names = BTreeSet::new();
        for layer in &self.layers {
            let at = |what: String| format!("layer \"{}\": {what}", layer.name);
            if !layer_names.insert(layer.name.as_str()) {
                errors.push(at("the name is used twice".to_owned()));
            }
            if !layer.weight_param.is_empty()
                && !self.has_curve(&layer.weight_param)
                && matches!(param_kind(&layer.weight_param), None | Some(ParamValue::Trigger))
            {
                errors.push(at(format!("weight_param \"{}\" is neither a Float or Bool parameter nor a curve", layer.weight_param)));
            }
            if let Some((clip, _)) = &layer.reference
                && !clip_names.contains(clip.as_str())
            {
                errors.push(at(format!("reference clip \"{clip}\" does not exist")));
            }
            let mut states = BTreeSet::new();
            for state in &layer.states {
                if !states.insert(state.name.as_str()) || state.name == ANY_STATE || state.name.is_empty() {
                    errors.push(at(format!("invalid or repeated state name \"{}\"", state.name)));
                }
                for clip in state.motion.clips() {
                    if !clip_names.contains(clip) {
                        errors.push(at(format!("state \"{}\" uses the unknown clip \"{clip}\"", state.name)));
                    }
                }
                for param in state.motion.params() {
                    if !matches!(param_kind(param), Some(ParamValue::Float(_))) {
                        errors.push(at(format!("state \"{}\" reads \"{param}\", which is not a Float parameter", state.name)));
                    }
                }
                if !state.speed_param.is_empty() && !matches!(param_kind(&state.speed_param), Some(ParamValue::Float(_))) {
                    errors.push(at(format!("state \"{}\": speed_param \"{}\" is not a Float parameter", state.name, state.speed_param)));
                }
                match &state.motion {
                    Motion::Clip(_) => {}
                    Motion::BlendSpace1D { points, .. } => {
                        if points.is_empty() {
                            errors.push(at(format!("state \"{}\": the blend space has no points", state.name)));
                        }
                    }
                    Motion::BlendSpace2D { points, .. } => {
                        if points.is_empty() {
                            errors.push(at(format!("state \"{}\": the blend space has no points", state.name)));
                        }
                    }
                }
            }
            if layer.states.is_empty() {
                errors.push(at("no states".to_owned()));
            } else if !states.contains(layer.default_state.as_str()) {
                errors.push(at(format!("default_state \"{}\" does not exist", layer.default_state)));
            }
            for transition in &layer.transitions {
                if transition.from != ANY_STATE && !states.contains(transition.from.as_str()) {
                    errors.push(at(format!("transition from the unknown state \"{}\"", transition.from)));
                }
                if !states.contains(transition.to.as_str()) {
                    errors.push(at(format!("transition to the unknown state \"{}\"", transition.to)));
                }
                if !(transition.duration.is_finite() && transition.duration >= 0.0) {
                    errors.push(at(format!("transition {} → {}: duration must be >= 0", transition.from, transition.to)));
                }
                if transition.when.is_empty() && transition.exit_time.is_none() {
                    errors.push(at(format!("transition {} → {} has neither conditions nor exit_time", transition.from, transition.to)));
                }
                for condition in &transition.when {
                    let kind = param_kind(&condition.param);
                    let ok = match (condition.test, kind) {
                        (_, None) => false,
                        (Test::Triggered, Some(ParamValue::Trigger)) => true,
                        (Test::IsTrue | Test::IsFalse, Some(ParamValue::Bool(_))) => true,
                        (Test::Greater(_) | Test::Less(_), Some(ParamValue::Float(_))) => true,
                        _ => false,
                    };
                    if !ok {
                        errors.push(at(format!(
                            "transition {} → {}: test {:?} does not fit parameter \"{}\"",
                            transition.from, transition.to, condition.test, condition.param
                        )));
                    }
                }
            }
        }
        errors
    }
}

/// The quoted strings that end in `.glb`/`.gltf` (before an optional `#`):
/// the dependencies of an `.oxanim` for those who do not want to read the
/// RON (the asset database).
pub fn scan_dependencies(text: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    for (index, part) in text.split('"').enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let file = part.split('#').next().unwrap_or(part);
        let lower = file.to_ascii_lowercase();
        if lower.ends_with(".glb") || lower.ends_with(".gltf") {
            out.insert(file.to_owned());
        }
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// BRP

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityRef {
    pub entity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphRef {
    /// Path of the `.oxanim` in the Content.
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetParam {
    pub entity: u64,
    pub name: String,
    /// Number for `Float`, boolean for `Bool` and `Trigger` (true sets it).
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveGraph {
    pub path: String,
    pub graph: AnimGraphDef,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorList {
    pub animators: Vec<AnimatorRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorRow {
    pub entity: u64,
    pub name: String,
    pub graph: String,
    /// Current state of each layer.
    pub states: Vec<String>,
    pub error: Option<String>,
}

/// The state of an animated entity (Animation panel, preview).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimatorState {
    pub entity: u64,
    pub name: String,
    pub graph: String,
    /// The graph is ready (definition, model and clips loaded).
    pub ready: bool,
    pub error: Option<String>,
    pub paused: bool,
    pub speed: f32,
    pub root_motion: String,
    pub params: Vec<ParamState>,
    pub layers: Vec<LayerState>,
    /// The curves of the clips that play, with their value.
    pub curves: Vec<(String, f32)>,
    /// Latest events (notifies), the most recent last.
    pub events: Vec<String>,
    /// Root motion displacement in the last update (m/s, world).
    pub root_velocity: [f32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParamState {
    pub name: String,
    /// `float`, `bool`, `trigger`.
    pub kind: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayerState {
    pub name: String,
    pub mode: String,
    /// How much it counts in the final pose.
    pub weight: f32,
    pub state: String,
    /// Seconds in the current state.
    pub state_time: f32,
    /// Fraction of the cycle of the current state.
    pub normalized_time: f32,
    /// States fading out, with their weight.
    pub fading: Vec<(String, f32)>,
    /// The contributing clips: name, weight, time, duration.
    pub clips: Vec<ClipState>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipState {
    pub clip: String,
    pub weight: f32,
    pub time: f32,
    pub duration: f32,
}

/// Response of [`methods::GRAPH`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphInfo {
    pub path: String,
    /// `None` if the file cannot be read as RON.
    pub graph: Option<AnimGraphDef>,
    /// Errors of reading, validation and clip loading.
    pub errors: Vec<String>,
    pub ready: bool,
    pub clips: Vec<ClipInfo>,
    /// The bones of the model, in hierarchy order (name, index of the parent).
    pub bones: Vec<(String, Option<usize>)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClipInfo {
    pub name: String,
    pub source: String,
    pub duration: f32,
    pub looping: bool,
    pub root_motion: bool,
    pub retargeted: bool,
    /// Distance covered by the root bone in one cycle (m), if any.
    pub root_distance: f32,
    /// Memory it takes in the game.
    pub bytes: u64,
    pub events: Vec<EventDef>,
}

/// Parameters of [`methods::PREVIEW_OPEN`]: an `.oxanim`, or a glTF whose
/// clips are played as they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewOpen {
    pub graph: Option<String>,
    pub model: Option<String>,
    /// Width and height of the image in pixels (default 960×600).
    pub size: Option<[u32; 2]>,
}

/// Parameters of [`methods::PREVIEW_SET`]; absent fields stay as they were.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewControl {
    /// Plays only this clip (overrides the state machine). Empty string:
    /// back to the state machine.
    pub clip: Option<String>,
    pub playing: Option<bool>,
    pub looping: Option<bool>,
    /// Takes the clip to this second (and pauses it).
    pub time: Option<f32>,
    pub speed: Option<f32>,
    pub params: BTreeMap<String, serde_json::Value>,
    /// Framing: degrees around the character, degrees from the horizon, metres.
    pub orbit: Option<[f32; 3]>,
    /// The character stays still in the studio even with root motion.
    pub in_place: Option<bool>,
    /// Restarts (state machine from the initial state, clips from 0).
    pub restart: bool,
    /// New size of the image in pixels.
    pub size: Option<[u32; 2]>,
    pub show: Option<PreviewShow>,
    /// The bone to highlight. Empty string: none.
    pub bone: Option<String>,
}

/// What is shown in the preview (Show menu).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PreviewShow {
    pub mesh: bool,
    pub skeleton: bool,
    pub bone_names: bool,
    /// The root motion path of the clip.
    pub root_motion: bool,
}

impl Default for PreviewShow {
    fn default() -> Self {
        Self { mesh: true, skeleton: false, bone_names: false, root_motion: false }
    }
}

/// Response of [`methods::PREVIEW_FRAME`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PreviewFrame {
    pub open: bool,
    /// Number of the image: changes only when a new one arrives.
    pub frame: u64,
    pub width: u32,
    pub height: u32,
    /// The block with the BGRA image, to be read with [`crate::shared_image::read`]
    /// (empty until the first one is ready).
    pub shared: String,
    pub show: PreviewShow,
    pub bone: Option<String>,
    pub clip: Option<String>,
    pub playing: bool,
    pub looping: bool,
    pub time: f32,
    pub duration: f32,
    pub state: Option<AnimatorState>,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_from_text() {
        let text = r#"(model: "a/b.glb", clips: [(name: "x", source: "c/d.gltf#Walk"), (name: "y", source: "a/b.glb#2")], foo: "e.png")"#;
        assert_eq!(scan_dependencies(text), vec!["a/b.glb".to_owned(), "c/d.gltf".to_owned()]);
    }

    #[test]
    fn validation_finds_the_wrong_names() {
        let def = AnimGraphDef {
            model: "m.glb".into(),
            parameters: vec![ParamDef { name: "speed".into(), default: ParamValue::Float(0.0) }],
            clips: vec![ClipDef { name: "idle".into(), source: "m.glb#Idle".into(), ..Default::default() }],
            layers: vec![LayerDef {
                name: "Base".into(),
                default_state: "Idle".into(),
                states: vec![StateDef { name: "Idle".into(), motion: Motion::Clip("idle".into()), ..Default::default() }],
                transitions: vec![TransitionDef {
                    from: "Idle".into(),
                    to: "Run".into(),
                    when: vec![Condition { param: "speed".into(), test: Test::IsTrue }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let errors = def.validate();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("unknown state \"Run\""));
        assert!(errors[1].contains("does not fit parameter \"speed\""));
    }
}
