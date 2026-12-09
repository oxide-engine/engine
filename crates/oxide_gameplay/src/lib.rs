//! Il gameplay framework di Oxide.
//!
//! - [`input`]: azioni astratte con binding rimappabili, contesti, salvataggio
//!   dei binding;
//! - [`flow`]: stati di gioco (menu, partita, pausa, fine) e regole della
//!   partita ([`flow::GameMode`]);
//! - [`save`]: salvataggi di componenti e risorse `Reflect` in slot, con
//!   versione e migrazioni, I/O nel pool di IO;
//! - [`nav`]: navmesh generata dai collider della fisica, percorsi, agenti;
//! - [`ai`]: behavior tree e macchine a stati, da codice o da RON;
//! - [`character`]: first- and third-person player controllers, set up from
//!   the level (the project templates use them);
//! - metodi BRP per l'editor ([`register_methods`]).
//!
//! `oxide_runtime` lo aggiunge da solo con la feature `gameplay` (attiva di
//! default) e lo riesporta come `oxide_runtime::gameplay`. Vedi
//! `docs/gameplay-framework.md`.

pub mod ai;
mod brp;
pub mod character;
pub mod flow;
pub mod input;
pub mod nav;
pub mod save;

use bevy::prelude::*;
use bevy::reflect::TypePath;

pub use brp::register_methods;

/// Tutto il framework.
#[derive(Default)]
pub struct OxideGameplayPlugin;

impl Plugin for OxideGameplayPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((input::plugin, flow::plugin, save::plugin, nav::plugin, ai::plugin, character::plugin));
    }
}

/// I tipi di questo crate che sono stato di gioco: finiscono nei salvataggi
/// e l'hot-restart li preserva (di norma i tipi dell'engine restano fuori).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![
        flow::MatchState::type_path(),
        ai::Blackboard::type_path(),
        ai::BehaviorTreeRunner::type_path(),
        ai::StateMachine::type_path(),
        nav::NavAgent::type_path(),
    ]
}

/// Da preservare nell'hot-restart oltre a [`persistent_type_paths`]: anche i
/// binding modificati durante la sessione.
pub fn hot_restart_type_paths() -> Vec<&'static str> {
    let mut paths = persistent_type_paths();
    paths.push(input::InputMap::type_path());
    paths
}

/// Tutto quello che serve a un gioco.
pub mod prelude {
    pub use crate::ai::{
        AiAppExt, AiSystems, BbValue, BehaviorTree, BehaviorTreeRunner, BehaviorTrees, Blackboard, BtNode, BtStatus,
        Condition, StateChanged, StateMachine, StateMachineDef, StateMachines, Test,
    };
    pub use crate::character::{
        CharacterControlSystems, FirstPersonCamera, FirstPersonController, ThirdPersonCamera, ThirdPersonController, game_running,
    };
    pub use crate::flow::{
        GameFlow, GameMode, GameState, GameplaySystems, InMatch, MatchEnded, MatchResult, MatchScoped, MatchStarted,
        MatchState, PlayerPawn, PlayerSpawner, PlayerStart,
    };
    pub use crate::input::{
        ActionDef, ActionKind, ActionState, Binding, BindingsFile, InjectedInput, InputAppExt, InputMap, InputSource,
        Rebinding,
    };
    pub use crate::nav::{
        CurrentNavMesh, NavAgent, NavMeshIgnore, NavMeshSettings, NavMeshStatus, NavPath, NavPathStatus, NavSystems,
        RebuildNavMesh,
    };
    pub use crate::save::{LoadFinished, SaveFinished, SaveMigrations, SavePolicy, SaveRequest, SaveSettings, SaveStatus, Saveable};
    pub use crate::OxideGameplayPlugin;
}
