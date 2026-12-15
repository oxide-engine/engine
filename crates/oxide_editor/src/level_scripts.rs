//! What the Tarsia files of the project declare, read by the editor without
//! the game: components (attached to entities), systems (they run in every
//! level) and Live patches (`@persistent` ones belong to the game, the others
//! to the levels that choose them). The Level Settings panel and the Content
//! Browser show which `.ox` files run in the open level.

use crate::session::Session;
use gpui::App;
use oxide_project::AssetKind;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Component,
    System,
    Patch { persistent: bool },
}

/// One top-level declaration of a `.ox` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptItem {
    /// Content path of the file.
    pub path: String,
    pub name: String,
    pub kind: ItemKind,
    /// The first line of its doc comment.
    pub doc: Option<String>,
}

/// The declarations of one source file.
pub fn parse(path: &str, source: &str) -> Vec<ScriptItem> {
    use oxide_tarsia::ast::Item;
    use oxide_tarsia::span::FileId;
    let lexed = oxide_tarsia::lexer::lex(FileId(0), source);
    let first_line = |doc: &Option<String>| doc.as_ref().and_then(|doc| doc.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned));
    oxide_tarsia::parser::parse(FileId(0), &lexed)
        .module
        .items
        .iter()
        .filter_map(|item| {
            let (name, kind, doc) = match item {
                Item::Component(item) => (&item.name.name, ItemKind::Component, first_line(&item.doc)),
                Item::System(item) => (&item.name.name, ItemKind::System, first_line(&item.doc)),
                Item::Patch(item) => (&item.name.name, ItemKind::Patch { persistent: item.is_persistent() }, first_line(&item.doc)),
                _ => return None,
            };
            Some(ScriptItem { path: path.to_owned(), name: name.clone(), kind, doc })
        })
        .collect()
}

thread_local! {
    /// The declarations of each file, kept until it changes.
    static CACHE: RefCell<HashMap<String, (Option<SystemTime>, Vec<ScriptItem>)>> = RefCell::default();
}

/// The declarations of every `.ox` file of the open project, by path.
pub fn scan(cx: &App) -> Vec<ScriptItem> {
    let state = crate::project::ProjectState::global(cx).read(cx);
    let Some(open) = &state.current else { return Vec::new() };
    let content = open.content_dir();
    let mut paths: Vec<String> = open.db.assets.values().filter(|record| record.kind == AssetKind::Script).map(|record| record.path.clone()).collect();
    paths.sort();
    let mut items = Vec::new();
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        for path in paths {
            let file = content.join(&path);
            let modified = std::fs::metadata(&file).ok().and_then(|meta| meta.modified().ok());
            if let Some((when, known)) = cache.get(&path)
                && *when == modified
            {
                items.extend(known.iter().cloned());
                continue;
            }
            let found = std::fs::read_to_string(&file).map(|source| parse(&path, &source)).unwrap_or_default();
            items.extend(found.iter().cloned());
            cache.insert(path, (modified, found));
        }
    });
    items
}

/// The level patches the open level runs, as the game last said.
#[derive(Default)]
struct LevelPatches {
    /// Level file and session generation the answer is about.
    key: Option<(Option<std::path::PathBuf>, u64)>,
    names: Option<Vec<String>>,
    asked: Option<Instant>,
}

thread_local! {
    static LEVEL_PATCHES: RefCell<LevelPatches> = RefCell::default();
}

/// How often the level patches are asked again while someone looks.
const LEVEL_PATCHES_REFRESH: Duration = Duration::from_secs(2);

/// The names of the level patches (not `@persistent`) the open level runs;
/// `None` until the game has answered (or without the Live module). Asks the
/// game again every couple of seconds while it is called.
pub fn level_patches(cx: &mut App) -> Option<Vec<String>> {
    let session = Session::global(cx);
    let (key, client) = {
        let state = session.read(cx);
        ((state.scene_path.clone(), state.generation()), state.client())
    };
    let (names, ask) = LEVEL_PATCHES.with(|known| {
        let mut known = known.borrow_mut();
        if known.key.as_ref() != Some(&key) {
            *known = LevelPatches { key: Some(key.clone()), ..Default::default() };
        }
        let ask = known.asked.is_none_or(|when| when.elapsed() >= LEVEL_PATCHES_REFRESH);
        if ask {
            known.asked = Some(Instant::now());
        }
        (known.names.clone(), ask)
    });
    if ask && let Some(client) = client {
        cx.spawn(async move |cx| {
            let answer = cx
                .background_executor()
                .spawn(async move {
                    let value = client.call(oxide_protocol::live::methods::PATCHES, None).ok()?;
                    serde_json::from_value::<Vec<oxide_protocol::live::PatchRow>>(value).ok()
                })
                .await;
            let Some(rows) = answer else { return };
            let mut names: Vec<String> = rows.into_iter().filter(|row| !row.persistent && row.in_level).map(|row| row.name).collect();
            names.sort();
            let changed = LEVEL_PATCHES.with(|known| {
                let mut known = known.borrow_mut();
                if known.key.as_ref() != Some(&key) || known.names.as_ref() == Some(&names) {
                    return false;
                }
                known.names = Some(names);
                true
            });
            if changed {
                cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
    names
}

/// What each `.ox` file of the project does in the open level, for the
/// Content Browser: its use and a sentence that says why.
pub fn level_uses(cx: &mut App) -> HashMap<String, (Use, String)> {
    if Session::global(cx).read(cx).scene_path.is_none() {
        return HashMap::new();
    }
    let items = scan(cx);
    let chosen = level_patches(cx);
    let attached: Vec<String> = Session::global(cx).read(cx).entities.iter().filter_map(|row| row.script.clone()).collect();
    // Unknown level patches (no answer yet): none of them counts as running.
    let uses = uses(&items, &attached, Some(chosen.as_deref().unwrap_or(&[])));
    uses.into_iter()
        .map(|(path, use_)| {
            let on = attached.iter().filter(|script| script.trim_start_matches('/') == path).count();
            let names: Vec<&str> = items.iter().filter(|item| item.path == path).map(|item| item.name.as_str()).collect();
            let why = match use_ {
                Use::Always => crate::i18n::trf("Runs in every level: {names}", &[("names", &names.join(", "))]).to_string(),
                Use::InLevel if on > 0 => crate::i18n::trf("Runs on {count} objects of this level", &[("count", &on)]).to_string(),
                Use::InLevel => crate::i18n::trf("Runs in this level: {names}", &[("names", &names.join(", "))]).to_string(),
                Use::NotUsed => crate::i18n::tr("Nothing of it runs in this level").to_string(),
            };
            (path, (use_, why))
        })
        .collect()
}

/// The `.ox` files that run in the open level (every level, or this one).
pub fn in_level_paths(cx: &mut App) -> HashSet<String> {
    level_uses(cx).into_iter().filter(|(_, (use_, _))| *use_ != Use::NotUsed).map(|(path, _)| path).collect()
}

/// How a `.ox` file takes part in the open level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// A system or a `@persistent` patch: it runs in every level.
    Always,
    /// A level patch this level runs, or a component an entity of it uses.
    InLevel,
    /// Declared, but nothing of it runs in this level.
    NotUsed,
}

/// The use of each file, from its declarations, the scripts attached to the
/// entities of the level and the level patches it runs (`None`: all).
pub fn uses(items: &[ScriptItem], attached: &[String], level_patches: Option<&[String]>) -> HashMap<String, Use> {
    let mut uses: HashMap<String, Use> = HashMap::new();
    for item in items {
        let use_ = match &item.kind {
            ItemKind::System | ItemKind::Patch { persistent: true } => Use::Always,
            ItemKind::Patch { persistent: false } if level_patches.is_none_or(|chosen| chosen.iter().any(|name| *name == item.name)) => Use::InLevel,
            ItemKind::Component if attached.iter().any(|path| path.trim_start_matches('/') == item.path) => Use::InLevel,
            _ => Use::NotUsed,
        };
        let entry = uses.entry(item.path.clone()).or_insert(Use::NotUsed);
        *entry = match (*entry, use_) {
            (Use::Always, _) | (_, Use::Always) => Use::Always,
            (Use::InLevel, _) | (_, Use::InLevel) => Use::InLevel,
            _ => Use::NotUsed,
        };
    }
    uses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_and_their_use_in_a_level() {
        let source = "/// Lights the club.\n@persistent\npatch Club {\n    signal a = 1.0\n}\n\npatch Garden {\n    signal b = 1.0\n}\n\ncomponent Spinner {\n    speed: float = 1.0\n}\n";
        let items = parse("live/club.ox", source);
        assert_eq!(
            items.iter().map(|item| (item.name.as_str(), item.kind.clone())).collect::<Vec<_>>(),
            vec![("Club", ItemKind::Patch { persistent: true }), ("Garden", ItemKind::Patch { persistent: false }), ("Spinner", ItemKind::Component)]
        );
        assert_eq!(items[0].doc.as_deref(), Some("Lights the club."));
        let only_spinner = parse("spin.ox", "component Spinner {\n    speed: float = 1.0\n}\n");
        let garden = parse("garden.ox", "patch Garden {\n    signal b = 1.0\n}\n");
        let all: Vec<ScriptItem> = only_spinner.iter().chain(garden.iter()).cloned().collect();
        let uses_now = uses(&all, &["/spin.ox".to_owned()], Some(&["Other".to_owned()]));
        assert_eq!(uses_now["spin.ox"], Use::InLevel);
        assert_eq!(uses_now["garden.ox"], Use::NotUsed);
        assert_eq!(uses(&all, &[], None)["garden.ox"], Use::InLevel);
        assert_eq!(uses(&items, &[], Some(&[]))["live/club.ox"], Use::Always);
    }
}
