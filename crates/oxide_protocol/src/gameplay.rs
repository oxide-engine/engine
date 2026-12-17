//! BRP methods of the gameplay framework (`oxide_gameplay`), game side.
//!
//! They exist only in games with the `gameplay` feature of `oxide_runtime`
//! (on by default). The replies are JSON described in
//! `docs/gameplay-framework.md`; here are the names and the parameters.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Optional parameters: [`super::GameCommand`]. Replies with the game
    /// state, rules and the match in progress.
    pub const GAMEPLAY_STATE: &str = "oxide.gameplay.state";
    /// Parameters: [`super::SaveSlot`]. Queues a save (written on the
    /// IO thread); the outcome is read with [`GAMEPLAY_SAVES`].
    pub const GAMEPLAY_SAVE: &str = "oxide.gameplay.save";
    /// Parameters: [`super::SaveSlot`]. Queues a load.
    pub const GAMEPLAY_LOAD: &str = "oxide.gameplay.load";
    /// No parameters. Slots on disk, operations in progress, last outcome.
    pub const GAMEPLAY_SAVES: &str = "oxide.gameplay.saves";
    /// No parameters. Contexts, actions, bindings and current values.
    pub const INPUT_ACTIONS: &str = "oxide.input.actions";
    /// Parameters: [`super::InputRebind`].
    pub const INPUT_REBIND: &str = "oxide.input.rebind";
    /// Parameters: [`super::InputInject`]. Simulated input.
    pub const INPUT_INJECT: &str = "oxide.input.inject";
    /// Optional parameters: [`super::DebugDraw`]; without parameters it toggles.
    pub const NAV_DEBUG_DRAW: &str = "oxide.nav.debug_draw";
    /// Optional parameters: [`super::NavInfo`]. State of the navmesh and, if
    /// asked for, its polygons (to draw it in the editor).
    pub const NAV_INFO: &str = "oxide.nav.info";
    /// Parameters: [`super::NavPathQuery`]. Replies with the points of the path.
    pub const NAV_PATH: &str = "oxide.nav.path";
    /// No parameters. Regenerates the navmesh.
    pub const NAV_REBUILD: &str = "oxide.nav.rebuild";
    /// No parameters. The entities with a behavior tree or state machine.
    pub const AI_AGENTS: &str = "oxide.ai.agents";
    /// Parameters: [`super::AiEntity`]. Active tree with the outcome of each
    /// node, current action, state of the machine and blackboard.
    pub const AI_INSPECT: &str = "oxide.ai.inspect";
    /// Parameters: [`super::AiDefinition`]. Registers (or replaces) a tree
    /// or a machine written in RON.
    pub const AI_DEFINE: &str = "oxide.ai.define";
    /// No parameters. Every Cameraman: mode, target, blend, pose,
    /// point-and-click destination.
    pub const CAMERA_STATE: &str = "oxide.camera.state";
    /// Parameters: [`super::CameraModeParams`]. Moves a Cameraman to another
    /// mode with a smooth transition.
    pub const CAMERA_MODE: &str = "oxide.camera.mode";
    /// Parameters: [`super::CameraTargetParams`]. What a Cameraman follows.
    pub const CAMERA_TARGET: &str = "oxide.camera.target";
    /// Parameters: [`super::CameraClickParams`]. A point-and-click
    /// destination, as a click in the game window or as a point.
    pub const CAMERA_CLICK: &str = "oxide.camera.click";
}

/// Command of the game flow.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GameCommand {
    Start,
    Pause,
    Resume,
    TogglePause,
    Menu,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct GameStateParams {
    #[serde(default)]
    pub command: Option<GameCommand>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveSlot {
    pub slot: String,
    #[serde(default)]
    pub label: String,
}

/// Remap: `source` is an `InputSource` of `oxide_gameplay` in JSON
/// (for example `{"Key": "KeyJ"}`), or `listen: true` to assign the
/// next key pressed in the game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputRebind {
    pub action: String,
    #[serde(default)]
    pub slot: usize,
    #[serde(default)]
    pub source: Option<serde_json::Value>,
    #[serde(default)]
    pub listen: bool,
}

/// Simulated input: `value` holds the action down (`null` releases it),
/// `tap` presses it for one frame.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InputInject {
    pub action: String,
    #[serde(default)]
    pub value: Option<[f32; 2]>,
    #[serde(default)]
    pub tap: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct DebugDraw {
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct NavInfo {
    /// Include the polygons (quadrilaterals `[[x, y, z]; 4]`).
    #[serde(default)]
    pub polygons: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct NavPathQuery {
    pub from: [f32; 3],
    pub to: [f32; 3],
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiEntity {
    /// The entity as BRP writes it (bits of the `Entity`).
    pub entity: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AiDefinitionKind {
    BehaviorTree,
    StateMachine,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiDefinition {
    pub kind: AiDefinitionKind,
    /// Name of the tree (for machines the `name` in the RON counts).
    #[serde(default)]
    pub name: String,
    pub ron: String,
}

/// The views of a Cameraman.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CameraModeName {
    ThirdPerson,
    TopDown,
    PointAndClick,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CameraModeParams {
    pub mode: CameraModeName,
    /// Length of the transition; without it, the Cameraman's own.
    #[serde(default)]
    pub seconds: Option<f32>,
    /// The camera (bits of the `Entity`); without it, every Cameraman.
    #[serde(default)]
    pub camera: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct CameraTargetParams {
    /// The entity to follow (bits of the `Entity`).
    #[serde(default)]
    pub entity: Option<u64>,
    /// Or its name in the level. Neither: back to the player.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub camera: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct CameraClickParams {
    /// A click at these pixels of the game window (from the top left).
    #[serde(default)]
    pub screen: Option<[f32; 2]>,
    /// Or straight a destination in the world.
    #[serde(default)]
    pub point: Option<[f32; 3]>,
    #[serde(default)]
    pub camera: Option<u64>,
}
