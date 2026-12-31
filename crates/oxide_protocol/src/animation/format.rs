//! The `.oxanim` file: parameters, clips, and the graph that makes the pose.
//!
//! ```ron
//! (
//!     model: "characters/mannequin/Mannequin.glb",
//!     root_bone: "root",
//!     parameters: [
//!         (name: "speed", default: Float(0.0)),
//!         (name: "jump", default: Trigger),
//!         (name: "look_at", default: Target),
//!     ],
//!     clips: [
//!         (name: "idle", source: "characters/mannequin/Mannequin.glb#Idle_Loop"),
//!         (name: "walk", source: "characters/mannequin/Mannequin.glb#Walk_Loop",
//!          events: [(time: 0.1, name: "footstep", sound: "audio/step.wav")]),
//!     ],
//!     graph: (
//!         nodes: [
//!             (name: "Body", node: StateMachine(
//!                 default_state: "Locomotion",
//!                 states: [
//!                     (name: "Locomotion", motion: BlendSpace1D(param: "speed", points: [(0.0, "idle"), (1.0, "walk")])),
//!                     (name: "Jump", motion: Clip("jump")),
//!                 ],
//!                 transitions: [
//!                     (from: "Locomotion", to: "Jump", when: [(param: "jump", test: Triggered)], duration: 0.1),
//!                     (from: "Jump", to: "Locomotion", exit_time: Some(0.9), duration: 0.25),
//!                 ],
//!             )),
//!             (name: "Feet", node: FootIk(pose: "Body")),
//!             (name: "Head", node: LookAt(pose: "Feet", target: "look_at", bones: [("neck_01", 0.4), ("Head", 0.6)])),
//!         ],
//!         output: "Head",
//!     ),
//! )
//! ```
//!
//! RON is read with `unwrap_variant_newtypes`: what is inside `StateMachine(…)`,
//! `Blend(…)` or `Some(…)` has no second pair of brackets.
//!
//! A node takes poses from other nodes **by name**. More than one node can take
//! the same pose: it is made once. A state plays a clip, a blend space or a graph
//! of its own.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The `from` state of a transition that starts from any state.
pub const ANY_STATE: &str = "*";
/// How deep graphs can be inside states inside graphs.
const MAX_DEPTH: usize = 8;

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// How a character moves: clips, parameters and the graph of its pose.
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
    /// Recorded movement that the motion matching nodes search.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub motion_sets: Vec<MotionSetDef>,
    pub graph: PoseGraph,
}

/// A parameter the game uses to drive the graph.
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
    /// A place in the world, or an object to follow: where a hand goes, what the
    /// head looks at. Until the game gives one, the nodes that use it do nothing.
    Target,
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
            Self::Target => "target",
        }
    }
}

/// A clip used by the graph, taken from a glTF in the Content.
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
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

/// Minutes of recorded movement in which motion matching looks for the next pose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MotionSetDef {
    pub name: String,
    pub clips: Vec<SetClipDef>,
    /// Where the character is going is compared at these moments ahead, in seconds.
    pub ahead: Vec<f32>,
    pub weights: SetWeights,
    /// The two feet and the hips. Empty: found by their names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub feet: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hips: String,
}

impl Default for MotionSetDef {
    fn default() -> Self {
        Self { name: String::new(), clips: Vec::new(), ahead: vec![0.33, 0.67, 1.0], weights: SetWeights::default(), feet: Vec::new(), hips: String::new() }
    }
}

/// A clip in a set, or a part of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SetClipDef {
    /// Its name in [`AnimGraphDef::clips`].
    pub clip: String,
    /// Seconds. `to` 0: up to the end.
    #[serde(skip_serializing_if = "is_default")]
    pub from: f32,
    #[serde(skip_serializing_if = "is_default")]
    pub to: f32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<SetTagDef>,
}

/// A name for a part of a clip in a set, for [`TagRule`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SetTagDef {
    /// [`TAG_NEVER`]: the search does not go there, what plays can go through.
    pub name: String,
    /// Seconds of the clip. `to` 0: up to the end.
    pub from: f32,
    pub to: f32,
}

/// The tag of the parts where the search never goes.
pub const TAG_NEVER: &str = "never";
/// How many tags a set can have, that one left out.
pub const MAX_TAGS: usize = 31;

/// How much each thing counts when two poses are compared. They are brought to the same
/// size first: 1 is a normal weight for all of them.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SetWeights {
    pub feet_position: f32,
    pub feet_velocity: f32,
    pub hips_velocity: f32,
    pub path_position: f32,
    pub path_direction: f32,
}

impl Default for SetWeights {
    fn default() -> Self {
        Self { feet_position: 0.75, feet_velocity: 1.0, hips_velocity: 1.0, path_position: 1.0, path_direction: 1.5 }
    }
}

impl SetWeights {
    pub fn all(&self) -> [f32; 5] {
        [self.feet_position, self.feet_velocity, self.hips_velocity, self.path_position, self.path_direction]
    }
}

impl MotionSetDef {
    /// The tags of its clips, each one once, [`TAG_NEVER`] left out.
    pub fn tags(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for tag in self.clips.iter().flat_map(|clip| &clip.tags) {
            if tag.name != TAG_NEVER && !out.contains(&tag.name.as_str()) {
                out.push(&tag.name);
            }
        }
        out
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

// ---------------------------------------------------------------------------
// The graph

/// Nodes that make a pose.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PoseGraph {
    pub nodes: Vec<PoseNode>,
    /// Name of the node that gives the pose of the graph.
    pub output: String,
    /// Boxes with a title around some nodes: only for who reads.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<GraphComment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GraphComment {
    pub title: String,
    pub at: (f32, f32),
    pub size: (f32, f32),
    pub color: (f32, f32, f32),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PoseNode {
    /// Unique in its graph: the other nodes take its pose by this name.
    pub name: String,
    /// Where it is drawn. `None`: the editor finds a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
    pub node: NodeKind,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum NodeKind {
    /// The model as it is in its file.
    #[default]
    RestPose,
    /// A clip or a blend space.
    Play(PlayDef),
    StateMachine(StateMachineDef),
    Blend(BlendDef),
    Additive(AdditiveDef),
    Inertialization(InertializationDef),
    /// Inside a state: the pose of a node of the main graph.
    SavedPose(SavedPoseDef),
    /// Looks in a motion set for the pose that best goes on.
    MotionMatching(MotionMatchingDef),
    TwoBoneIk(TwoBoneIkDef),
    LookAt(LookAtDef),
    FootIk(FootIkDef),
}

/// Plays a motion. `Graph` is only for states: a node of this kind holds a clip
/// or a blend space.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PlayDef {
    pub motion: Motion,
    pub speed: f32,
    /// `Float` parameter that multiplies the speed (empty: none).
    pub speed_param: String,
    /// Group of synchronization, as in [`StateDef::sync`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sync: String,
}

impl Default for PlayDef {
    fn default() -> Self {
        Self { motion: Motion::Clip(String::new()), speed: 1.0, speed_param: String::new(), sync: String::new() }
    }
}

/// States and the transitions between them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StateMachineDef {
    pub default_state: String,
    pub states: Vec<StateDef>,
    /// Evaluated in order: the first one whose conditions are all true fires.
    pub transitions: Vec<TransitionDef>,
}

/// `pose` over `base`, all of it or only on some bones.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BlendDef {
    pub base: String,
    pub pose: String,
    /// 0 = `base`, 1 = `pose`.
    pub weight: f32,
    /// What multiplies the weight: a parameter (`Float` between 0 and 1, or
    /// `Bool`) or a curve of the clips. Empty: nothing.
    pub weight_by: String,
    /// Seconds to go from 0 to 1 when the weight changes (0 = immediately).
    pub fade: f32,
    /// Bones (with all descendants) that take `pose`; empty = all.
    pub mask: Vec<String>,
    /// Bones (with descendants) removed from the mask.
    pub mask_exclude: Vec<String>,
    /// Bones over which the mask grows to full, from the ones named in `mask`
    /// towards their descendants (1 = full at once).
    #[serde(skip_serializing_if = "is_one")]
    pub mask_steps: u32,
}

fn is_one(value: &u32) -> bool {
    *value == 1
}

impl Default for BlendDef {
    fn default() -> Self {
        Self {
            base: String::new(),
            pose: String::new(),
            weight: 1.0,
            weight_by: String::new(),
            fade: 0.2,
            mask: Vec::new(),
            mask_exclude: Vec::new(),
            mask_steps: 1,
        }
    }
}

/// What changes in `pose` from its reference, added to `base`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AdditiveDef {
    pub base: String,
    pub pose: String,
    pub weight: f32,
    /// As in [`BlendDef::weight_by`].
    pub weight_by: String,
    pub fade: f32,
    pub mask: Vec<String>,
    pub mask_exclude: Vec<String>,
    #[serde(skip_serializing_if = "is_one")]
    pub mask_steps: u32,
    /// The pose that adds nothing: clip and second. `None`: the first frame of
    /// each clip.
    pub reference: Option<(String, f32)>,
}

impl Default for AdditiveDef {
    fn default() -> Self {
        Self {
            base: String::new(),
            pose: String::new(),
            weight: 1.0,
            weight_by: String::new(),
            fade: 0.2,
            mask: Vec::new(),
            mask_exclude: Vec::new(),
            mask_steps: 1,
            reference: None,
        }
    }
}

/// Turns the jumps of `pose` into movements: a transition of 0 seconds, a blend
/// that switches without a fade.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InertializationDef {
    pub pose: String,
    /// Seconds to absorb a jump.
    pub duration: f32,
}

impl Default for InertializationDef {
    fn default() -> Self {
        Self { pose: String::new(), duration: 0.25 }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SavedPoseDef {
    /// Name of a node of the main graph.
    pub node: String,
}

/// Where the end of a chain goes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum IkTarget {
    /// A `Target` parameter.
    Param(String),
    /// A bone of the character (a hand on the weapon the other one holds), with a
    /// distance in its space.
    Bone {
        bone: String,
        #[serde(default)]
        offset: (f32, f32, f32),
    },
}

impl Default for IkTarget {
    fn default() -> Self {
        Self::Param(String::new())
    }
}

/// How the last bone of a chain turns.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum TipRotation {
    /// With the chain.
    #[default]
    Follow,
    /// As the animation had it (a foot stays flat).
    Keep,
    /// As the target.
    Target,
}

/// Two bones (arm, leg) whose end reaches a target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TwoBoneIkDef {
    pub pose: String,
    /// First bone (shoulder, thigh), middle bone (elbow, knee), end.
    pub root: String,
    pub mid: String,
    pub tip: String,
    pub target: IkTarget,
    /// Where the middle joint bends to, from the first bone, in the space of the
    /// character: backwards (−X) for an elbow, forwards (+X) for a knee.
    pub pole: (f32, f32, f32),
    pub tip_rotation: TipRotation,
    pub weight: f32,
    /// As in [`BlendDef::weight_by`].
    pub weight_by: String,
    /// Seconds to follow a change of weight, or a target that comes or goes.
    pub fade: f32,
}

impl Default for TwoBoneIkDef {
    fn default() -> Self {
        Self {
            pose: String::new(),
            root: String::new(),
            mid: String::new(),
            tip: String::new(),
            target: IkTarget::default(),
            pole: (-1.0, 0.0, 0.0),
            tip_rotation: TipRotation::Follow,
            weight: 1.0,
            weight_by: String::new(),
            fade: 0.2,
        }
    }
}

/// Head (and neck, back) that turn towards a target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LookAtDef {
    pub pose: String,
    /// A `Target` parameter.
    pub target: String,
    /// Added to the target, in the world (look at the head, not the feet).
    pub offset: (f32, f32, f32),
    /// Bones from the root to the head with the part of the turn each one takes
    /// (the sum is usually 1).
    pub bones: Vec<(String, f32)>,
    pub weight: f32,
    /// As in [`BlendDef::weight_by`].
    pub weight_by: String,
    /// Largest angle from the front of the character (degrees).
    pub max_angle: f32,
    /// The front of the character in its own space (+X for a model as it is
    /// imported).
    pub forward: (f32, f32, f32),
    /// Seconds to follow a change of target or of weight.
    pub smoothing: f32,
}

impl Default for LookAtDef {
    fn default() -> Self {
        Self {
            pose: String::new(),
            target: String::new(),
            offset: (0.0, 0.0, 0.0),
            bones: Vec::new(),
            weight: 1.0,
            weight_by: String::new(),
            max_angle: 75.0,
            forward: (1.0, 0.0, 0.0),
            smoothing: 0.25,
        }
    }
}

/// A leg: thigh, knee, foot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LegDef {
    pub thigh: String,
    pub calf: String,
    pub foot: String,
}

/// Feet on the ground of the physics: slopes and steps.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FootIkDef {
    pub pose: String,
    /// The bone that lowers.
    pub pelvis: String,
    pub legs: Vec<LegDef>,
    /// How far above the foot the ground is searched from (metres): steps higher
    /// than this are not seen.
    pub ray_above: f32,
    /// How far below the plane of the animation it is searched (metres).
    pub ray_below: f32,
    /// How much the pelvis can drop (metres).
    pub max_pelvis_drop: f32,
    /// How much a foot can rise above its animated pose (metres).
    pub max_foot_raise: f32,
    /// Largest angle of the foot from the plane (degrees).
    pub max_foot_angle: f32,
    /// The front of the character in its own space: straight knees bend this way.
    pub forward: (f32, f32, f32),
    /// Seconds to follow a change of ground or of weight.
    pub smoothing: f32,
    pub weight: f32,
    /// As in [`BlendDef::weight_by`].
    pub weight_by: String,
    /// Collision layers of the ground (bits); `None` = all.
    pub ground_layers: Option<u32>,
    /// A foot that stands still in the clips stays where it is in the world, until the pose is
    /// farther than this (metres). 0: it slides with the pose.
    pub hold: f32,
}

impl Default for FootIkDef {
    fn default() -> Self {
        let leg = |side: &str| LegDef { thigh: format!("thigh_{side}"), calf: format!("calf_{side}"), foot: format!("foot_{side}") };
        Self {
            pose: String::new(),
            pelvis: "pelvis".into(),
            legs: vec![leg("l"), leg("r")],
            ray_above: 0.5,
            ray_below: 0.6,
            max_pelvis_drop: 0.45,
            max_foot_raise: 0.5,
            max_foot_angle: 30.0,
            forward: (1.0, 0.0, 0.0),
            smoothing: 0.08,
            weight: 1.0,
            weight_by: String::new(),
            ground_layers: None,
            hold: 0.15,
        }
    }
}

/// Plays recorded movement: several times a second it goes to the pose of the set that best
/// continues what the character does towards where it wants to go.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MotionMatchingDef {
    /// Name of a [`MotionSetDef`].
    pub set: String,
    /// Seconds between a search and the next. A sudden change of what is wanted does not wait.
    pub every: f32,
    /// Seconds to absorb a jump to another pose.
    pub blend: f32,
    /// How much closer another pose must be to leave the one that plays, 0 to 1.
    pub keep: f32,
    /// How much slower or faster the clips can go to follow the speed of the character, when
    /// they do not move it themselves: 0.15 is from 85% to 115%.
    pub stretch: f32,
    /// Which parts of the set can be used, from the parameters.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<TagRule>,
}

/// While the parameter is on only the parts with the tag are used; while it is off, only
/// those without it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TagRule {
    pub tag: String,
    /// A `Bool`, or a `Float` that is on when it is not 0.
    pub param: String,
}

impl Default for MotionMatchingDef {
    fn default() -> Self {
        Self { set: String::new(), every: 0.1, blend: 0.2, keep: 0.2, stretch: 0.15, rules: Vec::new() }
    }
}

impl NodeKind {
    /// The name of the kind for people.
    pub fn title(&self) -> &'static str {
        match self {
            Self::RestPose => "Rest Pose",
            Self::Play(play) => match &play.motion {
                Motion::Clip(_) => "Clip",
                _ => "Blend Space",
            },
            Self::StateMachine(_) => "State Machine",
            Self::Blend(blend) if !blend.mask.is_empty() || !blend.mask_exclude.is_empty() => "Layer",
            Self::Blend(_) => "Blend",
            Self::Additive(_) => "Additive",
            Self::Inertialization(_) => "Inertialization",
            Self::SavedPose(_) => "Saved Pose",
            Self::MotionMatching(_) => "Motion Matching",
            Self::TwoBoneIk(_) => "Two Bone IK",
            Self::LookAt(_) => "Look At",
            Self::FootIk(_) => "Feet on the Ground",
        }
    }

    /// The poses it takes: name of the pin, name of the node.
    pub fn inputs(&self) -> Vec<(&'static str, &str)> {
        match self {
            Self::Blend(BlendDef { base, pose, .. }) | Self::Additive(AdditiveDef { base, pose, .. }) => vec![("base", base), ("pose", pose)],
            Self::Inertialization(InertializationDef { pose, .. })
            | Self::TwoBoneIk(TwoBoneIkDef { pose, .. })
            | Self::LookAt(LookAtDef { pose, .. })
            | Self::FootIk(FootIkDef { pose, .. }) => vec![("pose", pose)],
            Self::RestPose | Self::Play(_) | Self::StateMachine(_) | Self::SavedPose(_) | Self::MotionMatching(_) => Vec::new(),
        }
    }

    pub fn input_mut(&mut self, pin: &str) -> Option<&mut String> {
        match (self, pin) {
            (Self::Blend(BlendDef { base, .. }) | Self::Additive(AdditiveDef { base, .. }), "base") => Some(base),
            (
                Self::Blend(BlendDef { pose, .. })
                | Self::Additive(AdditiveDef { pose, .. })
                | Self::Inertialization(InertializationDef { pose, .. })
                | Self::TwoBoneIk(TwoBoneIkDef { pose, .. })
                | Self::LookAt(LookAtDef { pose, .. })
                | Self::FootIk(FootIkDef { pose, .. }),
                "pose",
            ) => Some(pose),
            _ => None,
        }
    }

    /// The nodes of the main graph that the states of a machine take.
    pub fn saved_poses(&self) -> Vec<String> {
        let mut out = Vec::new();
        let Self::StateMachine(machine) = self else { return out };
        for state in &machine.states {
            if let Motion::Graph(graph) = &state.motion {
                graph.walk(&mut Vec::new(), &mut |_, graph| {
                    out.extend(graph.nodes.iter().filter_map(|n| match &n.node {
                        Self::SavedPose(saved) => Some(saved.node.clone()),
                        _ => None,
                    }));
                });
            }
        }
        out
    }

    /// It changes a pose for where the character is in the world.
    pub fn is_correction(&self) -> bool {
        matches!(self, Self::TwoBoneIk(_) | Self::LookAt(_) | Self::FootIk(_))
    }

    /// The parameters (or curves) it reads by name.
    pub fn params(&self) -> Vec<String> {
        self.clone().params_mut().into_iter().filter(|name| !name.is_empty()).map(|name| name.clone()).collect()
    }

    /// The parameters (or curves) it reads by name, the ones inside its states left out.
    fn params_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Play(play) => {
                let mut out = play.motion.params_mut();
                out.push(&mut play.speed_param);
                out
            }
            Self::Blend(BlendDef { weight_by, .. }) | Self::Additive(AdditiveDef { weight_by, .. }) | Self::FootIk(FootIkDef { weight_by, .. }) => vec![weight_by],
            Self::LookAt(look) => vec![&mut look.weight_by, &mut look.target],
            Self::TwoBoneIk(ik) => {
                let mut out = vec![&mut ik.weight_by];
                if let IkTarget::Param(name) = &mut ik.target {
                    out.push(name);
                }
                out
            }
            Self::StateMachine(machine) => machine.params_mut(),
            Self::MotionMatching(matching) => matching.rules.iter_mut().map(|rule| &mut rule.param).collect(),
            Self::RestPose | Self::Inertialization(_) | Self::SavedPose(_) => Vec::new(),
        }
    }

    /// The clips it names, the ones inside its states left out.
    fn clips_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Play(play) => play.motion.clips_mut(),
            Self::StateMachine(machine) => machine.states.iter_mut().flat_map(|s| s.motion.clips_mut()).collect(),
            Self::Additive(AdditiveDef { reference: Some((clip, _)), .. }) => vec![clip],
            _ => Vec::new(),
        }
    }
}

impl StateMachineDef {
    pub fn state(&self, name: &str) -> Option<&StateDef> {
        self.states.iter().find(|s| s.name == name)
    }

    fn params_mut(&mut self) -> Vec<&mut String> {
        let mut out = Vec::new();
        for state in &mut self.states {
            out.push(&mut state.speed_param);
            out.extend(state.motion.params_mut());
        }
        out.extend(self.transitions.iter_mut().flat_map(|t| &mut t.when).map(|c| &mut c.param));
        out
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
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sync: String,
    /// Where it is drawn. `None`: the editor finds a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<(f32, f32)>,
}

impl Default for StateDef {
    fn default() -> Self {
        Self { name: String::new(), motion: Motion::Clip(String::new()), speed: 1.0, speed_param: String::new(), sync: String::new(), at: None }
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
    /// A graph of its own.
    Graph(PoseGraph),
}

impl Default for Motion {
    fn default() -> Self {
        Self::Clip(String::new())
    }
}

impl Motion {
    /// The clips used, in order (not those of a graph).
    pub fn clips(&self) -> Vec<&str> {
        match self {
            Self::Clip(clip) => vec![clip.as_str()],
            Self::BlendSpace1D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
            Self::BlendSpace2D { points, .. } => points.iter().map(|(_, c)| c.as_str()).collect(),
            Self::Graph(_) => Vec::new(),
        }
    }

    fn clips_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Clip(clip) => vec![clip],
            Self::BlendSpace1D { points, .. } => points.iter_mut().map(|(_, c)| c).collect(),
            Self::BlendSpace2D { points, .. } => points.iter_mut().map(|(_, c)| c).collect(),
            Self::Graph(_) => Vec::new(),
        }
    }

    /// The parameters read (not those of a graph).
    pub fn params(&self) -> Vec<&str> {
        match self {
            Self::Clip(_) | Self::Graph(_) => Vec::new(),
            Self::BlendSpace1D { param, .. } => vec![param.as_str()],
            Self::BlendSpace2D { x, y, .. } => vec![x.as_str(), y.as_str()],
        }
    }

    fn params_mut(&mut self) -> Vec<&mut String> {
        match self {
            Self::Clip(_) | Self::Graph(_) => Vec::new(),
            Self::BlendSpace1D { param, .. } => vec![param],
            Self::BlendSpace2D { x, y, .. } => vec![x, y],
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Clip(_) => "clip",
            Self::BlendSpace1D { .. } => "blend_space_1d",
            Self::BlendSpace2D { .. } => "blend_space_2d",
            Self::Graph(_) => "graph",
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
    #[serde(skip_serializing_if = "is_default")]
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

// ---------------------------------------------------------------------------
// Reading, walking, checking

/// Inside the definition: the state machines and states to go through to reach a
/// graph. Empty: the main graph. `[("Body", "Combat")]`: the graph of the state
/// "Combat" of the state machine "Body".
pub type GraphPath = Vec<(String, String)>;

/// `Body/Combat/Arms`: a node of a graph, for people and for the control API.
pub fn path_text(path: &[(String, String)], node: &str) -> String {
    path.iter().flat_map(|(machine, state)| [machine.as_str(), state.as_str()]).chain(std::iter::once(node)).collect::<Vec<_>>().join("/")
}

impl PoseGraph {
    pub fn node(&self, name: &str) -> Option<&PoseNode> {
        self.nodes.iter().find(|n| n.name == name)
    }

    pub fn node_mut(&mut self, name: &str) -> Option<&mut PoseNode> {
        self.nodes.iter_mut().find(|n| n.name == name)
    }

    pub fn machine(&self, name: &str) -> Option<&StateMachineDef> {
        match &self.node(name)?.node {
            NodeKind::StateMachine(machine) => Some(machine),
            _ => None,
        }
    }

    pub fn machine_mut(&mut self, name: &str) -> Option<&mut StateMachineDef> {
        match &mut self.node_mut(name)?.node {
            NodeKind::StateMachine(machine) => Some(machine),
            _ => None,
        }
    }

    /// The nodes that `node` needs, itself included, those before it first.
    /// `None`: a node takes its own pose, directly or through others.
    pub fn order_from(&self, node: &str) -> Option<Vec<&PoseNode>> {
        fn visit<'a>(graph: &'a PoseGraph, node: &str, open: &mut Vec<&'a str>, out: &mut Vec<&'a PoseNode>) -> bool {
            let Some(node) = graph.node(node) else { return true };
            if out.iter().any(|done| done.name == node.name) {
                return true;
            }
            if open.contains(&node.name.as_str()) {
                return false;
            }
            open.push(&node.name);
            let saved = node.node.saved_poses();
            let fine = node.node.inputs().iter().map(|(_, from)| *from).chain(saved.iter().map(String::as_str)).all(|from| visit(graph, from, open, out));
            open.pop();
            out.push(node);
            fine
        }
        let mut out = Vec::new();
        visit(self, node, &mut Vec::new(), &mut out).then_some(out)
    }

    fn walk<'a>(&'a self, path: &mut GraphPath, f: &mut impl FnMut(&GraphPath, &'a PoseGraph)) {
        f(path, self);
        for node in &self.nodes {
            let NodeKind::StateMachine(machine) = &node.node else { continue };
            for state in &machine.states {
                if let Motion::Graph(graph) = &state.motion {
                    path.push((node.name.clone(), state.name.clone()));
                    graph.walk(path, f);
                    path.pop();
                }
            }
        }
    }

    fn walk_mut(&mut self, f: &mut impl FnMut(&mut PoseGraph)) {
        f(self);
        for node in &mut self.nodes {
            let NodeKind::StateMachine(machine) = &mut node.node else { continue };
            for state in &mut machine.states {
                if let Motion::Graph(graph) = &mut state.motion {
                    graph.walk_mut(f);
                }
            }
        }
    }
}

/// How the files are written: `node: Blend(base: "A", …)`, without a second pair of brackets.
fn ron_options() -> ron::Options {
    ron::Options::default().with_default_extension(ron::extensions::Extensions::UNWRAP_VARIANT_NEWTYPES)
}

impl AnimGraphDef {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron_options().from_str(text).map_err(|err| err.to_string())
    }

    /// Readable RON, with the names of the variants.
    pub fn to_ron(&self) -> Result<String, String> {
        let config = ron::ser::PrettyConfig::new().new_line("\n".to_owned()).indentor("    ".to_owned()).struct_names(false);
        let mut text = ron_options().to_string_pretty(self, config).map_err(|err| err.to_string())?;
        text.push('\n');
        Ok(text)
    }

    pub fn param(&self, name: &str) -> Option<&ParamDef> {
        self.parameters.iter().find(|p| p.name == name)
    }

    pub fn clip(&self, name: &str) -> Option<&ClipDef> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// Runs `f` on the main graph and on those inside the states.
    pub fn for_each_graph<'a>(&'a self, mut f: impl FnMut(&GraphPath, &'a PoseGraph)) {
        self.graph.walk(&mut Vec::new(), &mut f);
    }

    /// As [`Self::for_each_graph`], to change them.
    pub fn for_each_graph_mut(&mut self, mut f: impl FnMut(&mut PoseGraph)) {
        self.graph.walk_mut(&mut f);
    }

    /// Every state machine with its path, the main graph first.
    pub fn machines(&self) -> Vec<(GraphPath, &str, &StateMachineDef)> {
        let mut out = Vec::new();
        self.for_each_graph(|path, graph| {
            for node in &graph.nodes {
                if let NodeKind::StateMachine(machine) = &node.node {
                    out.push((path.clone(), node.name.as_str(), machine));
                }
            }
        });
        out
    }

    /// The graph at a path.
    pub fn graph_at(&self, path: &[(String, String)]) -> Option<&PoseGraph> {
        path.iter().try_fold(&self.graph, |graph, (machine, state)| match &graph.machine(machine)?.state(state)?.motion {
            Motion::Graph(graph) => Some(graph),
            _ => None,
        })
    }

    pub fn graph_at_mut(&mut self, path: &[(String, String)]) -> Option<&mut PoseGraph> {
        path.iter().try_fold(&mut self.graph, |graph, (machine, state)| {
            match &mut graph.machine_mut(machine)?.states.iter_mut().find(|s| s.name == *state)?.motion {
                Motion::Graph(graph) => Some(graph),
                _ => None,
            }
        })
    }

    /// Runs `f` on the name of every parameter (or curve) the graph reads, wherever it is.
    pub fn for_each_param(&mut self, mut f: impl FnMut(&mut String)) {
        self.graph.walk_mut(&mut |graph| graph.nodes.iter_mut().flat_map(|n| n.node.params_mut()).for_each(&mut f));
    }

    /// Runs `f` on the name of every clip the graph plays, wherever it is.
    pub fn for_each_clip(&mut self, mut f: impl FnMut(&mut String)) {
        self.graph.walk_mut(&mut |graph| graph.nodes.iter_mut().flat_map(|n| n.node.clips_mut()).for_each(&mut f));
        self.motion_sets.iter_mut().flat_map(|set| &mut set.clips).for_each(|clip| f(&mut clip.clip));
    }

    pub fn motion_set(&self, name: &str) -> Option<&MotionSetDef> {
        self.motion_sets.iter().find(|set| set.name == name)
    }

    /// Runs `f` on the name of every motion set that a node searches.
    pub fn for_each_motion_set(&mut self, mut f: impl FnMut(&mut String)) {
        self.graph.walk_mut(&mut |graph| {
            for node in &mut graph.nodes {
                if let NodeKind::MotionMatching(matching) = &mut node.node {
                    f(&mut matching.set);
                }
            }
        });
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
        let mut check = Check { def: self, errors: Vec::new() };
        check.parameters();
        check.clips();
        check.motion_sets();
        check.graph(&self.graph, &mut Vec::new(), false);
        check.errors
    }
}

struct Check<'a> {
    def: &'a AnimGraphDef,
    errors: Vec<String>,
}

impl Check<'_> {
    fn error(&mut self, text: impl Into<String>) {
        self.errors.push(text.into());
    }

    fn parameters(&mut self) {
        let mut seen = BTreeSet::new();
        for param in &self.def.parameters {
            if param.name.is_empty() {
                self.error("a parameter has no name");
            } else if !seen.insert(param.name.as_str()) {
                self.error(format!("parameter \"{}\" is defined twice", param.name));
            }
        }
    }

    fn clips(&mut self) {
        let mut names = BTreeSet::new();
        for clip in &self.def.clips {
            let name = &clip.name;
            if name.is_empty() {
                self.error("a clip has no name");
            } else if !names.insert(name.as_str()) {
                self.error(format!("clip \"{name}\" is defined twice"));
            }
            if clip.source_parts().is_none() {
                self.error(format!("clip \"{name}\": source must be \"file.glb#Animation\", not \"{}\"", clip.source));
            }
            if !(clip.speed.is_finite() && clip.speed > 0.0) {
                self.error(format!("clip \"{name}\": speed must be greater than 0"));
            }
            if clip.events.iter().any(|e| e.name.is_empty() || !e.time.is_finite() || e.time < 0.0) {
                self.error(format!("clip \"{name}\": every event needs a name and a time >= 0"));
            }
            for curve in &clip.curves {
                if curve.name.is_empty() || curve.keys.is_empty() {
                    self.error(format!("clip \"{name}\": every curve needs a name and at least one key"));
                } else if self.def.param(&curve.name).is_some() {
                    self.error(format!("curve \"{}\" of clip \"{name}\" has the name of a parameter", curve.name));
                }
                if curve.keys.iter().any(|(t, v)| !t.is_finite() || !v.is_finite()) || curve.keys.windows(2).any(|k| k[1].0 <= k[0].0) {
                    self.error(format!("curve \"{}\" of clip \"{name}\": the keys must be in order of time", curve.name));
                }
            }
        }
    }

    fn motion_sets(&mut self) {
        let mut names = BTreeSet::new();
        for set in &self.def.motion_sets {
            let at = format!("motion set \"{}\"", set.name);
            if set.name.is_empty() {
                self.error("a motion set has no name");
            } else if !names.insert(set.name.as_str()) {
                self.error(format!("{at} is defined twice"));
            }
            for clip in &set.clips {
                if self.def.clip(&clip.clip).is_none() {
                    self.error(format!("{at} uses the unknown clip \"{}\"", clip.clip));
                }
                let backwards = |from: f32, to: f32| !from.is_finite() || !to.is_finite() || from < 0.0 || (to != 0.0 && to <= from);
                if backwards(clip.from, clip.to) {
                    self.error(format!("{at}: \"{}\" goes from {} to {}", clip.clip, clip.from, clip.to));
                }
                for tag in &clip.tags {
                    if tag.name.is_empty() || backwards(tag.from, tag.to) {
                        self.error(format!("{at}: the tag \"{}\" of \"{}\" goes from {} to {}", tag.name, clip.clip, tag.from, tag.to));
                    }
                }
            }
            if set.ahead.is_empty() || set.ahead.len() > 8 || set.ahead.iter().any(|t| !t.is_finite() || *t <= 0.0) {
                self.error(format!("{at}: `ahead` needs from 1 to 8 moments, in seconds"));
            }
            if set.weights.all().iter().any(|w| !w.is_finite() || *w < 0.0) {
                self.error(format!("{at}: a weight is less than 0"));
            }
            if set.tags().len() > MAX_TAGS {
                self.error(format!("{at} has more than {MAX_TAGS} tags"));
            }
            if !matches!(set.feet.len(), 0 | 2) {
                self.error(format!("{at}: the feet are two"));
            }
        }
    }

    fn kind(&self, param: &str) -> Option<ParamValue> {
        self.def.param(param).map(|p| p.default)
    }

    /// `difference`: the graph is under an additive node, which takes only what changes.
    fn graph(&mut self, graph: &PoseGraph, path: &mut GraphPath, difference: bool) {
        let whole = path_text(path, "");
        let of = if path.is_empty() { "the graph".to_owned() } else { format!("the graph of \"{}\"", whole.trim_end_matches('/')) };
        if path.len() > MAX_DEPTH {
            return self.error(format!("{of} is too deep: at most {MAX_DEPTH} graphs one inside the other"));
        }
        let mut names = BTreeSet::new();
        for node in &graph.nodes {
            if node.name.is_empty() || node.name.contains('/') {
                self.error(format!("{of}: a node needs a name without \"/\", not \"{}\"", node.name));
            } else if !names.insert(node.name.as_str()) {
                self.error(format!("{of}: two nodes are named \"{}\"", node.name));
            }
        }
        if graph.nodes.is_empty() {
            return self.error(format!("{of} has no nodes"));
        }
        if graph.node(&graph.output).is_none() {
            return self.error(format!("{of}: the output is \"{}\", which is not a node", graph.output));
        }
        let Some(used) = graph.order_from(&graph.output) else {
            return self.error(format!("{of}: a node takes its own pose, through the others"));
        };
        // A node that gives nothing to the output can be half done.
        for node in used {
            for (pin, from) in node.node.inputs() {
                if graph.node(from).is_none() {
                    let what = if from.is_empty() { "nothing is connected".to_owned() } else { format!("there is no node \"{from}\"") };
                    self.error(format!("\"{}\": {what} to \"{pin}\"", path_text(path, &node.name)));
                }
            }
            let under = difference || additive_takes(graph, &node.name);
            self.node(node, path, under);
        }
    }

    fn weight(&mut self, at: &str, weight: f32, by: &str) {
        if !weight.is_finite() {
            self.error(format!("{at}: the weight is not a number"));
        }
        if !by.is_empty() && !self.def.has_curve(by) && !matches!(self.kind(by), Some(ParamValue::Float(_) | ParamValue::Bool(_))) {
            self.error(format!("{at}: weight_by \"{by}\" is neither a Float or Bool parameter nor a curve"));
        }
    }

    fn play(&mut self, at: &str, motion: &Motion, speed_param: &str) {
        for clip in motion.clips() {
            if self.def.clip(clip).is_none() {
                self.error(format!("{at} uses the unknown clip \"{clip}\""));
            }
        }
        for param in motion.params() {
            if !matches!(self.kind(param), Some(ParamValue::Float(_))) {
                self.error(format!("{at} reads \"{param}\", which is not a Float parameter"));
            }
        }
        if !speed_param.is_empty() && !matches!(self.kind(speed_param), Some(ParamValue::Float(_))) {
            self.error(format!("{at}: speed_param \"{speed_param}\" is not a Float parameter"));
        }
        let empty = match motion {
            Motion::BlendSpace1D { points, .. } => points.is_empty(),
            Motion::BlendSpace2D { points, .. } => points.is_empty(),
            Motion::Clip(_) | Motion::Graph(_) => false,
        };
        if empty {
            self.error(format!("{at}: the blend space has no points"));
        }
    }

    fn target(&mut self, at: &str, param: &str) {
        if !matches!(self.kind(param), Some(ParamValue::Target)) {
            self.error(format!("{at}: target \"{param}\" is not a Target parameter"));
        }
    }

    fn node(&mut self, node: &PoseNode, path: &mut GraphPath, difference: bool) {
        let at = format!("\"{}\"", path_text(path, &node.name));
        if difference && node.node.is_correction() {
            self.error(format!("{at} corrects a whole pose: it cannot be under an additive node, put it after"));
        }
        match &node.node {
            NodeKind::RestPose => {}
            NodeKind::Play(play) => {
                if matches!(play.motion, Motion::Graph(_)) {
                    self.error(format!("{at}: only a state can hold a graph"));
                }
                self.play(&at, &play.motion, &play.speed_param);
            }
            NodeKind::StateMachine(machine) => self.machine(&at, &node.name, machine, path, difference),
            NodeKind::Blend(blend) => self.weight(&at, blend.weight, &blend.weight_by),
            NodeKind::Additive(additive) => {
                self.weight(&at, additive.weight, &additive.weight_by);
                if let Some((clip, _)) = &additive.reference
                    && self.def.clip(clip).is_none()
                {
                    self.error(format!("{at}: reference clip \"{clip}\" does not exist"));
                }
            }
            NodeKind::Inertialization(_) => {}
            NodeKind::SavedPose(saved) => {
                if difference {
                    self.error(format!("{at}: a saved pose is a whole pose, it cannot be under an additive node"));
                } else if path.is_empty() {
                    self.error(format!("{at}: a saved pose is for the graph of a state, here connect \"{}\"", saved.node));
                } else if self.def.graph.node(&saved.node).is_none() {
                    self.error(format!("{at}: the main graph has no node \"{}\"", saved.node));
                }
            }
            NodeKind::MotionMatching(matching) => {
                if difference {
                    self.error(format!("{at} finds a whole pose: it cannot be under an additive node"));
                }
                match self.def.motion_set(&matching.set) {
                    None => self.error(format!("{at}: there is no motion set \"{}\"", matching.set)),
                    Some(set) if set.clips.is_empty() => self.error(format!("{at}: the motion set \"{}\" has no clips", matching.set)),
                    Some(set) => {
                        let tags = set.tags();
                        for rule in &matching.rules {
                            if !tags.contains(&rule.tag.as_str()) {
                                self.error(format!("{at}: no clip of \"{}\" has the tag \"{}\"", matching.set, rule.tag));
                            }
                            if !matches!(self.kind(&rule.param), Some(ParamValue::Float(_) | ParamValue::Bool(_))) {
                                self.error(format!("{at}: \"{}\", for the tag \"{}\", is neither a Bool nor a Float parameter", rule.param, rule.tag));
                            }
                        }
                    }
                }
                if [matching.every, matching.blend, matching.keep, matching.stretch].iter().any(|v| !v.is_finite() || *v < 0.0) {
                    self.error(format!("{at}: a number is less than 0"));
                }
            }
            NodeKind::TwoBoneIk(ik) => {
                self.weight(&at, ik.weight, &ik.weight_by);
                if let IkTarget::Param(param) = &ik.target {
                    self.target(&at, param);
                }
            }
            NodeKind::LookAt(look) => {
                self.weight(&at, look.weight, &look.weight_by);
                self.target(&at, &look.target);
                if look.bones.is_empty() {
                    self.error(format!("{at}: no bones to turn"));
                }
            }
            NodeKind::FootIk(feet) => self.weight(&at, feet.weight, &feet.weight_by),
        }
    }

    fn machine(&mut self, at: &str, name: &str, machine: &StateMachineDef, path: &mut GraphPath, difference: bool) {
        let mut states = BTreeSet::new();
        for state in &machine.states {
            if state.name.is_empty() || state.name == ANY_STATE || state.name.contains('/') || !states.insert(state.name.as_str()) {
                self.error(format!("{at}: invalid or repeated state name \"{}\"", state.name));
            }
            self.play(&format!("{at}: state \"{}\"", state.name), &state.motion, &state.speed_param);
            if let Motion::Graph(graph) = &state.motion {
                path.push((name.to_owned(), state.name.clone()));
                self.graph(graph, path, difference);
                path.pop();
            }
        }
        if machine.states.is_empty() {
            self.error(format!("{at}: no states"));
        } else if !states.contains(machine.default_state.as_str()) {
            self.error(format!("{at}: default_state \"{}\" does not exist", machine.default_state));
        }
        for transition in &machine.transitions {
            let (from, to) = (&transition.from, &transition.to);
            if from != ANY_STATE && !states.contains(from.as_str()) {
                self.error(format!("{at}: transition from the unknown state \"{from}\""));
            }
            if !states.contains(to.as_str()) {
                self.error(format!("{at}: transition to the unknown state \"{to}\""));
            }
            if !(transition.duration.is_finite() && transition.duration >= 0.0) {
                self.error(format!("{at}: transition {from} → {to}: duration must be >= 0"));
            }
            if transition.when.is_empty() && transition.exit_time.is_none() {
                self.error(format!("{at}: transition {from} → {to} has neither conditions nor exit_time"));
            }
            for condition in &transition.when {
                let fits = matches!(
                    (condition.test, self.kind(&condition.param)),
                    (Test::Triggered, Some(ParamValue::Trigger))
                        | (Test::IsTrue | Test::IsFalse, Some(ParamValue::Bool(_)))
                        | (Test::Greater(_) | Test::Less(_), Some(ParamValue::Float(_)))
                );
                if !fits {
                    self.error(format!("{at}: transition {from} → {to}: test {:?} does not fit parameter \"{}\"", condition.test, condition.param));
                }
            }
        }
    }
}

/// The node is above the `pose` pin of an additive node.
fn additive_takes(graph: &PoseGraph, name: &str) -> bool {
    graph.nodes.iter().any(|node| match &node.node {
        NodeKind::Additive(additive) => graph.order_from(&additive.pose).is_some_and(|above| above.iter().any(|n| n.name == name)),
        _ => false,
    })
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

/// Where to draw the nodes that have no place yet: the output on the right, what
/// it takes on its left. The nodes that have one keep it.
pub fn arrange(graph: &PoseGraph, column: f32, row: f32) -> BTreeMap<String, (f32, f32)> {
    let mut depth: BTreeMap<&str, usize> = BTreeMap::new();
    let mut open = vec![(graph.output.as_str(), 0)];
    while let Some((name, d)) = open.pop() {
        let Some(node) = graph.node(name) else { continue };
        if d > graph.nodes.len() || depth.get(name).is_some_and(|old| *old >= d) {
            continue;
        }
        depth.insert(&node.name, d);
        open.extend(node.node.inputs().iter().map(|(_, from)| (*from, d + 1)));
    }
    // Row by row from the output: the first pose a node takes is on its line, so that
    // the main chain is straight, the others below.
    struct Rows<'a> {
        graph: &'a PoseGraph,
        depth: BTreeMap<&'a str, usize>,
        next: Vec<usize>,
        out: BTreeMap<String, (usize, usize)>,
    }
    impl Rows<'_> {
        fn put(&mut self, name: &str, row: usize) {
            let Some(node) = self.graph.node(name).filter(|node| !self.out.contains_key(&node.name)) else { return };
            let column = self.depth.get(name).copied().unwrap_or(self.next.len() - 1);
            let row = row.max(self.next[column]);
            self.next[column] = row + 1;
            self.out.insert(node.name.clone(), (column, row));
            for (i, (_, from)) in node.node.inputs().into_iter().enumerate() {
                self.put(from, row + i);
            }
        }
    }
    let last = depth.values().copied().max().unwrap_or(0);
    let mut rows = Rows { graph, depth, next: vec![0; last + 2], out: BTreeMap::new() };
    rows.put(&graph.output, 0);
    for node in &graph.nodes {
        rows.put(&node.name, 0);
    }
    let place = |node: &PoseNode| {
        let (column_of, row_of) = rows.out[&node.name];
        node.at.unwrap_or((-(column_of as f32) * column, row_of as f32 * row))
    };
    graph.nodes.iter().map(|node| (node.name.clone(), place(node))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"(
        model: "m.glb",
        parameters: [(name: "speed", default: Float(0.0)), (name: "armed", default: Bool(false)), (name: "eyes", default: Target)],
        clips: [(name: "idle", source: "m.glb#Idle"), (name: "aim", source: "m.glb#Aim", curves: [(name: "hold", keys: [(0.0, 1.0)])])],
        graph: (
            nodes: [
                (name: "Move", node: Play(motion: BlendSpace1D(param: "speed", points: [(0.0, "idle")]), sync: "steps")),
                (name: "Body", node: StateMachine(
                    default_state: "Free",
                    states: [
                        (name: "Free", motion: Graph(nodes: [(name: "Legs", node: SavedPose(node: "Move"))], output: "Legs")),
                        (name: "Aim", motion: Clip("aim")),
                    ],
                    transitions: [
                        (from: "Free", to: "Aim", when: [(param: "armed", test: IsTrue)], blend: Inertial),
                        (from: "*", to: "Free", when: [(param: "armed", test: IsFalse)]),
                    ],
                )),
                (name: "Arms", node: Blend(base: "Move", pose: "Body", weight_by: "hold", mask: ["spine"])),
                (name: "Feet", node: FootIk(pose: "Arms")),
                (name: "Head", at: Some(100.0, 0.0), node: LookAt(pose: "Feet", target: "eyes", bones: [("Head", 1.0)])),
            ],
            output: "Head",
        ),
    )"#;

    #[test]
    fn a_graph_is_read_and_written_the_same() {
        let def = AnimGraphDef::from_ron(TEXT).unwrap();
        assert_eq!(def.validate(), Vec::<String>::new());
        let text = def.to_ron().unwrap();
        assert!(text.contains("node: Blend(\n"), "one pair of brackets: {text}");
        assert_eq!(AnimGraphDef::from_ron(&text).unwrap(), def);
        // The same through JSON: the editor and the CLI.
        let json = serde_json::to_value(&def).unwrap();
        assert_eq!(serde_json::from_value::<AnimGraphDef>(json).unwrap(), def);
    }

    #[test]
    fn the_order_follows_the_wires_and_the_saved_poses() {
        let def = AnimGraphDef::from_ron(TEXT).unwrap();
        let order: Vec<&str> = def.graph.order_from("Head").unwrap().iter().map(|n| n.name.as_str()).collect();
        assert_eq!(order, ["Move", "Body", "Arms", "Feet", "Head"]);
        let machines: Vec<String> = def.machines().iter().map(|(path, name, _)| path_text(path, name)).collect();
        assert_eq!(machines, ["Body"]);
        let inside = [("Body".to_owned(), "Free".to_owned())];
        assert_eq!(def.graph_at(&inside).unwrap().output, "Legs");
        assert_eq!(path_text(&inside, "Legs"), "Body/Free/Legs");
    }

    #[test]
    fn every_mistake_is_told() {
        let wrong = |change: &dyn Fn(&mut AnimGraphDef), expected: &str| {
            let mut def = AnimGraphDef::from_ron(TEXT).unwrap();
            change(&mut def);
            let errors = def.validate();
            assert!(errors.iter().any(|e| e.contains(expected)), "{expected}: {errors:?}");
        };
        wrong(&|d| d.graph.output = "Nose".into(), "\"Nose\", which is not a node");
        wrong(&|d| *d.graph.node_mut("Arms").unwrap().node.input_mut("base").unwrap() = "Head".into(), "takes its own pose");
        wrong(&|d| *d.graph.node_mut("Arms").unwrap().node.input_mut("base").unwrap() = String::new(), "nothing is connected to \"base\"");
        wrong(&|d| d.graph.nodes[0].name = "Body".into(), "two nodes are named \"Body\"");
        wrong(&|d| d.parameters.retain(|p| p.name != "eyes"), "target \"eyes\" is not a Target parameter");
        wrong(&|d| d.clips[1].curves.clear(), "neither a Float or Bool parameter nor a curve");
        wrong(&|d| d.graph.machine_mut("Body").unwrap().transitions[0].to = "Run".into(), "unknown state \"Run\"");
        wrong(&|d| d.graph.machine_mut("Body").unwrap().transitions[0].when[0].param = "speed".into(), "does not fit parameter \"speed\"");
        wrong(&|d| d.clips.retain(|c| c.name != "idle"), "unknown clip \"idle\"");
        let feet_under_additive = |d: &mut AnimGraphDef| {
            d.graph.nodes.push(PoseNode {
                name: "Shake".into(),
                node: NodeKind::Additive(AdditiveDef { base: "Move".into(), pose: "Feet".into(), ..Default::default() }),
                ..Default::default()
            });
            d.graph.output = "Shake".into();
        };
        wrong(&feet_under_additive, "it cannot be under an additive node");
        // A node that goes nowhere can be half done.
        let mut def = AnimGraphDef::from_ron(TEXT).unwrap();
        def.graph.nodes.push(PoseNode { name: "Later".into(), node: NodeKind::Blend(BlendDef::default()), ..Default::default() });
        assert!(def.validate().is_empty());
    }

    #[test]
    fn a_name_is_changed_wherever_it_is_used() {
        let mut def = AnimGraphDef::from_ron(TEXT).unwrap();
        def.for_each_param(|name| {
            if name == "armed" {
                *name = "weapon".into();
            }
        });
        let machine = def.graph.machine("Body").unwrap();
        assert!(machine.transitions.iter().all(|t| t.when[0].param == "weapon"));
        let mut clips = Vec::new();
        def.for_each_clip(|name| clips.push(name.clone()));
        assert_eq!(clips, ["idle", "aim"]);
    }

    #[test]
    fn nodes_without_a_place_get_one() {
        let def = AnimGraphDef::from_ron(TEXT).unwrap();
        let places = arrange(&def.graph, 260.0, 160.0);
        assert_eq!(places["Head"], (100.0, 0.0), "it had one");
        assert!(places["Feet"].0 > places["Arms"].0 && places["Arms"].0 > places["Body"].0);
        assert_eq!((places["Feet"].1, places["Arms"].1), (0.0, 0.0), "the main chain is straight");
        let mut seen: Vec<(i32, i32)> = places.values().map(|p| (p.0 as i32, p.1 as i32)).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 5, "one place each");
    }

    /// The files that projects start from.
    #[test]
    fn the_files_of_the_repository_are_valid() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        for file in [
            "crates/oxide_runtime/assets/mannequin/mannequin.oxanim",
            "games/gameplay_demo/Content/characters/mannequin/player.oxanim",
            "templates/third_person/Content/characters/mannequin/mannequin.oxanim",
            "templates/coop/Content/characters/mannequin/mannequin.oxanim",
        ] {
            let text = std::fs::read_to_string(format!("{root}/{file}")).unwrap_or_else(|err| panic!("{file}: {err}"));
            let def = AnimGraphDef::from_ron(&text).unwrap_or_else(|err| panic!("{file}: {err}"));
            assert_eq!(def.validate(), Vec::<String>::new(), "{file}");
        }
    }

    #[test]
    fn dependencies_from_text() {
        let text = r#"(model: "a/b.glb", clips: [(name: "x", source: "c/d.gltf#Walk"), (name: "y", source: "a/b.glb#2")], foo: "e.png")"#;
        assert_eq!(scan_dependencies(text), vec!["a/b.glb".to_owned(), "c/d.gltf".to_owned()]);
    }
}
