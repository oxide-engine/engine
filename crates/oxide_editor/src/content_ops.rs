//! Folders of the Content Browser and operations on several items at once:
//! new folders, renaming and moving folders and assets, deleting a selection.
//!
//! A move keeps every asset's GUID and import settings (the asset registry
//! follows it) and rewrites the paths in the engine's text assets (levels,
//! materials, scripts…) that name what moved, as a rename does.

use crate::asset_actions::{self, check_name, companions, is_text, join, mentions, rewrite_path, users};
use crate::i18n::{tr, trf};
use crate::project::{OpenProject, ProjectState, file_name, parent_folder};
use crate::session::Session;
use crate::toasts::Toast;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail};
use gpui::{App, PromptButton, PromptLevel, Window};
use oxide_project::{AssetKind, AssetRegistry};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

/// An item of the Content Browser.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Folder(String),
    Asset(String),
}

impl Item {
    pub fn path(&self) -> &str {
        match self {
            Item::Folder(path) | Item::Asset(path) => path,
        }
    }

    /// The item at a content path: the asset if there is one, else the folder.
    pub fn resolve(project: &OpenProject, path: &str) -> Option<Item> {
        let path = path.trim().trim_matches('/').replace('\\', "/");
        if project.record(&path).is_some() {
            Some(Item::Asset(path))
        } else if project.folders().contains(&path) {
            Some(Item::Folder(path))
        } else {
            None
        }
    }

    /// Is `self` this item or inside this folder?
    fn within(&self, folder: &str) -> bool {
        self.path() == folder || self.path().starts_with(&format!("{folder}/"))
    }
}

/// A path moved by `moves` (assets and folders, the folders' content too).
fn moved_path(path: &str, moves: &[(String, String)]) -> Option<String> {
    moves.iter().find_map(|(from, to)| {
        if path == from {
            Some(to.clone())
        } else {
            path.strip_prefix(&format!("{from}/")).map(|rest| format!("{to}/{rest}"))
        }
    })
}

/// Creates the folder `name` inside `parent`.
pub fn create_folder(parent: &str, name: &str, cx: &mut App) -> Result<String> {
    let name = name.trim();
    check_name(name)?;
    let parent = parent.trim_matches('/');
    let path = join(parent, name);
    let dir = asset_actions::open(cx)?.join(&path);
    if dir.exists() {
        bail!("{}", tr("There is already a folder or a file with this name"));
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    ProjectState::global(cx).update(cx, |state, cx| {
        if let Some(open) = &mut state.current {
            let mut dirs = (*open.dirs).clone();
            dirs.push(path.clone());
            dirs.sort();
            open.dirs = Arc::new(dirs);
        }
        cx.notify();
    });
    Ok(path)
}

/// A new folder inside `parent`, named "NewFolder" (or "NewFolder2"…).
pub fn new_folder(parent: &str, cx: &mut App) -> Result<String> {
    let dir = asset_actions::open(cx)?.join(parent.trim_matches('/'));
    let name = (1..).map(|index| if index == 1 { "NewFolder".to_owned() } else { format!("NewFolder{index}") }).find(|name| !dir.join(name).exists()).unwrap_or_default();
    create_folder(parent, &name, cx)
}

/// Renames a folder: everything inside keeps its GUID, and whoever names it
/// names the new path.
pub fn rename_folder(path: &str, name: &str, cx: &mut App) -> Result<String> {
    let name = name.trim();
    if name == file_name(path) {
        return Ok(path.to_owned());
    }
    check_name(name)?;
    let to = join(parent_folder(path).unwrap_or_default(), name);
    relocate(vec![(Item::Folder(path.to_owned()), to.clone())], cx)?;
    Ok(to)
}

/// Moves assets and folders into `into`. Answers the new paths.
pub fn move_items(items: &[Item], into: &str, cx: &mut App) -> Result<Vec<String>> {
    let into = into.trim_matches('/');
    let mut moves = Vec::new();
    for item in items {
        // Inside a folder that moves too: it goes along with it.
        if items.iter().any(|other| matches!(other, Item::Folder(folder) if other != item && item.within(folder))) {
            continue;
        }
        if parent_folder(item.path()).unwrap_or_default() == into {
            continue;
        }
        if let Item::Folder(folder) = item
            && (into == folder || into.starts_with(&format!("{folder}/")))
        {
            bail!("{}", tr("A folder cannot go inside itself"));
        }
        moves.push((item.clone(), join(into, file_name(item.path()))));
    }
    if moves.is_empty() {
        return Ok(Vec::new());
    }
    relocate(moves.clone(), cx)?;
    Ok(moves.into_iter().map(|(_, to)| to).collect())
}

/// Moves or renames items, with the checks, the registry and the references.
fn relocate(moves: Vec<(Item, String)>, cx: &mut App) -> Result<()> {
    let state = ProjectState::global(cx);
    let (content, assets, users_outside, texts) = {
        let s = state.read(cx);
        let open = s.current.as_ref().context(tr("No project open"))?;
        // Every asset that changes path.
        let mut assets: Vec<(String, String)> = Vec::new();
        for (item, to) in &moves {
            match item {
                Item::Asset(path) => assets.push((path.clone(), to.clone())),
                Item::Folder(folder) => {
                    for record in open.db.assets.values() {
                        if let Some(rest) = record.path.strip_prefix(&format!("{folder}/")) {
                            assets.push((record.path.clone(), format!("{to}/{rest}")));
                        }
                    }
                }
            }
        }
        let moving: BTreeSet<&str> = assets.iter().map(|(from, _)| from.as_str()).collect();
        let mut outside = BTreeSet::new();
        for (from, _) in &assets {
            outside.extend(users(open, from).into_iter().filter(|user| !moving.contains(user.as_str())));
        }
        let texts: Vec<String> = open.db.assets.values().filter(|record| is_text(record.kind)).map(|record| record.path.clone()).collect();
        (open.content_dir(), assets, outside, texts)
    };
    for (item, to) in &moves {
        if content.join(to).exists() && !to.eq_ignore_ascii_case(item.path()) {
            bail!("{}", trf("There is already {name} in that folder", &[("name", &file_name(to))]));
        }
    }
    let dirty = assets.iter().map(|(from, _)| from).chain(users_outside.iter()).find(|path| crate::panels::asset_document::is_dirty(path));
    if let Some(path) = dirty {
        bail!("{}", trf("{name} has unsaved changes: save it first", &[("name", &file_name(path))]));
    }
    let session = Session::global(cx);
    let level = session.read(cx).scene_path.clone();
    let level_path = level.as_ref().and_then(|level| level.strip_prefix(&content).ok()).map(|path| path.to_string_lossy().replace('\\', "/"));
    let level_moves = level_path.as_ref().and_then(|path| assets.iter().find(|(from, _)| from == path)).map(|(_, to)| to.clone());
    let level_uses = level_path.as_ref().is_some_and(|path| users_outside.contains(path));
    let reload = level_uses && assets.iter().any(|(from, _)| crate::asset_actions::needs_level_reload(from));
    if (level_moves.is_some() || reload) && session.read(cx).has_unsaved_changes() {
        bail!("{}", tr("The open level has unsaved changes and it moves or uses what moves: save the level first"));
    }
    Workspace::global(cx).update(cx, |workspace, cx| {
        for (from, _) in &assets {
            workspace.close_asset_document(from, cx);
        }
    });
    // The files: a folder moves with everything inside, an asset with its companions.
    for (item, to) in &moves {
        let (from_file, to_file) = (content.join(item.path()), content.join(to));
        if let Some(parent) = to_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&from_file, &to_file).with_context(|| trf("Cannot move {name}", &[("name", &file_name(item.path()))]).to_string())?;
        if matches!(item, Item::Asset(_)) {
            for (from, to) in companions(&from_file, &to_file) {
                std::fs::rename(from, to)?;
            }
        }
    }
    // Same assets under new paths: they keep GUIDs and settings.
    AssetRegistry::rename_many(&content, &assets)?;
    // The text assets, where they are now, name the new paths.
    for text in &texts {
        let file = content.join(moved_path(text, &assets).unwrap_or_else(|| text.clone()));
        let Ok(before) = std::fs::read_to_string(&file) else { continue };
        let mut after = before.clone();
        for (from, to) in &assets {
            if mentions(&after, from) {
                after = rewrite_path(&after, from, to);
            }
        }
        if after != before {
            std::fs::write(&file, after)?;
        }
    }
    // The game code and the glTFs stay as they were: whoever wrote them changes them.
    let left: Vec<String> = users_outside.iter().filter(|user| !AssetKind::from_path(user).is_some_and(is_text)).map(|user| format!("• {user}")).collect();
    if !left.is_empty() {
        Toast::warning(tr("Some files still use the old paths")).text(left.join("\n")).show(cx);
    }
    let folder_moves: Vec<(String, String)> = moves.iter().map(|(item, to)| (item.path().to_owned(), to.clone())).collect();
    state.update(cx, |state, cx| {
        for (from, to) in &assets {
            state.start_level_moved(from, Some(to.clone()), cx);
        }
        if let Some(to) = state.selected.as_deref().and_then(|selected| moved_path(selected, &assets)) {
            state.selected = Some(to);
        }
        if let Some(to) = state.selected_folder.as_deref().and_then(|folder| moved_path(folder, &folder_moves)) {
            state.selected_folder = Some(to);
        }
        state.picked = state
            .picked
            .iter()
            .map(|item| match item {
                Item::Asset(path) => Item::Asset(moved_path(path, &folder_moves).unwrap_or_else(|| path.clone())),
                Item::Folder(path) => Item::Folder(moved_path(path, &folder_moves).unwrap_or_else(|| path.clone())),
            })
            .collect();
        if let Some(to) = moved_path(&state.folder, &folder_moves) {
            state.folder = to;
        }
        if let Some(open) = &mut state.current {
            open.dirs = Arc::new(crate::project::content_dirs(&content));
        }
        let what = moves.iter().map(|(item, _)| file_name(item.path())).collect::<Vec<_>>().join(", ");
        state.import_moved(trf("Moved {what}", &[("what", &what)]).to_string(), assets.clone(), cx);
    });
    session.update(cx, |session, cx| {
        if let Some(to) = level_moves {
            session.scene_is_file(content.join(to), cx);
        } else if let Some(level) = level.filter(|_| reload) {
            session.load_scene(level, cx);
        }
    });
    Ok(())
}

/// One model per object of the GLB at `path`, in a folder next to it.
pub fn split_model(path: &str, cx: &mut App) -> Result<(String, Vec<String>)> {
    let content = asset_actions::open(cx)?;
    let (folder, paths) = crate::import_files::split_model(&content, path)?;
    let state = ProjectState::global(cx);
    state.update(cx, |state, cx| {
        if let Some(open) = &mut state.current {
            open.dirs = Arc::new(crate::project::content_dirs(&content));
        }
        state.folder = folder.clone();
        state.import_all(trf("Split {name} into {count} models", &[("name", &file_name(path)), ("count", &paths.len())]).to_string(), cx);
    });
    Toast::success(trf("{name}: {count} models", &[("name", &file_name(path)), ("count", &paths.len())]))
        .text(trf("One per object, in the folder {folder}. The whole model is still there: delete it if you no longer need it.", &[("folder", &folder)]))
        .show(cx);
    Ok((folder, paths))
}

/// The assets an item stands for: itself, or everything inside the folder.
fn assets_of(open: &OpenProject, item: &Item) -> Vec<String> {
    match item {
        Item::Asset(path) => vec![path.clone()],
        Item::Folder(folder) => open.db.assets.values().filter(|record| record.path.starts_with(&format!("{folder}/"))).map(|record| record.path.clone()).collect(),
    }
}

/// Without the items inside a folder that is in the list too.
fn outermost(items: &[Item]) -> Vec<Item> {
    items.iter().filter(|item| !items.iter().any(|other| matches!(other, Item::Folder(folder) if other != *item && item.within(folder)))).cloned().collect()
}

/// Asks for confirmation, then sends the items to the Recycle Bin.
pub fn ask_delete(items: Vec<Item>, window: &mut Window, cx: &mut App) {
    let items = outermost(&items);
    if let [Item::Asset(path)] = items.as_slice() {
        return asset_actions::ask_delete(path.clone(), window, cx);
    }
    if items.is_empty() {
        return;
    }
    let Some((count, users)) = ProjectState::global(cx).read(cx).current.as_ref().map(|open| {
        let assets: Vec<String> = items.iter().flat_map(|item| assets_of(open, item)).collect();
        let deleted: BTreeSet<&str> = assets.iter().map(String::as_str).collect();
        let mut outside = BTreeSet::new();
        for asset in &assets {
            outside.extend(users(open, asset).into_iter().filter(|user| !deleted.contains(user.as_str())));
        }
        (assets.len(), outside)
    }) else {
        return;
    };
    const SHOWN: usize = 8;
    let list = |names: Vec<String>| {
        let total = names.len();
        let mut text = names.into_iter().take(SHOWN).map(|name| format!("• {name}")).collect::<Vec<_>>().join("\n");
        if total > SHOWN {
            text.push_str(&trf("\n…and {count} more", &[("count", &(total - SHOWN))]));
        }
        text
    };
    let title = match items.as_slice() {
        [Item::Folder(folder)] => trf("Delete the folder {name}?", &[("name", &file_name(folder))]),
        _ => trf("Delete {count} items?", &[("count", &items.len())]),
    };
    let mut detail = match items.as_slice() {
        [Item::Folder(_)] => trf("It goes to the Recycle Bin with the {count} assets inside it.", &[("count", &count)]).to_string(),
        _ => format!(
            "{}\n\n{}",
            list(items.iter().map(|item| match item {
                Item::Folder(folder) => format!("{}/", file_name(folder)),
                Item::Asset(path) => file_name(path).to_owned(),
            }).collect()),
            trf("{count} assets in all go to the Recycle Bin.", &[("count", &count)])
        ),
    };
    if !users.is_empty() {
        detail.push_str("\n\n");
        detail.push_str(&trf("Still used by:\n{names}\n\nThey will miss them.", &[("names", &list(users.into_iter().collect()))]));
    }
    detail.push_str("\n\n");
    detail.push_str(&tr("You can restore them from the Recycle Bin."));
    let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &[PromptButton::ok(tr("Delete")), PromptButton::cancel(tr("Cancel"))], cx);
    cx.spawn(async move |cx| {
        if let Ok(0) = answer.await {
            cx.update(|cx| asset_actions::report(delete_items(&items, cx), tr("Cannot delete"), cx));
        }
    })
    .detach();
}

/// Sends assets and folders (with everything inside) to the Recycle Bin.
pub fn delete_items(items: &[Item], cx: &mut App) -> Result<()> {
    let items = outermost(items);
    let content = asset_actions::open(cx)?;
    let assets: Vec<String> = {
        let state = ProjectState::global(cx).read(cx);
        let open = state.current.as_ref().context(tr("No project open"))?;
        items.iter().flat_map(|item| assets_of(open, item)).collect()
    };
    for asset in &assets {
        crate::panels::asset_document::discard_draft(asset);
    }
    Workspace::global(cx).update(cx, |workspace, cx| {
        for asset in &assets {
            workspace.close_asset_document(asset, cx);
        }
    });
    let mut files: Vec<PathBuf> = Vec::new();
    for item in &items {
        let file = content.join(item.path());
        if matches!(item, Item::Asset(_)) {
            files.extend(oxide_project::companions(&file.to_string_lossy()).into_iter().map(PathBuf::from).filter(|file| file.exists()));
        }
        if file.exists() {
            files.push(file);
        }
    }
    let level = Session::global(cx).read(cx).scene_path.clone();
    let level_deleted = level.as_ref().is_some_and(|level| assets.iter().any(|asset| content.join(asset) == *level));
    let recycled = cx.background_executor().spawn(async move { crate::win32::recycle(&files) });
    cx.spawn(async move |cx| {
        let recycled = recycled.await;
        cx.update(|cx| {
            if recycled.is_ok() {
                ProjectState::global(cx).update(cx, |state, cx| {
                    if state.selected.as_ref().is_some_and(|selected| assets.contains(selected)) {
                        state.selected = None;
                    }
                    if state.selected_folder.as_ref().is_some_and(|folder| items.iter().any(|item| Item::Folder(folder.clone()).within(item.path()))) {
                        state.selected_folder = None;
                    }
                    state.picked.retain(|picked| !items.iter().any(|item| picked.within(item.path())));
                    // The open folder went away: back to the nearest one that is left.
                    while items.iter().any(|item| matches!(item, Item::Folder(_)) && Item::Folder(state.folder.clone()).within(item.path())) {
                        state.folder = parent_folder(&state.folder).unwrap_or_default().to_owned();
                    }
                    for asset in &assets {
                        state.start_level_moved(asset, None, cx);
                    }
                    if let Some(open) = &mut state.current {
                        open.dirs = Arc::new(crate::project::content_dirs(&content));
                    }
                    let what = items.iter().map(|item| file_name(item.path())).collect::<Vec<_>>().join(", ");
                    state.import_all(trf("{what} deleted", &[("what", &what)]).to_string(), cx);
                });
                if level_deleted {
                    Session::global(cx).update(cx, |session, cx| session.scene_file_deleted(cx));
                }
            }
            asset_actions::report(recycled, tr("Cannot delete"), cx);
        });
    })
    .detach();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_paths_follow_their_folder() {
        let moves = vec![("props".to_owned(), "art/props".to_owned()), ("rock.png".to_owned(), "art/rock.png".to_owned())];
        assert_eq!(moved_path("props/chair.glb", &moves).as_deref(), Some("art/props/chair.glb"));
        assert_eq!(moved_path("props", &moves).as_deref(), Some("art/props"));
        assert_eq!(moved_path("rock.png", &moves).as_deref(), Some("art/rock.png"));
        assert_eq!(moved_path("propsx/a.png", &moves), None);
    }

    #[test]
    fn items_inside_a_deleted_folder_are_left_to_it() {
        let items = vec![Item::Folder("a".into()), Item::Asset("a/x.png".into()), Item::Folder("a/b".into()), Item::Asset("ab.png".into())];
        assert_eq!(outermost(&items), vec![Item::Folder("a".into()), Item::Asset("ab.png".into())]);
    }
}
