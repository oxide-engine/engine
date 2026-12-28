//! Behavior tree.
//!
//! It is written nested ([`BtNode`], from code or RON) and compiled into a
//! flat pre-order vector ([`BehaviorTree`]): each node knows where its subtree
//! ends, so interrupting a branch is a range of indices.
//!
//! Semantics:
//!
//! - `Sequence`: the children in order until one fails. It remembers the running
//!   child, but the conditions (`Check`) before it are re-evaluated on every tick:
//!   if one becomes false the sequence is interrupted (like the usual "observer
//!   abort").
//! - `Selector`: the first child that does not fail. It is reactive: on every tick
//!   it restarts from the first, and if a more important branch becomes valid the
//!   running one is interrupted.
//! - `Action(name)`: done by the game (see the `ai` module). It stays `Running`
//!   until a system calls `succeed()` or `fail()` on the runner.
//! - `Query { query, key }`: asks a query ([`super::query`]) and waits for the answer:
//!   the best place is under `key` in the blackboard. It fails when there is none.
//! - `Check(condition)`, `Wait(seconds)`, `Set { key, value }` on the
//!   blackboard; decorators `Invert`, `Succeed`, `Repeat`, `Cooldown`.
//!
//! Example in RON:
//!
//! ```ron
//! Selector([
//!     Sequence([ Check((key: "sees_player", test: IsTrue)), Action("chase") ]),
//!     Sequence([ Action("pick_patrol_point"), Action("move_to"), Wait(1.0) ]),
//! ])
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::query::{AiQueries, QueryAsk};
use super::{BbValue, Blackboard, Condition};

/// A tree node as it is written (code or RON).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum BtNode {
    Sequence(Vec<BtNode>),
    Selector(Vec<BtNode>),
    Invert(Box<BtNode>),
    /// Always succeeds (a failure becomes success).
    Succeed(Box<BtNode>),
    /// Repeats the child `count` times (0 = forever); fails if the child fails.
    Repeat { count: u32, child: Box<BtNode> },
    /// After a success of the child, fails for `secs` seconds without running it.
    Cooldown { secs: f32, child: Box<BtNode> },
    Check(Condition),
    Action(String),
    Wait(f32),
    Set { key: String, value: BbValue },
    /// The best place, from a `.oxquery`, under `key` in the blackboard.
    Query { query: String, key: String },
}

impl BtNode {
    pub fn sequence(children: impl IntoIterator<Item = BtNode>) -> Self {
        Self::Sequence(children.into_iter().collect())
    }

    pub fn selector(children: impl IntoIterator<Item = BtNode>) -> Self {
        Self::Selector(children.into_iter().collect())
    }

    pub fn action(name: impl Into<String>) -> Self {
        Self::Action(name.into())
    }

    pub fn check(condition: Condition) -> Self {
        Self::Check(condition)
    }

    pub fn wait(secs: f32) -> Self {
        Self::Wait(secs)
    }

    pub fn query(query: impl Into<String>, key: impl Into<String>) -> Self {
        Self::Query { query: query.into(), key: key.into() }
    }

    pub fn invert(child: BtNode) -> Self {
        Self::Invert(Box::new(child))
    }

    pub fn repeat(count: u32, child: BtNode) -> Self {
        Self::Repeat { count, child: Box::new(child) }
    }

    pub fn cooldown(secs: f32, child: BtNode) -> Self {
        Self::Cooldown { secs, child: Box::new(child) }
    }
}

/// Type of a compiled node.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub enum BtKind {
    Sequence,
    Selector,
    Invert,
    Succeed,
    Repeat(u32),
    Cooldown(f32),
    Check(Condition),
    Action(String),
    Wait(f32),
    Set(String, BbValue),
    Query { query: String, key: String },
}

/// A compiled node.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct BtFlatNode {
    pub kind: BtKind,
    pub children: Vec<u32>,
    /// End (exclusive) of the subtree.
    pub end: u32,
    pub depth: u32,
}

impl BtFlatNode {
    /// Readable text of the node.
    pub fn label(&self) -> String {
        match &self.kind {
            BtKind::Sequence => "Sequence".into(),
            BtKind::Selector => "Selector".into(),
            BtKind::Invert => "Invert".into(),
            BtKind::Succeed => "Succeed".into(),
            BtKind::Repeat(0) => "Repeat forever".into(),
            BtKind::Repeat(n) => format!("Repeat ×{n}"),
            BtKind::Cooldown(s) => format!("Cooldown {s}s"),
            BtKind::Check(c) => format!("Check {}", c.label()),
            BtKind::Action(name) => format!("Action {name}"),
            BtKind::Wait(s) => format!("Wait {s}s"),
            BtKind::Set(k, v) => format!("Set {k} = {v:?}"),
            BtKind::Query { query, key } => format!("Query {query} → {key}"),
        }
    }
}

/// A compiled behavior tree, shared among all the agents that use it.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct BehaviorTree {
    pub name: String,
    pub nodes: Vec<BtFlatNode>,
}

impl BehaviorTree {
    pub fn new(name: impl Into<String>, root: &BtNode) -> Self {
        let mut nodes = Vec::new();
        compile(root, 0, &mut nodes);
        Self { name: name.into(), nodes }
    }

    /// Reads the tree from RON text (the root node).
    pub fn from_ron(name: impl Into<String>, text: &str) -> Result<Self, String> {
        let root: BtNode = ron::from_str(text).map_err(|err| err.to_string())?;
        Ok(Self::new(name, &root))
    }

    /// Reads the tree from a RON file; the name is the file's without extensions.
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
        let name = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.split('.').next()).unwrap_or("tree");
        Self::from_ron(name, &text).map_err(|err| format!("{}: {err}", path.display()))
    }
}

fn compile(node: &BtNode, depth: u32, out: &mut Vec<BtFlatNode>) -> u32 {
    let index = out.len() as u32;
    let (kind, children): (BtKind, Vec<&BtNode>) = match node {
        BtNode::Sequence(c) => (BtKind::Sequence, c.iter().collect()),
        BtNode::Selector(c) => (BtKind::Selector, c.iter().collect()),
        BtNode::Invert(c) => (BtKind::Invert, vec![c]),
        BtNode::Succeed(c) => (BtKind::Succeed, vec![c]),
        BtNode::Repeat { count, child } => (BtKind::Repeat(*count), vec![child]),
        BtNode::Cooldown { secs, child } => (BtKind::Cooldown(*secs), vec![child]),
        BtNode::Check(c) => (BtKind::Check(c.clone()), vec![]),
        BtNode::Action(name) => (BtKind::Action(name.clone()), vec![]),
        BtNode::Wait(s) => (BtKind::Wait(*s), vec![]),
        BtNode::Set { key, value } => (BtKind::Set(key.clone(), value.clone()), vec![]),
        BtNode::Query { query, key } => (BtKind::Query { query: query.clone(), key: key.clone() }, vec![]),
    };
    out.push(BtFlatNode { kind, children: Vec::new(), end: 0, depth });
    let ids: Vec<u32> = children.into_iter().map(|c| compile(c, depth + 1, out)).collect();
    let end = out.len() as u32;
    out[index as usize].children = ids;
    out[index as usize].end = end;
    index
}

/// The registered trees, by name.
#[derive(Resource, Default, Clone)]
pub struct BehaviorTrees(pub HashMap<String, Arc<BehaviorTree>>);

impl BehaviorTrees {
    pub fn insert(&mut self, tree: BehaviorTree) {
        self.0.insert(tree.name.clone(), Arc::new(tree));
    }

    pub fn get(&self, name: &str) -> Option<&Arc<BehaviorTree>> {
        self.0.get(name)
    }
}

/// Result of a node at a tick.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BtStatus {
    /// Not touched in this tick.
    #[default]
    Idle,
    Running,
    Success,
    Failure,
}

/// How the running action is going (written by the game).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionOutcome {
    #[default]
    Running,
    Success,
    Failure,
}

/// Memory of a node between one tick and the next.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeMemory {
    /// Sequence: the running child.
    pub child: u32,
    /// Wait: seconds elapsed.
    pub timer: f32,
    /// Repeat: repetitions done.
    pub count: u32,
    /// Cooldown: ready from this instant (runner time).
    pub ready_at: f32,
}

/// Runs a behavior tree on this entity.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(super::Blackboard)]
pub struct BehaviorTreeRunner {
    /// Name of the tree in [`BehaviorTrees`]. Changing it restarts from scratch.
    pub tree: String,
    pub enabled: bool,
    /// Result of the root at the last tick.
    pub status: BtStatus,
    /// The running action (name and node index).
    pub action: Option<String>,
    pub action_node: Option<u32>,
    /// Written by the game with `succeed()` / `fail()`.
    pub outcome: ActionOutcome,
    /// For how many seconds the action has been running.
    pub action_secs: f32,
    /// Outcome of each node at the last tick (for debug and inspector).
    pub node_status: Vec<BtStatus>,
    pub memory: Vec<NodeMemory>,
    /// Runner time (game seconds since it started).
    pub time: f32,
    /// The tree the memories were prepared with.
    loaded: String,
    /// The `Query` node that waits for its answer.
    #[reflect(ignore)]
    asked: Option<u32>,
}

impl Default for BehaviorTreeRunner {
    fn default() -> Self {
        Self::new("")
    }
}

impl BehaviorTreeRunner {
    pub fn new(tree: impl Into<String>) -> Self {
        Self {
            tree: tree.into(),
            enabled: true,
            status: BtStatus::Idle,
            action: None,
            action_node: None,
            outcome: ActionOutcome::Running,
            action_secs: 0.0,
            node_status: Vec::new(),
            memory: Vec::new(),
            time: 0.0,
            loaded: String::new(),
            asked: None,
        }
    }

    /// Is the action `name` running, and has the game not yet said how it went?
    pub fn is_running(&self, name: &str) -> bool {
        self.action.as_deref() == Some(name) && self.outcome == ActionOutcome::Running
    }

    /// The running action succeeded.
    pub fn succeed(&mut self) {
        self.outcome = ActionOutcome::Success;
    }

    /// The running action failed.
    pub fn fail(&mut self) {
        self.outcome = ActionOutcome::Failure;
    }

    /// Restarts from scratch (memories cleared, no action running).
    pub fn reset(&mut self) {
        let tree = std::mem::take(&mut self.tree);
        let enabled = self.enabled;
        *self = Self::new(tree);
        self.enabled = enabled;
    }
}

/// One tick of the tree on an agent.
pub fn tick(tree: &BehaviorTree, runner: &mut BehaviorTreeRunner, blackboard: &mut Blackboard, dt: f32) -> BtStatus {
    if runner.loaded != tree.name || runner.memory.len() != tree.nodes.len() {
        runner.reset();
        runner.loaded = tree.name.clone();
        runner.memory = vec![NodeMemory::default(); tree.nodes.len()];
    }
    runner.time += dt;
    if runner.action.is_some() {
        runner.action_secs += dt;
    }
    runner.node_status.clear();
    runner.node_status.resize(tree.nodes.len(), BtStatus::Idle);
    let mut ctx = Ctx { tree, runner, blackboard, dt };
    let status = ctx.tick(0);
    if status != BtStatus::Running {
        // The root has finished: at the next tick it restarts from scratch.
        ctx.abort(0);
    }
    ctx.runner.status = status;
    status
}

struct Ctx<'a> {
    tree: &'a BehaviorTree,
    runner: &'a mut BehaviorTreeRunner,
    blackboard: &'a mut Blackboard,
    dt: f32,
}

impl Ctx<'_> {
    fn tick(&mut self, index: u32) -> BtStatus {
        let node = &self.tree.nodes[index as usize];
        let status = match &node.kind {
            BtKind::Sequence => self.sequence(index),
            BtKind::Selector => self.selector(index),
            BtKind::Invert => match self.tick(node.children[0]) {
                BtStatus::Success => BtStatus::Failure,
                BtStatus::Failure => BtStatus::Success,
                other => other,
            },
            BtKind::Succeed => match self.tick(node.children[0]) {
                BtStatus::Failure => BtStatus::Success,
                other => other,
            },
            BtKind::Repeat(count) => {
                let child = node.children[0];
                match self.tick(child) {
                    BtStatus::Success => {
                        self.abort(child);
                        let memory = &mut self.runner.memory[index as usize];
                        memory.count += 1;
                        if *count > 0 && memory.count >= *count {
                            memory.count = 0;
                            BtStatus::Success
                        } else {
                            BtStatus::Running
                        }
                    }
                    BtStatus::Failure => {
                        self.runner.memory[index as usize].count = 0;
                        BtStatus::Failure
                    }
                    other => other,
                }
            }
            BtKind::Cooldown(secs) => {
                if self.runner.time < self.runner.memory[index as usize].ready_at {
                    BtStatus::Failure
                } else {
                    let status = self.tick(node.children[0]);
                    if status == BtStatus::Success {
                        self.runner.memory[index as usize].ready_at = self.runner.time + secs;
                    }
                    status
                }
            }
            BtKind::Check(condition) => {
                if condition.eval(self.blackboard) { BtStatus::Success } else { BtStatus::Failure }
            }
            BtKind::Action(name) => self.action(index, name),
            // An action the engine does (`answer_trees`).
            BtKind::Query { query, .. } => self.action(index, query),
            BtKind::Wait(secs) => {
                let memory = &mut self.runner.memory[index as usize];
                memory.timer += self.dt;
                if memory.timer >= *secs {
                    memory.timer = 0.0;
                    BtStatus::Success
                } else {
                    BtStatus::Running
                }
            }
            BtKind::Set(key, value) => {
                self.blackboard.set(key.clone(), value.clone());
                BtStatus::Success
            }
        };
        self.runner.node_status[index as usize] = status;
        status
    }

    fn sequence(&mut self, index: u32) -> BtStatus {
        let children = &self.tree.nodes[index as usize].children;
        let current = self.runner.memory[index as usize].child as usize;
        // The conditions already passed are re-evaluated: if one became false
        // the running branch is interrupted.
        for &child in &children[..current.min(children.len())] {
            if matches!(self.tree.nodes[child as usize].kind, BtKind::Check(_)) && self.tick(child) == BtStatus::Failure {
                self.abort(index);
                return BtStatus::Failure;
            }
        }
        for (i, &child) in children.iter().enumerate().skip(current) {
            match self.tick(child) {
                BtStatus::Running => {
                    self.runner.memory[index as usize].child = i as u32;
                    return BtStatus::Running;
                }
                BtStatus::Failure => {
                    self.abort(index);
                    return BtStatus::Failure;
                }
                _ => {}
            }
        }
        self.abort(index);
        BtStatus::Success
    }

    fn selector(&mut self, index: u32) -> BtStatus {
        let children = self.tree.nodes[index as usize].children.clone();
        for (i, &child) in children.iter().enumerate() {
            let status = self.tick(child);
            if status != BtStatus::Failure {
                // The less important running branches are interrupted.
                for &later in &children[i + 1..] {
                    self.abort(later);
                }
                return status;
            }
        }
        BtStatus::Failure
    }

    fn action(&mut self, index: u32, name: &str) -> BtStatus {
        if self.runner.action_node == Some(index) {
            let outcome = self.runner.outcome;
            return match outcome {
                ActionOutcome::Running => BtStatus::Running,
                ActionOutcome::Success | ActionOutcome::Failure => {
                    self.clear_action();
                    if outcome == ActionOutcome::Success { BtStatus::Success } else { BtStatus::Failure }
                }
            };
        }
        // New action (the old one, if there was one, is interrupted).
        self.runner.action = Some(name.to_owned());
        self.runner.action_node = Some(index);
        self.runner.outcome = ActionOutcome::Running;
        self.runner.action_secs = 0.0;
        self.runner.asked = None;
        BtStatus::Running
    }

    fn clear_action(&mut self) {
        self.runner.action = None;
        self.runner.action_node = None;
        self.runner.outcome = ActionOutcome::Running;
        self.runner.action_secs = 0.0;
    }

    /// Clears the memory of a subtree and interrupts its action.
    fn abort(&mut self, index: u32) {
        let end = self.tree.nodes[index as usize].end;
        for memory in &mut self.runner.memory[index as usize..end as usize] {
            *memory = NodeMemory { ready_at: memory.ready_at, ..default() };
        }
        if self.runner.action_node.is_some_and(|node| node >= index && node < end) {
            self.clear_action();
        }
    }
}

/// The `Query` nodes: asks for the trees that got to one, and tells them how it went.
pub(crate) fn ask_for_trees(mut commands: Commands, trees: Res<BehaviorTrees>, mut agents: Query<(Entity, &mut BehaviorTreeRunner, Option<&mut AiQueries>)>) {
    for (agent, mut runner, queries) in &mut agents {
        if runner.outcome != ActionOutcome::Running {
            continue;
        }
        let Some(node) = runner.action_node else { continue };
        let Some(BtKind::Query { query, key }) = trees.get(&runner.tree).and_then(|tree| tree.nodes.get(node as usize)).map(|node| &node.kind) else { continue };
        let Some(mut queries) = queries else {
            commands.entity(agent).try_insert(AiQueries::default());
            continue;
        };
        // The answer to a question of before the node began is not its answer.
        if runner.asked != Some(node) {
            if !queries.is_waiting(key) {
                queries.ask(QueryAsk::new(query.clone(), key.clone()));
                runner.asked = Some(node);
            }
        } else if !queries.is_waiting(key) {
            let found = queries.answer(key).is_some_and(|answer| answer.best.is_some());
            runner.asked = None;
            if found { runner.succeed() } else { runner.fail() }
        }
    }
}

/// Updates all the trees, one agent per task.
pub(crate) fn tick_trees(time: Res<Time>, trees: Res<BehaviorTrees>, mut agents: Query<(&mut BehaviorTreeRunner, &mut Blackboard)>) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return; // paused
    }
    agents.par_iter_mut().for_each(|(mut runner, mut blackboard)| {
        if !runner.enabled {
            return;
        }
        match trees.get(&runner.tree) {
            Some(tree) => {
                tick(tree, &mut runner, &mut blackboard, dt);
            }
            None => {
                if runner.status != BtStatus::Failure {
                    warn_once!("ai: behavior tree \"{}\" is not registered", runner.tree);
                    runner.status = BtStatus::Failure;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::Condition;

    const HUNTER: &str = r#"
        Selector([
            Sequence([ Check((key: "sees_player", test: IsTrue)), Action("chase") ]),
            Sequence([ Action("pick_point"), Action("move_to"), Wait(0.5), Set(key: "patrols", value: Int(1)) ]),
        ])
    "#;

    fn run(tree: &BehaviorTree, runner: &mut BehaviorTreeRunner, bb: &mut Blackboard) -> BtStatus {
        tick(tree, runner, bb, 0.1)
    }

    #[test]
    fn ron_tree_patrols_chases_and_aborts() {
        let tree = BehaviorTree::from_ron("hunter", HUNTER).unwrap();
        assert_eq!(tree.nodes.len(), 9);
        let mut runner = BehaviorTreeRunner::new("hunter");
        let mut bb = Blackboard::default();

        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert!(runner.is_running("pick_point"));
        runner.succeed();
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("move_to"), "{:?}", runner.action);

        // The player appears: the chase branch interrupts the patrol.
        bb.set("sees_player", true);
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("chase"));
        // It loses sight of him: the chase sequence is interrupted and it restarts
        // from the patrol, from the beginning.
        bb.set("sees_player", false);
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("pick_point"), "{:?}", runner.action);

        runner.succeed();
        run(&tree, &mut runner, &mut bb);
        runner.succeed();
        // move_to succeeded → Wait 0.5 s.
        for _ in 0..4 {
            assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
            assert!(runner.action.is_none());
        }
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Success);
        assert_eq!(bb.get("patrols"), Some(&BbValue::Int(1)));
        // The root has finished: it restarts from scratch.
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("pick_point"));
    }

    #[test]
    fn decorators() {
        let root = BtNode::sequence([
            BtNode::repeat(3, BtNode::Set { key: "x".into(), value: BbValue::Bool(true) }),
            BtNode::invert(BtNode::check(Condition::is_false("x"))),
            BtNode::cooldown(1.0, BtNode::action("shoot")),
        ]);
        let tree = BehaviorTree::new("deco", &root);
        let mut runner = BehaviorTreeRunner::new("deco");
        let mut bb = Blackboard::default();
        // Repeat ×3: two ticks running, at the third it succeeds and moves on.
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert!(runner.is_running("shoot"));
        runner.succeed();
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Success);
        // In cooldown: the sequence fails until 1 s passes.
        let mut failures = 0;
        for _ in 0..20 {
            if run(&tree, &mut runner, &mut bb) == BtStatus::Failure {
                failures += 1;
            }
            if runner.is_running("shoot") {
                break;
            }
        }
        assert!(failures >= 2, "{failures}");
        assert!(runner.is_running("shoot"));
    }
}
