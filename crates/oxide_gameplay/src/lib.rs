//! Oxide's gameplay framework.
//!
//! - [`input`]: abstract actions with remappable bindings, contexts, saving
//!   of bindings;
//! - [`flow`]: game states (menu, match, pause, end) and match
//!   rules ([`flow::GameMode`]);
//! - [`player`]: who plays, their input in each step, the character they move;
//! - [`save`]: saves of `Reflect` components and resources in slots, with
//!   version and migrations, I/O in the IO pool;
//! - [`nav`]: navmesh generated from the physics colliders, paths, agents;
//! - [`ai`]: behavior trees and state machines, from code or RON;
//! - [`character`]: first- and third-person player controllers, set up from
//!   the level (the project templates use them);
//! - [`cameraman`]: the camera rig, third person, top-down and point and
//!   click, with smooth transitions (`docs/cameraman.md`);
//! - [`camera_rail`]: a camera that travels along a spline, and [`view`]: the
//!   camera the game is seen through, with the smooth way from one to another;
//!   [`camera_tour`]: a rail the player goes into and out of with a key
//!   (`docs/camera-rail.md`);
//! - [`mechanisms`]: doors, moving platforms, jump pads and things to pick up;
//! - `online`, with the feature of the same name: the players of other machines
//!   (`docs/multiplayer.md`);
//! - BRP methods for the editor ([`register_methods`]).
//!
//! `oxide_runtime` adds it by itself with the `gameplay` feature (on by
//! default) and re-exports it as `oxide_runtime::gameplay`. See
//! `docs/gameplay-framework.md`.

pub mod ai;
mod brp;
pub mod camera_rail;
pub mod camera_tour;
pub mod cameraman;
pub mod character;
pub mod flow;
pub mod input;
pub mod mechanisms;
pub mod nav;
#[cfg(feature = "online")]
pub mod online;
pub mod player;
mod mover_ghost;
mod rail_gizmos;
pub mod save;
pub mod split_screen;
pub mod view;

use bevy::prelude::*;
use bevy::reflect::TypePath;

pub use brp::register_methods;

/// The whole framework.
#[derive(Default)]
pub struct OxideGameplayPlugin;

impl Plugin for OxideGameplayPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((input::plugin, player::plugin, flow::plugin, save::plugin, nav::plugin, ai::plugin, character::plugin, cameraman::plugin, camera_rail::plugin, camera_tour::plugin, rail_gizmos::plugin, view::plugin, split_screen::plugin));
        app.add_plugins((mechanisms::plugin, mover_ghost::plugin));
        #[cfg(feature = "online")]
        app.add_plugins(online::plugin);
    }
}

/// Who decides and what is shared, for every part that asks: any of them can be used alone.
pub(crate) fn net_core(app: &mut App) {
    if !app.is_plugin_added::<oxide_net::NetCorePlugin>() {
        app.add_plugins(oxide_net::NetCorePlugin);
    }
}

/// Whoever opens levels says so, when the objects of the level are in the world.
pub fn level_opened(world: &mut World) {
    save::level_opened(world, true);
    flow::level_opened(world);
}

/// The components of this crate that are the state of a match: a level does not keep them.
pub const RUNTIME_TYPES: &[&str] = &[
    "oxide_gameplay::player::PlayerState",
    "oxide_gameplay::player::LocalPlayer",
    "oxide_gameplay::player::PlayerInput",
    "oxide_gameplay::player::ControlledBy",
    "oxide_gameplay::player::Controls",
    "oxide_gameplay::ai::senses::Awareness",
    "oxide_gameplay::mechanisms::DoorState",
    "oxide_gameplay::mechanisms::MoverState",
    "oxide_gameplay::mechanisms::Taken",
    "oxide_gameplay::online::CharacterNews",
    "oxide_gameplay::save::left::HangsFrom",
];

/// The types of this crate that are game state: they end up in saves
/// and the hot-restart preserves them (normally the engine's types stay out).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![
        flow::MatchState::type_path(),
        player::PlayerState::type_path(),
        ai::Blackboard::type_path(),
        ai::BehaviorTreeRunner::type_path(),
        ai::StateMachine::type_path(),
        nav::NavAgent::type_path(),
        mechanisms::Inventory::type_path(),
    ]
}

/// To preserve in the hot-restart besides [`persistent_type_paths`]: also the
/// bindings modified during the session.
pub fn hot_restart_type_paths() -> Vec<&'static str> {
    let mut paths = persistent_type_paths();
    paths.push(input::InputMap::type_path());
    paths
}

/// Everything a game needs.
pub mod prelude {
    pub use crate::ai::{
        AiAppExt, AiBudget, AiNoise, AiNoiseMaker, AiQueries, AiSensed, AiSenses, AiSightBlocker, AiSystems, AiTeam, AiVisible, Attitude, Awareness, BbValue, BehaviorTree, BehaviorTreeRunner, BehaviorTrees, Blackboard, BtNode, BtStatus,
        Condition, QueryAnswered, QueryAppExt, QueryAsk, QueryInput, QueryPlace, Sensed, StateChanged, StateMachine, StateMachineDef, StateMachines, TeamRelations, Test,
    };
    pub use crate::camera_rail::{CameraRail, CameraRailCommand, CameraRailSystems, RailAction, RailEnd, RailLook, RailPace, RailPlayer, RailRun, RailTiming, RailTurn};
    pub use crate::cameraman::{
        CameraMode, Cameraman, CameramanAction, CameramanCommand, CameramanPoseSystems, CameramanRig, CameramanSystems,
        PointAndClickSettings, ThirdPersonView, TopDownView,
    };
    pub use crate::camera_tour::{CameraTour, CameraTourState, CameraTourSystems, TourStop};
    pub use crate::character::{
        CharacterControlSystems, FirstPersonCamera, FirstPersonController, PlayerControlSystems, PlayerControls, ThirdPersonController,
        game_running,
    };
    pub use crate::flow::{
        GameFlow, GameMode, GameState, GameplaySystems, InMatch, MatchEnded, MatchResult, MatchScoped, MatchStarted,
        MatchState, PauseRule, PlayerActorSpawner, PlayerPawn, PlayerSpawner, PlayerStart,
    };
    pub use crate::input::{
        ActionDef, ActionKind, ActionState, Binding, BindingsFile, InjectedInput, InputAppExt, InputMap, InputSource,
        Rebinding,
    };
    pub use crate::mechanisms::{Door, DoorLeaf, Inventory, InventoryItem, JumpPad, MechanismSystems, Mover, MoverRun, MoverStart, PickedUp, Pickup};
    pub use crate::nav::{
        CurrentNavMesh, NavAgent, NavMeshIgnore, NavMeshSettings, NavMeshStatus, NavPath, NavPathStatus, NavSystems,
        RebuildNavMesh,
    };
    pub use crate::player::{ControlledBy, Controls, Devices, LocalInput, LocalPawns, LocalPlayer, LocalPlayers, PlayerInput, PlayerState, PlayerSystems};
    pub use oxide_net::prelude::*;
    pub use crate::save::{LoadFinished, SaveFinished, SaveMigrations, SavePolicy, SaveRequest, SaveSettings, SaveStatus, Saveable};
    pub use crate::split_screen::{PlayerView, SplitLayout, SplitScreen};
    pub use crate::view::{GameView, GameViewSystems, ViewBlend, ViewChoice, ViewCommand, ViewTransition};
    pub use crate::OxideGameplayPlugin;
    pub use oxide_spline::{EaseCurve, Spline};
}
