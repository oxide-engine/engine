//! Behavior tree.
//!
//! Si scrive annidato ([`BtNode`], da codice o da RON) e si compila in un
//! vettore piatto in pre-ordine ([`BehaviorTree`]): ogni nodo sa dove finisce
//! il suo sottoalbero, così interrompere un ramo è un intervallo di indici.
//!
//! Semantica:
//!
//! - `Sequence`: i figli in ordine finché uno fallisce. Ricorda il figlio in
//!   corso, ma le condizioni (`Check`) prima di lui si rivalutano a ogni tick:
//!   se una diventa falsa la sequenza si interrompe (come gli "observer
//!   abort" di Unreal).
//! - `Selector`: il primo figlio che non fallisce. È reattivo: a ogni tick
//!   riparte dal primo, e se un ramo più importante diventa valido quello in
//!   corso viene interrotto.
//! - `Action(nome)`: la fa il gioco (vedi il modulo `ai`). Resta `Running`
//!   finché un sistema non chiama `succeed()` o `fail()` sul runner.
//! - `Check(condizione)`, `Wait(secondi)`, `Set { key, value }` sul
//!   blackboard; decoratori `Invert`, `Succeed`, `Repeat`, `Cooldown`.
//!
//! Esempio in RON:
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

use super::{BbValue, Blackboard, Condition};

/// Un nodo dell'albero come lo si scrive (codice o RON).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum BtNode {
    Sequence(Vec<BtNode>),
    Selector(Vec<BtNode>),
    Invert(Box<BtNode>),
    /// Riesce sempre (un fallimento diventa successo).
    Succeed(Box<BtNode>),
    /// Ripete il figlio `count` volte (0 = per sempre); fallisce se il figlio fallisce.
    Repeat { count: u32, child: Box<BtNode> },
    /// Dopo un successo del figlio, fallisce per `secs` secondi senza eseguirlo.
    Cooldown { secs: f32, child: Box<BtNode> },
    Check(Condition),
    Action(String),
    Wait(f32),
    Set { key: String, value: BbValue },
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

/// Tipo di un nodo compilato.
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
}

/// Un nodo compilato.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub struct BtFlatNode {
    pub kind: BtKind,
    pub children: Vec<u32>,
    /// Fine (esclusa) del sottoalbero.
    pub end: u32,
    pub depth: u32,
}

impl BtFlatNode {
    /// Testo leggibile del nodo.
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
        }
    }
}

/// Un behavior tree compilato, condiviso fra tutti gli agenti che lo usano.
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

    /// Legge l'albero da testo RON (il nodo radice).
    pub fn from_ron(name: impl Into<String>, text: &str) -> Result<Self, String> {
        let root: BtNode = ron::from_str(text).map_err(|err| err.to_string())?;
        Ok(Self::new(name, &root))
    }

    /// Legge l'albero da un file RON; il nome è quello del file senza estensioni.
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
    };
    out.push(BtFlatNode { kind, children: Vec::new(), end: 0, depth });
    let ids: Vec<u32> = children.into_iter().map(|c| compile(c, depth + 1, out)).collect();
    let end = out.len() as u32;
    out[index as usize].children = ids;
    out[index as usize].end = end;
    index
}

/// Gli alberi registrati, per nome.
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

/// Risultato di un nodo a un tick.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BtStatus {
    /// Non toccato in questo tick.
    #[default]
    Idle,
    Running,
    Success,
    Failure,
}

/// Come sta andando l'azione in corso (lo scrive il gioco).
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionOutcome {
    #[default]
    Running,
    Success,
    Failure,
}

/// Memoria di un nodo fra un tick e l'altro.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
pub struct NodeMemory {
    /// Sequence: il figlio in corso.
    pub child: u32,
    /// Wait: secondi passati.
    pub timer: f32,
    /// Repeat: ripetizioni fatte.
    pub count: u32,
    /// Cooldown: pronto da quest'istante (tempo del runner).
    pub ready_at: f32,
}

/// Esegue un behavior tree su questa entità.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(super::Blackboard)]
pub struct BehaviorTreeRunner {
    /// Nome dell'albero in [`BehaviorTrees`]. Cambiarlo riparte da capo.
    pub tree: String,
    pub enabled: bool,
    /// Risultato della radice all'ultimo tick.
    pub status: BtStatus,
    /// L'azione in corso (nome e indice del nodo).
    pub action: Option<String>,
    pub action_node: Option<u32>,
    /// Lo scrive il gioco con `succeed()` / `fail()`.
    pub outcome: ActionOutcome,
    /// Da quanti secondi è in corso l'azione.
    pub action_secs: f32,
    /// Esito di ogni nodo all'ultimo tick (per debug e inspector).
    pub node_status: Vec<BtStatus>,
    pub memory: Vec<NodeMemory>,
    /// Tempo del runner (secondi di gioco da quando è partito).
    pub time: f32,
    /// L'albero con cui sono state preparate le memorie.
    loaded: String,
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
        }
    }

    /// È in corso l'azione `name`, e il gioco non ha ancora detto com'è andata?
    pub fn is_running(&self, name: &str) -> bool {
        self.action.as_deref() == Some(name) && self.outcome == ActionOutcome::Running
    }

    /// L'azione in corso è riuscita.
    pub fn succeed(&mut self) {
        self.outcome = ActionOutcome::Success;
    }

    /// L'azione in corso è fallita.
    pub fn fail(&mut self) {
        self.outcome = ActionOutcome::Failure;
    }

    /// Riparte da capo (memorie azzerate, nessuna azione in corso).
    pub fn reset(&mut self) {
        let tree = std::mem::take(&mut self.tree);
        let enabled = self.enabled;
        *self = Self::new(tree);
        self.enabled = enabled;
    }
}

/// Un tick dell'albero su un agente.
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
        // La radice ha finito: al prossimo tick si riparte da capo.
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
        // Le condizioni già superate si rivalutano: se una è diventata falsa
        // il ramo in corso si interrompe.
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
                // I rami meno importanti in corso si interrompono.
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
        // Nuova azione (quella vecchia, se c'era, è interrotta).
        self.runner.action = Some(name.to_owned());
        self.runner.action_node = Some(index);
        self.runner.outcome = ActionOutcome::Running;
        self.runner.action_secs = 0.0;
        BtStatus::Running
    }

    fn clear_action(&mut self) {
        self.runner.action = None;
        self.runner.action_node = None;
        self.runner.outcome = ActionOutcome::Running;
        self.runner.action_secs = 0.0;
    }

    /// Azzera la memoria di un sottoalbero e interrompe la sua azione.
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

/// Aggiorna tutti gli alberi, un agente per task.
pub(crate) fn tick_trees(time: Res<Time>, trees: Res<BehaviorTrees>, mut agents: Query<(&mut BehaviorTreeRunner, &mut Blackboard)>) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return; // in pausa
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

        // Il giocatore compare: il ramo di caccia interrompe la pattuglia.
        bb.set("sees_player", true);
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("chase"));
        // Lo perde di vista: la sequenza di caccia si interrompe e si riparte
        // dalla pattuglia, dall'inizio.
        bb.set("sees_player", false);
        run(&tree, &mut runner, &mut bb);
        assert!(runner.is_running("pick_point"), "{:?}", runner.action);

        runner.succeed();
        run(&tree, &mut runner, &mut bb);
        runner.succeed();
        // move_to riuscito → Wait 0.5 s.
        for _ in 0..4 {
            assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
            assert!(runner.action.is_none());
        }
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Success);
        assert_eq!(bb.get("patrols"), Some(&BbValue::Int(1)));
        // La radice ha finito: si riparte da capo.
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
        // Repeat ×3: due tick in corso, al terzo riesce e si passa avanti.
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Running);
        assert!(runner.is_running("shoot"));
        runner.succeed();
        assert_eq!(run(&tree, &mut runner, &mut bb), BtStatus::Success);
        // In cooldown: la sequenza fallisce finché non passa 1 s.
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
