//! AI: blackboard, behavior tree e macchine a stati.
//!
//! Le definizioni (alberi e macchine) sono dati: si scrivono in codice o in
//! file RON, si registrano per nome ([`BehaviorTrees`], [`StateMachines`]) e
//! si possono sostituire a runtime (anche via BRP). Lo stato di ogni agente
//! sta in componenti `Reflect` ([`BehaviorTreeRunner`], [`StateMachine`],
//! [`Blackboard`]), quindi si vede nell'inspector e si salva.
//!
//! Il gioco collega l'AI al mondo in due modi:
//!
//! - scrive fatti nel [`Blackboard`] ("sees_player" = true), che le
//!   condizioni leggono;
//! - implementa le **azioni** come sistemi normali: un sistema guarda
//!   [`BehaviorTreeRunner::is_running`] per la sua azione, fa il lavoro e
//!   chiama `succeed()` o `fail()` quando ha finito.
//!
//! Alberi e macchine si aggiornano in parallelo (un agente per task) in
//! [`AiSystems`], prima di `GameplaySystems`.

pub mod bt;
pub mod fsm;

use std::collections::HashMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub use bt::{ActionOutcome, BehaviorTree, BehaviorTreeRunner, BehaviorTrees, BtKind, BtNode, BtStatus};
pub use fsm::{StateChanged, StateDef, StateMachine, StateMachineDef, StateMachines, Transition};

use crate::flow::GameplaySystems;

/// Un valore del blackboard.
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum BbValue {
    Bool(bool),
    Float(f32),
    Int(i64),
    Vec3(Vec3),
    Text(String),
}

impl From<bool> for BbValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<f32> for BbValue {
    fn from(value: f32) -> Self {
        Self::Float(value)
    }
}

impl From<i64> for BbValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<Vec3> for BbValue {
    fn from(value: Vec3) -> Self {
        Self::Vec3(value)
    }
}

impl From<&str> for BbValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl BbValue {
    /// Il valore come numero, se lo è (i booleani valgono 0 o 1).
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Bool(b) => Some(*b as u8 as f32),
            Self::Float(f) => Some(*f),
            Self::Int(i) => Some(*i as f32),
            _ => None,
        }
    }
}

/// La memoria di un agente: fatti con un nome, letti dalle condizioni.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Blackboard {
    pub values: HashMap<String, BbValue>,
}

impl Blackboard {
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<BbValue>) {
        let key = key.into();
        let value = value.into();
        // Non toccare la mappa se il valore è uguale: la change detection resta pulita.
        if self.values.get(&key) != Some(&value) {
            self.values.insert(key, value);
        }
    }

    pub fn get(&self, key: &str) -> Option<&BbValue> {
        self.values.get(key)
    }

    pub fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }

    /// Vero se la chiave c'è e vale `true` (o un numero diverso da zero).
    pub fn flag(&self, key: &str) -> bool {
        self.get(key).and_then(BbValue::as_f32).is_some_and(|v| v != 0.0)
    }

    pub fn float(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(BbValue::as_f32)
    }

    pub fn vec3(&self, key: &str) -> Option<Vec3> {
        match self.get(key) {
            Some(BbValue::Vec3(v)) => Some(*v),
            _ => None,
        }
    }
}

/// Una verifica su una chiave del blackboard.
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Test {
    /// Vale `true` (o un numero ≠ 0).
    IsTrue,
    /// Manca, o vale `false` / 0.
    IsFalse,
    /// Numero maggiore di.
    Greater(f32),
    /// Numero minore di.
    Less(f32),
    Equals(BbValue),
    Exists,
    Missing,
}

/// Una condizione su una chiave del blackboard. Le combinazioni si fanno con
/// i nodi dell'albero (`Sequence` = e, `Selector` = o) e, nelle macchine a
/// stati, con più condizioni in una transizione (tutte vere).
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Condition {
    pub key: String,
    pub test: Test,
}

impl Condition {
    pub fn new(key: impl Into<String>, test: Test) -> Self {
        Self { key: key.into(), test }
    }

    pub fn is_true(key: impl Into<String>) -> Self {
        Self::new(key, Test::IsTrue)
    }

    pub fn is_false(key: impl Into<String>) -> Self {
        Self::new(key, Test::IsFalse)
    }

    pub fn eval(&self, blackboard: &Blackboard) -> bool {
        let value = blackboard.get(&self.key);
        match &self.test {
            Test::IsTrue => blackboard.flag(&self.key),
            Test::IsFalse => !blackboard.flag(&self.key),
            Test::Greater(limit) => value.and_then(BbValue::as_f32).is_some_and(|v| v > *limit),
            Test::Less(limit) => value.and_then(BbValue::as_f32).is_some_and(|v| v < *limit),
            Test::Equals(expected) => value == Some(expected),
            Test::Exists => value.is_some(),
            Test::Missing => value.is_none(),
        }
    }

    /// Testo leggibile, per debug e inspector.
    pub fn label(&self) -> String {
        match &self.test {
            Test::IsTrue => self.key.clone(),
            Test::IsFalse => format!("!{}", self.key),
            Test::Greater(v) => format!("{} > {v}", self.key),
            Test::Less(v) => format!("{} < {v}", self.key),
            Test::Equals(v) => format!("{} == {v:?}", self.key),
            Test::Exists => format!("has {}", self.key),
            Test::Missing => format!("no {}", self.key),
        }
    }
}

/// Aggiornamento di alberi e macchine, in `Update` prima del gameplay.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AiSystems;

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<BehaviorTrees>()
        .init_resource::<StateMachines>()
        .add_message::<StateChanged>()
        .configure_sets(Update, AiSystems.before(GameplaySystems))
        .add_systems(Update, (fsm::tick_machines, bt::tick_trees).chain().in_set(AiSystems));
}

/// Comodità per registrare definizioni mentre si costruisce l'app.
pub trait AiAppExt {
    fn add_behavior_tree(&mut self, tree: BehaviorTree) -> &mut Self;
    fn add_state_machine(&mut self, machine: StateMachineDef) -> &mut Self;
}

impl AiAppExt for App {
    fn add_behavior_tree(&mut self, tree: BehaviorTree) -> &mut Self {
        self.world_mut().get_resource_or_init::<BehaviorTrees>().insert(tree);
        self
    }

    fn add_state_machine(&mut self, machine: StateMachineDef) -> &mut Self {
        self.world_mut().get_resource_or_init::<StateMachines>().insert(machine);
        self
    }
}
