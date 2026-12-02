//! Macchine a stati finiti.
//!
//! Una macchina è un dato ([`StateMachineDef`], da codice o RON): stati con
//! transizioni in uscita. Una transizione scatta quando tutte le sue
//! condizioni sul [`Blackboard`] sono vere e lo stato dura da almeno
//! `after_secs`. Si controllano in ordine e scatta la prima.
//!
//! Uno stato può nominare un behavior tree (`tree`): entrando nello stato il
//! [`BehaviorTreeRunner`] dell'entità passa a quell'albero. Lo stato corrente
//! è anche nel blackboard alla chiave `"state"`.
//!
//! ```ron
//! (
//!     name: "guard",
//!     initial: "Patrol",
//!     states: [
//!         (name: "Patrol", transitions: [(to: "Chase", when: [(key: "sees_player", test: IsTrue)])]),
//!         (name: "Chase", transitions: [(to: "Return", when: [(key: "sees_player", test: IsFalse)], after_secs: 1.0)]),
//!         (name: "Return", transitions: [(to: "Patrol", when: [(key: "at_home", test: IsTrue)])]),
//!     ],
//! )
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::{BbValue, Blackboard, Condition};
use super::bt::BehaviorTreeRunner;

#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Transition {
    pub to: String,
    /// Tutte vere (vuoto = sempre).
    #[serde(default)]
    pub when: Vec<Condition>,
    /// Lo stato deve durare almeno tanto.
    #[serde(default)]
    pub after_secs: f32,
}

#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StateDef {
    pub name: String,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    /// Behavior tree da eseguire in questo stato.
    #[serde(default)]
    pub tree: Option<String>,
}

#[derive(Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct StateMachineDef {
    pub name: String,
    pub initial: String,
    pub states: Vec<StateDef>,
}

impl StateMachineDef {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        let def: Self = ron::from_str(text).map_err(|err| err.to_string())?;
        def.validate()?;
        Ok(def)
    }

    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
        Self::from_ron(&text).map_err(|err| format!("{}: {err}", path.display()))
    }

    /// Ogni transizione va verso uno stato che esiste, e così lo stato iniziale.
    pub fn validate(&self) -> Result<(), String> {
        let known = |name: &str| self.states.iter().any(|s| s.name == name);
        if !known(&self.initial) {
            return Err(format!("initial state \"{}\" does not exist", self.initial));
        }
        for state in &self.states {
            for transition in &state.transitions {
                if !known(&transition.to) {
                    return Err(format!("\"{}\" → \"{}\": state does not exist", state.name, transition.to));
                }
            }
        }
        Ok(())
    }

    pub fn state(&self, name: &str) -> Option<&StateDef> {
        self.states.iter().find(|s| s.name == name)
    }
}

/// Le macchine registrate, per nome.
#[derive(Resource, Default, Clone)]
pub struct StateMachines(pub HashMap<String, Arc<StateMachineDef>>);

impl StateMachines {
    pub fn insert(&mut self, def: StateMachineDef) {
        self.0.insert(def.name.clone(), Arc::new(def));
    }

    pub fn get(&self, name: &str) -> Option<&Arc<StateMachineDef>> {
        self.0.get(name)
    }
}

/// Esegue una macchina a stati su questa entità.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
#[require(Blackboard)]
pub struct StateMachine {
    /// Nome della macchina in [`StateMachines`].
    pub machine: String,
    pub enabled: bool,
    /// Stato corrente (vuoto finché non parte).
    pub current: String,
    pub previous: String,
    pub time_in_state: f32,
    /// Vero nel frame in cui si è entrati nello stato.
    pub just_entered: bool,
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new("")
    }
}

impl StateMachine {
    pub fn new(machine: impl Into<String>) -> Self {
        Self {
            machine: machine.into(),
            enabled: true,
            current: String::new(),
            previous: String::new(),
            time_in_state: 0.0,
            just_entered: false,
        }
    }

    pub fn is(&self, state: &str) -> bool {
        self.current == state
    }
}

/// Una macchina ha cambiato stato.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct StateChanged {
    pub entity: Entity,
    pub from: String,
    pub to: String,
}

/// Un passo della macchina: restituisce il nuovo stato se è cambiato.
pub fn step(def: &StateMachineDef, machine: &mut StateMachine, blackboard: &Blackboard, dt: f32) -> Option<String> {
    machine.just_entered = false;
    if machine.current.is_empty() || def.state(&machine.current).is_none() {
        machine.previous = std::mem::take(&mut machine.current);
        machine.current = def.initial.clone();
        machine.time_in_state = 0.0;
        machine.just_entered = true;
        return Some(machine.current.clone());
    }
    machine.time_in_state += dt;
    let state = def.state(&machine.current)?;
    let fired = state
        .transitions
        .iter()
        .find(|t| machine.time_in_state >= t.after_secs && t.when.iter().all(|c| c.eval(blackboard)))?;
    machine.previous = std::mem::replace(&mut machine.current, fired.to.clone());
    machine.time_in_state = 0.0;
    machine.just_entered = true;
    Some(machine.current.clone())
}

pub(crate) fn tick_machines(
    time: Res<Time>,
    machines: Res<StateMachines>,
    mut agents: Query<(Entity, &mut StateMachine, &mut Blackboard, Option<&mut BehaviorTreeRunner>)>,
    mut changed: MessageWriter<StateChanged>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return; // in pausa
    }
    let transitions = std::sync::Mutex::new(Vec::new());
    agents.par_iter_mut().for_each(|(entity, mut machine, mut blackboard, runner)| {
        if !machine.enabled {
            return;
        }
        let Some(def) = machines.get(&machine.machine) else {
            warn_once!("ai: macchina a stati \"{}\" non registrata", machine.machine);
            return;
        };
        if machine.just_entered {
            machine.just_entered = false;
        }
        let Some(entered) = step(def, &mut machine, &blackboard, dt) else { return };
        blackboard.set("state", BbValue::Text(entered.clone()));
        if let (Some(mut runner), Some(tree)) = (runner, def.state(&entered).and_then(|s| s.tree.clone())) {
            runner.tree = tree;
            runner.reset();
        }
        transitions.lock().unwrap().push(StateChanged { entity, from: machine.previous.clone(), to: entered });
    });
    changed.write_batch(transitions.into_inner().unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUARD: &str = r#"(
        name: "guard",
        initial: "Patrol",
        states: [
            (name: "Patrol", transitions: [(to: "Chase", when: [(key: "sees_player", test: IsTrue)])], tree: Some("patrol")),
            (name: "Chase", transitions: [(to: "Return", when: [(key: "sees_player", test: IsFalse)], after_secs: 1.0)], tree: Some("chase")),
            (name: "Return", transitions: [(to: "Patrol", when: [(key: "at_home", test: IsTrue)])]),
        ],
    )"#;

    #[test]
    fn guard_machine_from_ron() {
        let def = StateMachineDef::from_ron(GUARD).unwrap();
        let mut machine = StateMachine::new("guard");
        let mut bb = Blackboard::default();
        assert_eq!(step(&def, &mut machine, &bb, 0.1).as_deref(), Some("Patrol"));
        assert_eq!(step(&def, &mut machine, &bb, 0.1), None);
        bb.set("sees_player", true);
        assert_eq!(step(&def, &mut machine, &bb, 0.1).as_deref(), Some("Chase"));
        bb.set("sees_player", false);
        // Resta in Chase almeno 1 s.
        let mut ticks = 0;
        while step(&def, &mut machine, &bb, 0.1).is_none() {
            ticks += 1;
            assert!(ticks < 20);
        }
        assert!(machine.is("Return") && ticks >= 9, "{ticks}");
        assert_eq!(machine.previous, "Chase");
        bb.set("at_home", true);
        assert_eq!(step(&def, &mut machine, &bb, 0.1).as_deref(), Some("Patrol"));
    }

    #[test]
    fn invalid_machines_are_rejected() {
        let bad = GUARD.replace("to: \"Return\"", "to: \"Nowhere\"");
        assert!(StateMachineDef::from_ron(&bad).unwrap_err().contains("Nowhere"));
    }
}
