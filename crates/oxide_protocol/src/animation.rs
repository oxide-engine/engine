//! Animation: the format of the `.oxanim` files ([`format`]) and the game's
//! BRP methods (`oxide_animation`). See `docs/animation.md`.
//!
//! The types live here, not in the runtime crate, because the `.oxanim` file is
//! also read by the editor (Asset Editor, Animation panel) and by the asset
//! database (glTF dependencies), which do not link Bevy.

mod format;

pub use format::*;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Extension of the files.
pub const GRAPH_EXTENSION: &str = "oxanim";
/// Path of the component an entity uses to run a graph.
pub const ANIMATOR: &str = "oxide_animation::animator::Animator";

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
    /// Parameters: [`super::TryGraph`]. Plays a definition without writing it: the
    /// draft of the editor. `null` goes back to the file.
    pub const TRY_GRAPH: &str = "oxide.animation.try_graph";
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
    /// Number for `Float`, boolean for `Bool` and `Trigger` (true sets it); for a
    /// `Target` a point `[x, y, z]`, an object `{"entity": …}`, or `null`.
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveGraph {
    pub path: String,
    pub graph: AnimGraphDef,
}

/// Parameters of [`methods::TRY_GRAPH`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TryGraph {
    pub path: String,
    pub graph: Option<AnimGraphDef>,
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
    /// Current state of each state machine.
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
    /// The state machines that are active, the ones inside the states included.
    pub machines: Vec<MachineState>,
    /// The nodes of the active graphs: path, how much each one counts in the pose.
    pub nodes: Vec<(String, f32)>,
    /// The clips that play, with their weight in the final pose.
    pub clips: Vec<ClipState>,
    /// The curves of the clips that play, with their value.
    pub curves: Vec<(String, f32)>,
    /// The motion matching nodes that play.
    #[serde(default)]
    pub matching: Vec<MatchingState>,
    /// Latest events (notifies), the most recent last.
    pub events: Vec<String>,
    /// Root motion displacement in the last update (m/s, world).
    pub root_velocity: [f32; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParamState {
    pub name: String,
    /// `float`, `bool`, `trigger`, `target`.
    pub kind: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MachineState {
    /// `Body`, or `Body/Combat/Arms` for one inside a state.
    pub path: String,
    /// How much it counts in the final pose.
    pub weight: f32,
    pub state: String,
    /// Seconds in the current state.
    pub state_time: f32,
    /// Fraction of the cycle of the current state.
    pub normalized_time: f32,
    /// States fading out, with their weight.
    pub fading: Vec<(String, f32)>,
    /// The last transition: its place in the list, and how many seconds ago.
    pub transition: Option<(usize, f32)>,
    /// The clips of its states: name, weight inside it, time, duration.
    pub clips: Vec<ClipState>,
}

/// What a motion matching node found, and why.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchingState {
    /// Path of the node.
    pub path: String,
    pub set: String,
    /// What plays: the clip, and its second.
    pub clip: String,
    pub time: f32,
    /// How far the chosen pose was from what was wanted, and the pose that was playing.
    pub cost: f32,
    pub stay: f32,
    /// The cost by feet position, feet velocity, hips velocity, path position, path direction.
    pub costs: [f32; 5],
    pub searches: u32,
    pub jumps: u32,
    /// Where the character wants to go and where the clip takes it: metres ahead and to the
    /// right, degrees to the right.
    pub wanted: Vec<[f32; 3]>,
    pub found: Vec<[f32; 3]>,
}

/// The size of a motion set.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MotionSetInfo {
    pub name: String,
    pub poses: u32,
    pub seconds: f32,
    pub bytes: u64,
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
    #[serde(default)]
    pub motion_sets: Vec<MotionSetInfo>,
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
    /// A clip that is not in Content, `<path>#<name>`, played on the character: the path is one
    /// that the game can read ([`PREVIEW_FOLDER`]). Without a character, its own skeleton.
    pub clip: Option<String>,
    /// With `clip`: the character goes where the clip takes it, and the camera follows.
    pub travels: bool,
}

/// The first folder of the paths of the clips that the editor prepared for the preview: the
/// files are in `.oxide/preview` of the project.
pub const PREVIEW_FOLDER: &str = ".preview";

/// The camera that took an image, from where the character starts (metres, Z up, X forward).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewCamera {
    pub position: [f32; 3],
    /// x, y, z, w: the camera looks along its -Z, with Y up.
    pub rotation: [f32; 4],
    /// Of the height of the image, in radians.
    pub fov: f32,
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
    /// Takes the clip to this second (and pauses it, unless `playing` is given).
    pub time: Option<f32>,
    pub speed: Option<f32>,
    /// The point of a `Target` is from the character, in metres.
    pub params: BTreeMap<String, serde_json::Value>,
    /// Framing: degrees around the character, degrees from the horizon, metres.
    pub orbit: Option<[f32; 3]>,
    /// The character stays still in the studio even with root motion.
    pub in_place: Option<bool>,
    /// Where motion matching has to go, from the character: metres per second ahead and to the
    /// right, degrees per second to the right.
    pub steer: Option<[f32; 3]>,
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
    #[serde(default)]
    pub camera: Option<PreviewCamera>,
    /// How much larger the character is than the one of the clip: its movement is this many
    /// times that of the file. 0: not known.
    #[serde(default)]
    pub scale: f32,
}
