//! Dove si usano le chiavi: i testi `"@chiave"` nei file del Content (UI,
//! livelli, script Tarsia) e nel codice Rust del gioco. Un testo costruito dal
//! codice (`format!("@action.{name}")`) rende usate tutte le chiavi che
//! cominciano così.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Dove sta un riferimento.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    /// Un asset, con il percorso nel Content.
    Content(String),
    /// Un file del codice del gioco, con il percorso completo.
    Code(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reference {
    pub place: Place,
    /// Da 1.
    pub line: usize,
}

impl Reference {
    /// Il nome breve da mostrare (`ui/screens/hud.oxui:12`, `src/combat.rs:150`).
    pub fn label(&self, game: Option<&Path>) -> String {
        let file = match &self.place {
            Place::Content(path) => path.clone(),
            Place::Code(path) => game
                .and_then(|game| path.strip_prefix(game).ok())
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/"),
        };
        format!("{file}:{}", self.line)
    }
}

#[derive(Debug, Clone, Default)]
pub struct References {
    pub keys: BTreeMap<String, Vec<Reference>>,
    /// Prefissi di chiavi composte dal codice.
    pub prefixes: BTreeMap<String, Vec<Reference>>,
    /// Il crate del gioco, per i nomi brevi.
    pub game: Option<PathBuf>,
}

impl References {
    /// I riferimenti a una chiave, anche attraverso un prefisso.
    pub fn of(&self, key: &str) -> Vec<&Reference> {
        let mut found: Vec<&Reference> = self.keys.get(key).map(|list| list.iter().collect()).unwrap_or_default();
        for (prefix, list) in &self.prefixes {
            if key.starts_with(prefix.as_str()) {
                found.extend(list);
            }
        }
        found
    }

    pub fn is_used(&self, key: &str) -> bool {
        self.keys.contains_key(key) || self.prefixes.keys().any(|prefix| key.starts_with(prefix.as_str()))
    }
}

/// I file del Content che possono contenere testi.
fn is_text_asset(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".oxui", ".scn.ron", ".ox", ".oxanim", ".oxfx"].iter().any(|ext| lower.ends_with(ext))
}

/// Cerca `"@chiave"` e `"@prefisso{` in un testo. Restituisce (chiave o
/// prefisso, riga, è un prefisso). Le sorgenti dei menu a tendina
/// (`source: "@languages"`) non sono chiavi.
pub fn scan(text: &str) -> Vec<(String, usize, bool)> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find("\"@") {
            let source = rest[..at].trim_end().ends_with("source:");
            let after = &rest[at + 2..];
            let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))).unwrap_or(after.len());
            let key = &after[..end];
            let next = after[end..].chars().next();
            if !key.is_empty() && !source {
                match next {
                    Some('"') => found.push((key.to_owned(), index + 1, false)),
                    Some('{') => found.push((key.to_owned(), index + 1, true)),
                    _ => {}
                }
            }
            rest = &after[end..];
        }
    }
    found
}

/// Sostituisce `"@old"` con `"@new"`. `None` se non c'era.
pub fn rename_in(text: &str, renames: &[(String, String)]) -> Option<String> {
    let mut out = text.to_owned();
    for (old, new) in renames {
        out = out.replace(&format!("\"@{old}\""), &format!("\"@{new}\""));
    }
    (out != text).then_some(out)
}

fn walk(dir: &Path, skip_hidden: bool, keep: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if skip_hidden && (name.starts_with('.') || name == "target") {
            continue;
        }
        if path.is_dir() {
            walk(&path, skip_hidden, keep, out);
        } else if keep(&name) {
            out.push(path);
        }
    }
}

/// I file da guardare: (dove, file su disco).
pub fn files(content: &Path, game: Option<&Path>) -> Vec<(Place, PathBuf)> {
    let mut assets = Vec::new();
    walk(content, true, &is_text_asset, &mut assets);
    let mut list: Vec<(Place, PathBuf)> = assets
        .into_iter()
        .filter_map(|file| {
            let logical = file.strip_prefix(content).ok()?.to_string_lossy().replace('\\', "/");
            Some((Place::Content(logical), file))
        })
        .collect();
    if let Some(game) = game {
        let mut code = Vec::new();
        walk(&game.join("src"), true, &|name: &str| name.ends_with(".rs"), &mut code);
        list.extend(code.into_iter().map(|file| (Place::Code(file.clone()), file)));
    }
    list
}

/// Legge tutto: si chiama fuori dal thread dell'interfaccia.
pub fn collect(content: &Path, game: Option<&Path>) -> References {
    let mut references = References { game: game.map(Path::to_path_buf), ..Default::default() };
    for (place, file) in files(content, game) {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for (key, line, prefix) in scan(&text) {
            let map = if prefix { &mut references.prefixes } else { &mut references.keys };
            map.entry(key).or_default().push(Reference { place: place.clone(), line });
        }
    }
    for list in references.keys.values_mut().chain(references.prefixes.values_mut()) {
        list.sort();
        list.dedup();
    }
    references
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_prefixes_are_found() {
        let text = "text: \"@menu.play\", other: \"@@literal\", Dropdown(source: \"@languages\")\nhud.toast(\"@toast.saved\"); format!(\"@action.{name}\"); \"@ spaced\" \"@\"";
        assert_eq!(
            scan(text),
            vec![("menu.play".to_owned(), 1, false), ("toast.saved".to_owned(), 2, false), ("action.".to_owned(), 2, true)]
        );
        let mut refs = References::default();
        refs.prefixes.insert("action.".into(), vec![Reference { place: Place::Content("a".into()), line: 1 }]);
        assert!(refs.is_used("action.quick_save") && !refs.is_used("menu.play"));
    }

    #[test]
    fn renames_touch_only_whole_keys() {
        let renames = [("menu.play".to_owned(), "menu.start".to_owned())];
        assert_eq!(rename_in("\"@menu.play\" \"@menu.play_again\"", &renames).as_deref(), Some("\"@menu.start\" \"@menu.play_again\""));
        assert_eq!(rename_in("nothing here", &renames), None);
    }

    #[test]
    fn content_and_code_are_scanned() {
        let root = std::env::temp_dir().join(format!("oxide-strings-{}", std::process::id()));
        let content = root.join("Content");
        std::fs::create_dir_all(content.join("ui")).unwrap();
        std::fs::create_dir_all(content.join(".oxide")).unwrap();
        std::fs::create_dir_all(root.join("game/src")).unwrap();
        std::fs::write(content.join("ui/hud.oxui"), "(\n text: \"@hud.score\",\n)").unwrap();
        std::fs::write(content.join(".oxide/copy.oxui"), "\"@hidden\"").unwrap();
        std::fs::write(root.join("game/src/main.rs"), "fn main() {}\nlet t = \"@hud.score\";").unwrap();
        let refs = collect(&content, Some(&root.join("game")));
        let found = &refs.keys["hud.score"];
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].label(refs.game.as_deref()), "ui/hud.oxui:2");
        assert_eq!(found[1].label(refs.game.as_deref()), "src/main.rs:2");
        assert!(!refs.keys.contains_key("hidden"));
        let _ = std::fs::remove_dir_all(root);
    }
}
