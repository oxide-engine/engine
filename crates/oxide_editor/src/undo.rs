//! Annulla/ripeti come log di comandi.
//!
//! Ogni modifica al mondo fatta dall'editor (inspector, gizmo, menu Add,
//! duplica, elimina, incolla, cambio di genitore, componenti) diventa un
//! [`Command`]. Il log non parla con il gioco: restituisce il comando da
//! annullare o ripetere, la sessione lo esegue via BRP e poi glielo
//! riconsegna (con gli id aggiornati) con [`UndoLog::finish_undo`] o
//! [`UndoLog::finish_redo`].
//!
//! Rigenerare entità eliminate dà loro id nuovi. Per questo ogni volta che il
//! gioco ricrea entità la sessione passa la corrispondenza vecchio → nuovo a
//! [`UndoLog::remap`], che aggiorna tutti i comandi in memoria.

use oxide_protocol::editing::RootInfo;
use oxide_protocol::terrain::TerrainEdit;
use serde_json::Value;
use std::collections::HashMap;

/// Una scrittura su un campo di un componente.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub label: String,
    pub entity: u64,
    /// Nome completo del tipo del componente.
    pub component: String,
    /// Percorso di reflection dentro il componente; vuoto per l'intero componente.
    pub path: String,
    pub before: Value,
    pub after: Value,
}

/// Un gruppo di entità come lo serializza il gioco, con le sue radici.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub data: String,
    pub roots: Vec<RootInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Write(Edit),
    /// Più comandi che si annullano insieme (il gizmo su più entità).
    Batch { label: String, commands: Vec<Command> },
    /// Entità create (Add, duplica, incolla): `group` le descrive, `created`
    /// sono le radici che esistono ora.
    Spawned { label: String, group: Group, created: Vec<u64> },
    /// Entità eliminate: `group` serve a rigenerarle; `alive` sono le radici
    /// rigenerate dopo un annulla (vuoto mentre sono eliminate).
    Despawned { label: String, group: Group, alive: Vec<u64> },
    Reparent {
        label: String,
        entities: Vec<u64>,
        before: Vec<Option<u64>>,
        after: Option<u64>,
    },
    /// Entità spostate fra le cartelle dell'Outliner, con le cartelle vuote
    /// della sessione prima e dopo (vivono solo nell'editor).
    Folder { label: String, moves: Vec<FolderMove>, empty: Box<[std::collections::BTreeSet<String>; 2]> },
    AddComponent { entity: u64, component: String, value: Value },
    RemoveComponent { entity: u64, component: String, value: Value },
    /// Una pennellata o un'impostazione del terreno: la storia la tiene il
    /// gioco, qui c'è solo dove andare.
    Terrain(TerrainEdit),
}

impl Command {
    pub fn label(&self) -> String {
        match self {
            Self::Write(edit) => edit.label.clone(),
            Self::Terrain(edit) => edit.label.clone(),
            Self::Batch { label, .. }
            | Self::Spawned { label, .. }
            | Self::Despawned { label, .. }
            | Self::Reparent { label, .. }
            | Self::Folder { label, .. } => label.clone(),
            Self::AddComponent { component, .. } => format!("Add {}", short(component)),
            Self::RemoveComponent { component, .. } => format!("Remove {}", short(component)),
        }
    }

    /// Le cartelle vuote da rimettere dopo un annulla (o un ripeti).
    pub fn empty_folders(&self, undo: bool) -> Option<&std::collections::BTreeSet<String>> {
        match self {
            Self::Folder { empty, .. } => Some(&empty[usize::from(!undo)]),
            Self::Batch { commands, .. } => commands.iter().find_map(|command| command.empty_folders(undo)),
            _ => None,
        }
    }

    /// Una scrittura che non cambia niente non va nel log.
    fn is_noop(&self) -> bool {
        match self {
            Self::Write(edit) => edit.before == edit.after,
            Self::Batch { commands, .. } => commands.iter().all(Command::is_noop),
            Self::Reparent { entities, .. } => entities.is_empty(),
            Self::Folder { moves, .. } => moves.iter().all(|step| step.before == step.after),
            _ => false,
        }
    }

    fn remap(&mut self, map: &HashMap<u64, u64>) {
        let id = |value: &mut u64| {
            if let Some(new) = map.get(value) {
                *value = *new;
            }
        };
        // L'id di una radice è quello dentro i dati del gruppo e non cambia;
        // il suo genitore invece è un'entità viva.
        let root = |info: &mut RootInfo| {
            if let Some(parent) = &mut info.parent
                && let Some(new) = map.get(parent)
            {
                *parent = *new;
            }
        };
        match self {
            Self::Write(edit) => id(&mut edit.entity),
            Self::Terrain(_) => {}
            Self::Batch { commands, .. } => commands.iter_mut().for_each(|command| command.remap(map)),
            Self::Spawned { group, created, .. } => {
                group.roots.iter_mut().for_each(root);
                created.iter_mut().for_each(id);
            }
            Self::Despawned { group, alive, .. } => {
                group.roots.iter_mut().for_each(root);
                alive.iter_mut().for_each(id);
            }
            Self::Reparent { entities, before, after, .. } => {
                entities.iter_mut().for_each(id);
                before.iter_mut().flatten().for_each(id);
                if let Some(after) = after {
                    id(after);
                }
            }
            Self::Folder { moves, .. } => moves.iter_mut().for_each(|step| id(&mut step.entity)),
            Self::AddComponent { entity, .. } | Self::RemoveComponent { entity, .. } => id(entity),
        }
    }
}

/// Un'entità che cambia cartella (`None` = fuori dalle cartelle).
#[derive(Clone, Debug, PartialEq)]
pub struct FolderMove {
    pub entity: u64,
    pub before: Option<String>,
    pub after: Option<String>,
}

fn short(type_path: &str) -> &str {
    let base = type_path.split('<').next().unwrap_or(type_path);
    let start = base.rfind("::").map(|i| i + 2).unwrap_or(0);
    &type_path[start..]
}

#[derive(Default)]
pub struct UndoLog {
    done: Vec<Command>,
    undone: Vec<Command>,
    /// Un annulla o ripeti è in corso: il prossimo aspetta.
    busy: bool,
    /// Cresce a ogni modifica, annulla o ripeti (anche dopo `clear`): la
    /// sessione lo confronta con il valore al salvataggio per sapere se ci
    /// sono modifiche non salvate.
    changes: u64,
    /// La storia del livello, messa da parte mentre si gioca: le modifiche
    /// fatte giocando spariscono con lo Stop.
    parked: Option<(Vec<Command>, Vec<Command>, u64)>,
}

/// Oltre questo numero di passi i più vecchi si dimenticano.
const LIMIT: usize = 500;

impl UndoLog {
    /// Il gioco a cui si era chiesto un annulla non c'è più.
    pub fn unlock(&mut self) {
        self.busy = false;
    }

    /// La scena è cambiata senza un comando da annullare (recupero).
    pub fn touch(&mut self) {
        self.changes += 1;
    }

    /// Registra un comando già eseguito. Cancella la storia da ripetere.
    pub fn record(&mut self, command: Command) {
        if command.is_noop() {
            return;
        }
        self.undone.clear();
        self.changes += 1;
        if self.done.len() == LIMIT {
            self.done.remove(0);
        }
        self.done.push(command);
    }

    /// Il comando da annullare. Al termine va riconsegnato con [`Self::finish_undo`].
    pub fn begin_undo(&mut self) -> Option<Command> {
        if self.busy {
            return None;
        }
        let command = self.done.pop()?;
        self.busy = true;
        Some(command)
    }

    pub fn finish_undo(&mut self, command: Command) {
        self.busy = false;
        self.changes += 1;
        self.undone.push(command);
    }

    pub fn begin_redo(&mut self) -> Option<Command> {
        if self.busy {
            return None;
        }
        let command = self.undone.pop()?;
        self.busy = true;
        Some(command)
    }

    pub fn finish_redo(&mut self, command: Command) {
        self.busy = false;
        self.changes += 1;
        self.done.push(command);
    }

    /// Un annulla o ripeti fallito: il comando torna dov'era.
    pub fn abort(&mut self, command: Command, was_undo: bool) {
        self.busy = false;
        if was_undo {
            self.done.push(command);
        } else {
            self.undone.push(command);
        }
    }

    /// Entità ricreate con id nuovi: si aggiornano tutti i comandi.
    pub fn remap(&mut self, map: &HashMap<u64, u64>) {
        if map.is_empty() {
            return;
        }
        for command in self.done.iter_mut().chain(self.undone.iter_mut()) {
            command.remap(map);
        }
    }

    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty() && !self.busy
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty() && !self.busy
    }

    /// Comincia il Play (senza effetto se è già cominciato).
    pub fn park(&mut self) {
        if self.parked.is_none() {
            self.parked = Some((std::mem::take(&mut self.done), std::mem::take(&mut self.undone), self.changes));
            self.busy = false;
        }
    }

    /// Finito il Play, la scena è com'era: anche la storia.
    pub fn unpark(&mut self, map: &HashMap<u64, u64>) {
        if let Some((done, undone, changes)) = self.parked.take() {
            *self = Self { done, undone, changes, ..Self::default() };
            self.remap(map);
        }
    }

    /// Dopo il caricamento di una scena le entità registrate non esistono più.
    pub fn clear(&mut self) {
        self.done.clear();
        self.undone.clear();
        self.busy = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit(entity: u64, before: Value, after: Value) -> Command {
        Command::Write(Edit {
            label: "Edit".into(),
            entity,
            component: "T".into(),
            path: ".x".into(),
            before,
            after,
        })
    }

    #[test]
    fn undo_and_redo_move_commands_between_stacks() {
        let mut log = UndoLog::default();
        log.record(edit(1, json!(0), json!(5)));
        let command = log.begin_undo().unwrap();
        assert!(log.begin_undo().is_none(), "uno alla volta");
        log.finish_undo(command);
        assert!(log.can_redo());
        let command = log.begin_redo().unwrap();
        log.finish_redo(command);
        assert!(log.can_undo() && !log.can_redo());
    }

    #[test]
    fn a_new_command_drops_the_redo_history() {
        let mut log = UndoLog::default();
        log.record(edit(1, json!(0), json!(1)));
        let command = log.begin_undo().unwrap();
        log.finish_undo(command);
        log.record(edit(1, json!(0), json!(2)));
        assert!(!log.can_redo());
    }

    #[test]
    fn no_op_commands_are_ignored() {
        let mut log = UndoLog::default();
        log.record(edit(1, json!(1), json!(1)));
        log.record(Command::Reparent { label: "x".into(), entities: vec![], before: vec![], after: None });
        assert!(!log.can_undo());
    }

    #[test]
    fn the_history_of_the_level_survives_play() {
        let mut log = UndoLog::default();
        log.record(edit(1, json!(0), json!(1)));
        let changes = log.changes();
        log.park();
        assert!(!log.can_undo());
        log.record(edit(9, json!(0), json!(1)));
        log.park();
        log.unpark(&HashMap::from([(1, 10)]));
        assert_eq!(log.changes(), changes);
        assert_eq!(log.begin_undo().unwrap(), edit(10, json!(0), json!(1)));
        assert!(!log.can_undo());
    }

    #[test]
    fn remap_updates_every_reference() {
        let mut log = UndoLog::default();
        log.record(edit(7, json!(0), json!(1)));
        log.record(Command::Reparent { label: "r".into(), entities: vec![7], before: vec![Some(3)], after: Some(9) });
        log.remap(&HashMap::from([(7, 70), (3, 30)]));
        let reparent = log.begin_undo().unwrap();
        assert_eq!(
            reparent,
            Command::Reparent { label: "r".into(), entities: vec![70], before: vec![Some(30)], after: Some(9) }
        );
        log.finish_undo(reparent);
        let Command::Write(edit) = log.begin_undo().unwrap() else { panic!() };
        assert_eq!(edit.entity, 70);
    }
}
