//! AI: blackboard, behavior trees and state machines.
//!
//! The definitions (trees and machines) are data: they are written in code or in
//! RON files, registered by name ([`BehaviorTrees`], [`StateMachines`]) and
//! can be replaced at runtime (also via BRP). The state of each agent
//! lives in `Reflect` components ([`BehaviorTreeRunner`], [`StateMachine`],
//! [`Blackboard`]), so it shows in the inspector and is saved.
//!
//! The game connects the AI to the world in two ways:
//!
//! - it writes facts into the [`Blackboard`] ("sees_player" = true), which the
//!   conditions read;
//! - it implements the **actions** as normal systems: a system watches
//!   [`BehaviorTreeRunner::is_running`] for its action, does the work and
//!   calls `succeed()` or `fail()` when it is done.
//!
//! What an agent knows of the others is in [`senses`], and the best place to go is found by
//! [`query`]; [`debug`] shows both in the editor (`docs/ai.md`).
//!
//! Trees and machines are updated in parallel (one agent per task) in
//! [`AiSystems`], before `GameplaySystems`.

pub mod bt;
pub mod debug;
pub mod fsm;
mod judge;
pub mod query;
pub mod senses;

use std::collections::HashMap;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub use bt::{ActionOutcome, BehaviorTree, BehaviorTreeRunner, BehaviorTrees, BtKind, BtNode, BtStatus};
pub use query::{AiBudget, AiQueries, Queries, QueryAnswer, QueryAnswered, QueryAppExt, QueryAsk, QueryInput, QueryPlace};
pub use senses::{AiNoise, AiNoiseMaker, AiSensed, AiSenses, AiSightBlocker, AiTeam, AiVisible, Attitude, Awareness, How, Known, Sensed, Sight, TeamRelations};
pub use fsm::{StateChanged, StateDef, StateMachine, StateMachineDef, StateMachines, Transition};

use crate::character::game_running;
use crate::flow::GameplaySystems;

/// A blackboard value.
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
    /// The value as a number, if it is one (booleans are 0 or 1).
    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Bool(b) => Some(*b as u8 as f32),
            Self::Float(f) => Some(*f),
            Self::Int(i) => Some(*i as f32),
            _ => None,
        }
    }
}

/// An agent's memory: named facts, read by the conditions.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Blackboard {
    pub values: HashMap<String, BbValue>,
}

impl Blackboard {
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<BbValue>) {
        let key = key.into();
        let value = value.into();
        // Do not touch the map if the value is the same: change detection stays clean.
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

    /// True if the key exists and is `true` (or a non-zero number).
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

/// A check on a blackboard key.
#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Test {
    /// Is `true` (or a number ≠ 0).
    IsTrue,
    /// Missing, or is `false` / 0.
    IsFalse,
    /// Number greater than.
    Greater(f32),
    /// Number less than.
    Less(f32),
    Equals(BbValue),
    Exists,
    Missing,
}

/// A condition on a blackboard key. Combinations are made with
/// the tree nodes (`Sequence` = and, `Selector` = or) and, in state
/// machines, with several conditions in a transition (all true).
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

    /// Readable text, for debug and inspector.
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

/// Update of trees and machines, in `Update` before gameplay.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AiSystems;

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<BehaviorTrees>()
        .init_resource::<StateMachines>()
        .add_message::<StateChanged>()
        .configure_sets(Update, AiSystems.before(GameplaySystems))
        .add_plugins((query::plugin, senses::plugin, debug::plugin))
        .add_systems(
            Update,
            (
                (senses::wake, senses::show_players, senses::make_noise, senses::sense).chain().run_if(game_running),
                senses::sleep.run_if(not(game_running)),
                fsm::tick_machines,
                bt::tick_trees,
                bt::ask_for_trees,
                query::answer,
            )
                .chain()
                .in_set(AiSystems)
                .run_if(oxide_net::has_authority),
        );
}

/// Convenience for registering definitions while building the app.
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
