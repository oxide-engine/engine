//! Undo/redo as a command log.
//!
//! Every change to the world made by the editor (inspector, gizmo, Add menu,
//! duplicate, delete, paste, parent change, components) becomes a
//! [`Command`]. The log does not talk to the game: it returns the command to
//! undo or redo, the session runs it via BRP and then hands it back
//! (with the updated ids) with [`UndoLog::finish_undo`] or
//! [`UndoLog::finish_redo`].
//!
//! Regenerating deleted entities gives them new ids. For this reason every time the
//! game recreates entities the session passes the old → new mapping to
//! [`UndoLog::remap`], which updates all the commands in memory.

use crate::asset_actions::follow_moves;
use oxide_protocol::editing::RootInfo;
use oxide_protocol::terrain::TerrainEdit;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// A write to a field of a component.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub label: String,
    pub entity: u64,
    /// Full name of the component type.
    pub component: String,
    /// Reflection path inside the component; empty for the whole component.
    pub path: String,
    pub before: Value,
    pub after: Value,
}

/// A group of entities as the game serializes it, with its roots.
pub use oxide_protocol::editing::SerializedEntities as Group;

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Write(Edit),
    /// Several commands undone together (the gizmo on several entities).
    Batch { label: String, commands: Vec<Command> },
    /// Entities created (Add, duplicate, paste): `group` describes them, `created`
    /// are the roots that exist now.
    Spawned { label: String, group: Group, created: Vec<u64> },
    /// Entities deleted: `group` is used to regenerate them; `alive` are the roots
    /// regenerated after an undo (empty while they are deleted).
    Despawned { label: String, group: Group, alive: Vec<u64> },
    Reparent {
        label: String,
        entities: Vec<u64>,
        before: Vec<Option<u64>>,
        after: Option<u64>,
    },
    /// Entities moved between Outliner folders, with the session's empty folders
    /// before and after (they only live in the editor).
    Folder { label: String, moves: Vec<FolderMove>, empty: Box<[std::collections::BTreeSet<String>; 2]> },
    AddComponent { entity: u64, component: String, value: Value },
    RemoveComponent { entity: u64, component: String, value: Value },
    /// A brush stroke or a terrain setting: the history is kept by the
    /// game, here there is only where to go.
    Terrain(TerrainEdit),
    /// The text of an actor's file, written by a command of the level (Apply to the actor).
    ActorFile { label: String, content: std::path::PathBuf, path: String, before: String, after: String },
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
            | Self::Folder { label, .. }
            | Self::ActorFile { label, .. } => label.clone(),
            Self::AddComponent { component, .. } => format!("Add {}", short(component)),
            Self::RemoveComponent { component, .. } => format!("Remove {}", short(component)),
        }
    }

    /// The empty folders to put back after an undo (or a redo).
    pub fn empty_folders(&self, undo: bool) -> Option<&std::collections::BTreeSet<String>> {
        match self {
            Self::Folder { empty, .. } => Some(&empty[usize::from(!undo)]),
            Self::Batch { commands, .. } => commands.iter().find_map(|command| command.empty_folders(undo)),
            _ => None,
        }
    }

    /// Whether it is about an entity that is so, or something that hangs from one.
    fn concerns(&self, so: &impl Fn(u64) -> bool) -> bool {
        match self {
            Self::Write(edit) => so(edit.entity),
            Self::Batch { commands, .. } => commands.iter().any(|command| command.concerns(so)),
            Self::Spawned { group, .. } | Self::Despawned { group, .. } => group.roots.iter().any(|root| so(root.entity) || root.parent.is_some_and(so)),
            Self::Reparent { entities, .. } => entities.iter().any(|entity| so(*entity)),
            Self::Folder { .. } | Self::Terrain(_) | Self::ActorFile { .. } => false,
            Self::AddComponent { entity, .. } | Self::RemoveComponent { entity, .. } => so(*entity),
        }
    }

    /// A write that changes nothing does not go in the log.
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
        // The id of a root is the one inside the group data and does not change;
        // its parent instead is a live entity.
        let root = |info: &mut RootInfo| {
            if let Some(parent) = &mut info.parent
                && let Some(new) = map.get(parent)
            {
                *parent = *new;
            }
        };
        match self {
            Self::Write(edit) => id(&mut edit.entity),
            Self::Terrain(_) | Self::ActorFile { .. } => {}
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

impl Command {
    /// Undoing or redoing after a rename must not bring back the old path.
    fn follow_moves(&mut self, moved: &[(String, String)]) {
        match self {
            Self::Write(edit) => {
                rename_in(&mut edit.before, moved);
                rename_in(&mut edit.after, moved);
            }
            Self::Batch { commands, .. } => commands.iter_mut().for_each(|command| command.follow_moves(moved)),
            Self::Spawned { group, .. } | Self::Despawned { group, .. } => group.data = follow_moves(&group.data, moved),
            Self::AddComponent { value, .. } | Self::RemoveComponent { value, .. } => rename_in(value, moved),
            Self::ActorFile { path, before, after, .. } => {
                if let Some((_, to)) = moved.iter().find(|(from, _)| from == path) {
                    path.clone_from(to);
                }
                *before = follow_moves(before, moved);
                *after = follow_moves(after, moved);
            }
            Self::Reparent { .. } | Self::Folder { .. } | Self::Terrain(_) => {}
        }
    }
}

/// The asset paths (`a.glb`, `a.glb#Scene0`) in the texts of a value.
fn rename_in(value: &mut Value, moved: &[(String, String)]) {
    match value {
        Value::String(text) => {
            let (file, label) = text.split_once('#').map_or((text.as_str(), None), |(file, label)| (file, Some(label)));
            if let Some((_, to)) = moved.iter().find(|(from, _)| from == file) {
                *text = label.map_or_else(|| to.clone(), |label| format!("{to}#{label}"));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| rename_in(item, moved)),
        Value::Object(fields) => fields.values_mut().for_each(|field| rename_in(field, moved)),
        _ => {}
    }
}

/// An entity that changes folder (`None` = outside the folders).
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
    /// An undo or redo is in progress: the next one waits.
    busy: bool,
    /// Grows with every change, undo or redo (even after `clear`): the
    /// session compares it with the value at save time to know whether there
    /// are unsaved changes.
    changes: u64,
    /// The level history, set aside while playing: the changes
    /// made while playing vanish with Stop.
    parked: Option<(Vec<Command>, Vec<Command>, u64)>,
    /// The objects of the actors open in a window, by window: what happens to them is not
    /// of the level, and each window has its own history.
    elsewhere: HashMap<String, HashSet<u64>>,
}

/// Beyond this number of steps the oldest are forgotten.
const LIMIT: usize = 500;

impl UndoLog {
    /// The game an undo was asked of is gone.
    pub fn unlock(&mut self) {
        self.busy = false;
    }

    /// The scene changed without a command to undo (recovery).
    pub fn touch(&mut self) {
        self.changes += 1;
    }

    /// The objects open in `window`: none when it closes.
    pub fn set_elsewhere(&mut self, window: &str, objects: HashSet<u64>) {
        if objects.is_empty() {
            self.elsewhere.remove(window);
        } else {
            self.elsewhere.insert(window.to_owned(), objects);
        }
    }

    /// Records a command already executed. Erases the history to redo.
    pub fn record(&mut self, command: Command) {
        let elsewhere = |entity: u64| self.elsewhere.values().any(|objects| objects.contains(&entity));
        if command.is_noop() || command.concerns(&elsewhere) {
            return;
        }
        self.undone.clear();
        self.changes += 1;
        if self.done.len() == LIMIT {
            self.done.remove(0);
        }
        self.done.push(command);
    }

    /// The command to undo. When done it must be handed back with [`Self::finish_undo`].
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

    /// A failed undo or redo: the command goes back where it was.
    pub fn abort(&mut self, command: Command, was_undo: bool) {
        self.busy = false;
        if was_undo {
            self.done.push(command);
        } else {
            self.undone.push(command);
        }
    }

    /// Entities recreated with new ids: all the commands are updated.
    pub fn remap(&mut self, map: &HashMap<u64, u64>) {
        if map.is_empty() {
            return;
        }
        for command in self.done.iter_mut().chain(self.undone.iter_mut()) {
            command.remap(map);
        }
    }

    /// Assets have a new path, as (from, to): the whole history names it. The
    /// level did not change, so this is not a change to save.
    pub fn follow_moves(&mut self, moved: &[(String, String)]) {
        if moved.is_empty() {
            return;
        }
        let parked = self.parked.iter_mut().flat_map(|(done, undone, _)| done.iter_mut().chain(undone.iter_mut()));
        for command in self.done.iter_mut().chain(self.undone.iter_mut()).chain(parked) {
            command.follow_moves(moved);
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

    /// Starts Play (no effect if it has already started).
    pub fn park(&mut self) {
        if self.parked.is_none() {
            self.parked = Some((std::mem::take(&mut self.done), std::mem::take(&mut self.undone), self.changes));
            self.busy = false;
        }
    }

    /// After Play ends, the scene is as it was: and so is the history.
    pub fn unpark(&mut self, map: &HashMap<u64, u64>) {
        if let Some((done, undone, changes)) = self.parked.take() {
            *self = Self { done, undone, changes, elsewhere: std::mem::take(&mut self.elsewhere), ..Self::default() };
            self.remap(map);
        }
    }

    /// After a scene is loaded the registered entities no longer exist.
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
        assert!(log.begin_undo().is_none(), "one at a time");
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
    fn an_actor_in_its_window_is_not_the_level() {
        let mut log = UndoLog::default();
        log.set_elsewhere("doors/a.oxactor", HashSet::from([5]));
        log.record(edit(5, json!(0), json!(1)));
        let roots = vec![RootInfo { entity: 9, parent: Some(5) }];
        log.record(Command::Spawned { label: "Add".into(), group: Group { data: String::new(), roots, parts: vec![] }, created: vec![9] });
        assert!(!log.can_undo() && log.changes() == 0);
        log.record(edit(1, json!(0), json!(1)));
        assert!(log.can_undo());
        log.set_elsewhere("doors/a.oxactor", HashSet::new());
        log.record(edit(5, json!(0), json!(1)));
        assert_eq!(log.changes(), 2);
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
    fn undo_after_a_rename_names_the_new_path() {
        let moved = [("materials/old.oxmat".to_owned(), "materials/new.oxmat".to_owned())];
        let mut log = UndoLog::default();
        log.record(edit(1, json!("materials/chrome.oxmat"), json!({ "material": "materials/old.oxmat", "n": [1, "materials/older.oxmat"] })));
        let group = Group { data: r#"(material: "materials/old.oxmat")"#.into(), roots: vec![], parts: vec![] };
        log.record(Command::Despawned { label: "Delete".into(), group, alive: vec![] });
        log.park();
        let changes = log.changes();
        log.follow_moves(&moved);
        log.unpark(&HashMap::new());
        assert_eq!(log.changes(), changes, "the level has nothing new to save");
        let Some(Command::Despawned { group, .. }) = log.begin_undo() else { panic!() };
        assert_eq!(group.data, r#"(material: "materials/new.oxmat")"#);
        log.unlock();
        let Some(Command::Write(edit)) = log.begin_undo() else { panic!() };
        assert_eq!(edit.before, json!("materials/chrome.oxmat"));
        assert_eq!(edit.after, json!({ "material": "materials/new.oxmat", "n": [1, "materials/older.oxmat"] }));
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
