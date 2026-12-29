//! The Outliner folders in the session: moving entities, creating,
//! renaming, moving and deleting folders, with undo. See
//! `crate::folders` for the rules on paths.

use super::Session;
use crate::brp::{BrpClient, EDITOR_FOLDER, EntityRow};
use crate::folders::{self, NEW_FOLDER};
use crate::i18n::tr;
use crate::undo::{Command, FolderMove};
use anyhow::{Result, bail};
use gpui::Context;
use std::collections::{BTreeSet, HashSet};

/// The folders of these objects, the empty ones and the folders that contain them.
pub fn folders_of(entities: &[EntityRow], empty: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    // Thousands of objects are in the same few folders.
    let own: HashSet<&str> = entities.iter().filter_map(|row| row.folder.as_deref()).collect();
    if !own.is_empty() {
        let ids: HashSet<u64> = entities.iter().map(|row| row.id).collect();
        let is_root = |row: &&EntityRow| row.parent.is_none_or(|parent| !ids.contains(&parent));
        let mut left = own;
        for row in entities.iter().filter(|row| row.folder.is_some()).filter(is_root) {
            if let Some(folder) = row.folder.as_deref().and_then(|folder| left.take(folder)) {
                out.extend(folders::with_ancestors(folder).map(str::to_owned));
            }
            if left.is_empty() {
                break;
            }
        }
    }
    for folder in empty {
        out.extend(folders::with_ancestors(folder).map(str::to_owned));
    }
    out
}

impl Session {
    /// All the folders: those of the entities, the empty ones and the folders
    /// that contain them.
    pub fn all_folders(&self) -> BTreeSet<String> {
        folders_of(&self.entities, &self.empty_folders)
    }

    /// The roots that sit in a folder, with the folder.
    fn root_folders(&self) -> Vec<(u64, String)> {
        let ids: HashSet<u64> = self.entities.iter().map(|row| row.id).collect();
        self.entities
            .iter()
            .filter(|row| row.parent.is_none_or(|parent| !ids.contains(&parent)))
            .filter_map(|row| row.folder.clone().map(|folder| (row.id, folder)))
            .collect()
    }

    /// The roots inside `folder` (also in its subfolders).
    pub fn entities_in_folder(&self, folder: &str) -> Vec<u64> {
        self.root_folders().into_iter().filter(|(_, path)| folders::is_inside(path, folder)).map(|(id, _)| id).collect()
    }

    /// Moves the entities into the folder (`None` = out of the folders).
    /// Children first become roots: only roots live in folders, as in
    /// another engine. Folders that are left empty stay.
    pub fn move_to_folder(&mut self, entities: Vec<u64>, folder: Option<String>, cx: &mut Context<Self>) {
        let folder = folder.map(|path| folders::normalize(&path)).filter(|path| !path.is_empty());
        let empty_before = self.empty_folders.clone();
        let ids: HashSet<u64> = self.entities.iter().map(|row| row.id).collect();
        let mut children = Vec::new();
        let mut before_parent = Vec::new();
        let mut moves = Vec::new();
        for row in self.entities.iter().filter(|row| entities.contains(&row.id)) {
            if let Some(parent) = row.parent.filter(|parent| ids.contains(parent)) {
                children.push(row.id);
                before_parent.push(Some(parent));
            }
            // A child has no folder of its own: the one that counts is none.
            let before = if row.parent.is_some_and(|parent| ids.contains(&parent)) { None } else { row.folder.clone() };
            if let Some(old) = &before {
                self.empty_folders.insert(old.clone());
            }
            moves.push(FolderMove { entity: row.id, before, after: folder.clone() });
        }
        if let Some(folder) = &folder {
            self.empty_folders.insert(folder.clone());
        }
        if moves.is_empty() {
            cx.notify();
            return;
        }
        let label = tr("Move to Folder").to_string();
        let empty = Box::new([empty_before, self.empty_folders.clone()]);
        let steps = moves.clone();
        let to_unparent = children.clone();
        self.run_brp(
            "Move to Folder",
            cx,
            move |client| {
                let changed = if to_unparent.is_empty() { Vec::new() } else { client.reparent(&to_unparent, None)? };
                for step in &steps {
                    set_folder(client, step.entity, step.after.as_deref())?;
                }
                Ok(changed)
            },
            move |this, changed, cx| {
                let mut commands = Vec::new();
                if !changed.is_empty() {
                    let before = changed
                        .iter()
                        .map(|entity| children.iter().position(|child| child == entity).and_then(|index| before_parent[index]))
                        .collect();
                    commands.push(Command::Reparent { label: label.clone(), entities: changed, before, after: None });
                }
                commands.push(Command::Folder { label: label.clone(), moves, empty });
                this.undo.record(if commands.len() == 1 { commands.pop().expect("one") } else { Command::Batch { label, commands } });
                this.refresh_entities(cx);
            },
        );
    }

    /// A new folder inside `parent`, holding the given entities (possibly
    /// none). Returns its path.
    pub fn new_folder(&mut self, parent: Option<String>, entities: Vec<u64>, cx: &mut Context<Self>) -> String {
        let parent = parent.map(|path| folders::normalize(&path)).filter(|path| !path.is_empty());
        let path = folders::unique_child(&self.all_folders(), parent.as_deref(), NEW_FOLDER);
        self.empty_folders.insert(path.clone());
        if entities.is_empty() {
            cx.notify();
        } else {
            self.move_to_folder(entities, Some(path.clone()), cx);
        }
        path
    }

    /// Changes the name of the last part of the path.
    pub fn rename_folder(&mut self, from: &str, name: &str, cx: &mut Context<Self>) -> Result<String> {
        let name = folders::normalize(name);
        if name.is_empty() || name.contains('/') {
            bail!("a folder name cannot be empty or contain /");
        }
        let to = folders::parent(from).map_or_else(|| name.clone(), |parent| format!("{parent}/{name}"));
        self.move_folder(from, Some(&to), tr("Rename Folder").to_string(), false, cx)?;
        Ok(to)
    }

    /// Moves the folder inside `into` (`None` = to the top).
    pub fn reparent_folder(&mut self, from: &str, into: Option<&str>, cx: &mut Context<Self>) -> Result<String> {
        if into.is_some_and(|into| folders::is_inside(into, from)) {
            bail!("a folder cannot go inside itself");
        }
        let leaf = folders::leaf(from);
        let to = into.map_or_else(|| leaf.to_owned(), |into| format!("{into}/{leaf}"));
        self.move_folder(from, Some(&to), tr("Move Folder").to_string(), false, cx)?;
        Ok(to)
    }

    /// Deletes the folder: whatever was inside goes up one level.
    pub fn delete_folder(&mut self, path: &str, cx: &mut Context<Self>) -> Result<()> {
        let parent = folders::parent(path).map(str::to_owned);
        // Subfolders go up like the rest: the folder disappears.
        self.move_folder(path, parent.as_deref(), tr("Delete Folder").to_string(), true, cx)
    }

    /// Moves everything in `from` under `to` (with `to` = `None` the
    /// subfolders go to the top). Without `merge`, `to` must not exist.
    fn move_folder(&mut self, from: &str, to: Option<&str>, label: String, merge: bool, cx: &mut Context<Self>) -> Result<()> {
        if to == Some(from) {
            return Ok(());
        }
        if !merge
            && let Some(to) = to
            && self.all_folders().contains(to)
        {
            bail!("a folder named \"{}\" already exists there", folders::leaf(to));
        }
        let empty_before = self.empty_folders.clone();
        let moves: Vec<FolderMove> = self
            .root_folders()
            .into_iter()
            .filter_map(|(entity, path)| {
                let after = folders::moved(&path, from, to)?;
                Some(FolderMove { entity, before: Some(path), after })
            })
            .collect();
        self.empty_folders = std::mem::take(&mut self.empty_folders)
            .into_iter()
            .filter_map(|path| match folders::moved(&path, from, to) {
                Some(new) => new,
                None => Some(path),
            })
            .collect();
        if moves.is_empty() {
            cx.notify();
            return Ok(());
        }
        let empty = Box::new([empty_before, self.empty_folders.clone()]);
        let steps = moves.clone();
        self.run_brp(
            "Move to Folder",
            cx,
            move |client| {
                for step in &steps {
                    set_folder(client, step.entity, step.after.as_deref())?;
                }
                Ok(())
            },
            move |this, (), cx| {
                this.undo.record(Command::Folder { label, moves, empty });
                this.refresh_entities(cx);
            },
        );
        Ok(())
    }
}

/// Writes the entity's folder in the game (`None` removes the component).
pub(crate) fn set_folder(client: &BrpClient, entity: u64, folder: Option<&str>) -> Result<()> {
    match folder {
        Some(path) => client.insert_component(entity, EDITOR_FOLDER, serde_json::json!({ "path": path })),
        // Without the component there is nothing to remove.
        None => client.remove_component(entity, EDITOR_FOLDER).or(Ok(())),
    }
}
