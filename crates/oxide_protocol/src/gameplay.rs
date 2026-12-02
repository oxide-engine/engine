//! Metodi BRP del gameplay framework (`oxide_gameplay`), lato gioco.
//!
//! Esistono solo nei giochi con la feature `gameplay` di `oxide_runtime`
//! (attiva di default). Le risposte sono JSON descritto in
//! `docs/gameplay-framework.md`; qui ci sono i nomi e i parametri.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Parametri facoltativi: [`super::GameCommand`]. Risponde con stato di
    /// gioco, regole e partita in corso.
    pub const GAMEPLAY_STATE: &str = "oxide.gameplay.state";
    /// Parametri: [`super::SaveSlot`]. Accoda un salvataggio (scritto nel
    /// thread di IO); l'esito si legge con [`GAMEPLAY_SAVES`].
    pub const GAMEPLAY_SAVE: &str = "oxide.gameplay.save";
    /// Parametri: [`super::SaveSlot`]. Accoda un caricamento.
    pub const GAMEPLAY_LOAD: &str = "oxide.gameplay.load";
    /// Nessun parametro. Slot su disco, operazioni in corso, ultimo esito.
    pub const GAMEPLAY_SAVES: &str = "oxide.gameplay.saves";
    /// Nessun parametro. Contesti, azioni, binding e valori correnti.
    pub const INPUT_ACTIONS: &str = "oxide.input.actions";
    /// Parametri: [`super::InputRebind`].
    pub const INPUT_REBIND: &str = "oxide.input.rebind";
    /// Parametri: [`super::InputInject`]. Input simulato.
    pub const INPUT_INJECT: &str = "oxide.input.inject";
    /// Parametri facoltativi: [`super::DebugDraw`]; senza parametri inverte.
    pub const NAV_DEBUG_DRAW: &str = "oxide.nav.debug_draw";
    /// Parametri facoltativi: [`super::NavInfo`]. Stato della navmesh e, se
    /// chiesti, i suoi poligoni (per disegnarla nell'editor).
    pub const NAV_INFO: &str = "oxide.nav.info";
    /// Parametri: [`super::NavPathQuery`]. Risponde con i punti del percorso.
    pub const NAV_PATH: &str = "oxide.nav.path";
    /// Nessun parametro. Rigenera la navmesh.
    pub const NAV_REBUILD: &str = "oxide.nav.rebuild";
    /// Nessun parametro. Le entità con behavior tree o macchina a stati.
    pub const AI_AGENTS: &str = "oxide.ai.agents";
    /// Parametri: [`super::AiEntity`]. Albero attivo con l'esito di ogni nodo,
    /// azione in corso, stato della macchina e blackboard.
    pub const AI_INSPECT: &str = "oxide.ai.inspect";
    /// Parametri: [`super::AiDefinition`]. Registra (o sostituisce) un albero
    /// o una macchina scritti in RON.
    pub const AI_DEFINE: &str = "oxide.ai.define";
}

/// Comando del flusso di gioco.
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

/// Rimappatura: `source` è un `InputSource` di `oxide_gameplay` in JSON
/// (per esempio `{"Key": "KeyJ"}`), oppure `listen: true` per assegnare il
/// prossimo tasto premuto nel gioco.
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

/// Input simulato: `value` tiene premuta l'azione (`null` la rilascia),
/// `tap` la preme per un frame.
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
    /// Includi i poligoni (quadrilateri `[[x, y, z]; 4]`).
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
    /// L'entità come la scrive BRP (bit dell'`Entity`).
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
    /// Nome dell'albero (per le macchine conta il `name` nel RON).
    #[serde(default)]
    pub name: String,
    pub ron: String,
}
