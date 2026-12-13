//! Le cartelle dell'Outliner nella sessione: spostare entità, creare,
//! rinominare, spostare ed eliminare cartelle, con l'annulla. Vedi
//! `crate::folders` per le regole sui percorsi.

use super::Session;
use crate::brp::{BrpClient, EDITOR_FOLDER};
use crate::folders::{self, NEW_FOLDER};
use crate::i18n::tr;
use crate::undo::{Command, FolderMove};
use anyhow::{Result, bail};
use gpui::Context;
use std::collections::{BTreeSet, HashSet};

impl Session {
    /// Tutte le cartelle: quelle delle entità, quelle vuote e le cartelle che
    /// le contengono.
    pub fn all_folders(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let roots = self.root_folders().into_iter().map(|(_, folder)| folder);
        for folder in roots.chain(self.empty_folders.iter().cloned()) {
            for path in folders::with_ancestors(&folder) {
                out.insert(path.to_owned());
            }
        }
        out
    }

    /// Le radici che stanno in una cartella, con la cartella.
    fn root_folders(&self) -> Vec<(u64, String)> {
        let ids: HashSet<u64> = self.entities.iter().map(|row| row.id).collect();
        self.entities
            .iter()
            .filter(|row| row.parent.is_none_or(|parent| !ids.contains(&parent)))
            .filter_map(|row| row.folder.clone().map(|folder| (row.id, folder)))
            .collect()
    }

    /// Le radici dentro `folder` (anche nelle sottocartelle).
    pub fn entities_in_folder(&self, folder: &str) -> Vec<u64> {
        self.root_folders().into_iter().filter(|(_, path)| folders::is_inside(path, folder)).map(|(id, _)| id).collect()
    }

    /// Porta le entità nella cartella (`None` = fuori dalle cartelle). I figli
    /// prima diventano radici: nelle cartelle stanno solo le radici, come in
    /// another engine. Le cartelle che restano vuote restano.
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
            // Un figlio non ha una cartella sua: quella che conta è nessuna.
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

    /// Una cartella nuova dentro `parent`, con dentro le entità date (anche
    /// nessuna). Restituisce il suo percorso.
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

    /// Cambia il nome dell'ultima parte del percorso.
    pub fn rename_folder(&mut self, from: &str, name: &str, cx: &mut Context<Self>) -> Result<String> {
        let name = folders::normalize(name);
        if name.is_empty() || name.contains('/') {
            bail!("a folder name cannot be empty or contain /");
        }
        let to = folders::parent(from).map_or_else(|| name.clone(), |parent| format!("{parent}/{name}"));
        self.move_folder(from, Some(&to), tr("Rename Folder").to_string(), false, cx)?;
        Ok(to)
    }

    /// Porta la cartella dentro `into` (`None` = in cima).
    pub fn reparent_folder(&mut self, from: &str, into: Option<&str>, cx: &mut Context<Self>) -> Result<String> {
        if into.is_some_and(|into| folders::is_inside(into, from)) {
            bail!("a folder cannot go inside itself");
        }
        let leaf = folders::leaf(from);
        let to = into.map_or_else(|| leaf.to_owned(), |into| format!("{into}/{leaf}"));
        self.move_folder(from, Some(&to), tr("Move Folder").to_string(), false, cx)?;
        Ok(to)
    }

    /// Elimina la cartella: quello che c'era dentro sale di un livello.
    pub fn delete_folder(&mut self, path: &str, cx: &mut Context<Self>) -> Result<()> {
        let parent = folders::parent(path).map(str::to_owned);
        // Le sottocartelle salgono come il resto: la cartella sparisce.
        self.move_folder(path, parent.as_deref(), tr("Delete Folder").to_string(), true, cx)
    }

    /// Sposta tutto quello che sta in `from` sotto `to` (con `to` = `None`
    /// le sottocartelle salgono in cima). Senza `merge` `to` non deve esistere.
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

/// Scrive la cartella dell'entità nel gioco (`None` toglie il componente).
pub(crate) fn set_folder(client: &BrpClient, entity: u64, folder: Option<&str>) -> Result<()> {
    match folder {
        Some(path) => client.insert_component(entity, EDITOR_FOLDER, serde_json::json!({ "path": path })),
        // Senza il componente non c'è niente da togliere.
        None => client.remove_component(entity, EDITOR_FOLDER).or(Ok(())),
    }
}
