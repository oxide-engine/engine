//! Le cartelle dell'Outliner, come quelle di Unreal: solo ordine nell'editor.
//! Un'entità radice ha la sua cartella nel componente `EditorFolder` del
//! gioco (salvato con il livello); le cartelle sono i percorsi con `/` che
//! ne vengono fuori, più quelle vuote create in questa sessione dell'editor.
//! Le operazioni (spostare, rinominare, eliminare) sono in
//! `session::folders`, con l'annulla.

use std::collections::BTreeSet;

/// Il nome proposto per una cartella nuova.
pub const NEW_FOLDER: &str = "New Folder";

/// Un percorso pulito: niente spazi ai bordi dei pezzi, niente pezzi vuoti,
/// `\` come `/`.
pub fn normalize(path: &str) -> String {
    path.split(['/', '\\']).map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("/")
}

/// La cartella che contiene `path` (`None` per quelle in cima).
pub fn parent(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(parent, _)| parent)
}

/// L'ultimo pezzo del percorso: il nome mostrato.
pub fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `path` e tutte le cartelle che lo contengono.
pub fn with_ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(at, _)| &path[..at]).chain(std::iter::once(path))
}

/// `path` è `folder` o sta dentro.
pub fn is_inside(path: &str, folder: &str) -> bool {
    path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// Il percorso di `path` dopo che la cartella `from` diventa `to`
/// (`None` = la radice); `None` se `path` non è dentro `from`.
pub fn moved(path: &str, from: &str, to: Option<&str>) -> Option<Option<String>> {
    if !is_inside(path, from) {
        return None;
    }
    let rest = &path[from.len()..];
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    Some(match (to, rest.is_empty()) {
        (Some(to), true) => Some(to.to_owned()),
        (Some(to), false) => Some(format!("{to}/{rest}")),
        (None, true) => None,
        (None, false) => Some(rest.to_owned()),
    })
}

/// Un nome libero per una cartella nuova dentro `parent`: "New Folder",
/// poi "New Folder 2"…
pub fn unique_child(existing: &BTreeSet<String>, parent: Option<&str>, base: &str) -> String {
    let join = |name: &str| parent.map_or_else(|| name.to_owned(), |parent| format!("{parent}/{name}"));
    let mut candidate = join(base);
    let mut index = 2;
    while existing.contains(&candidate) {
        candidate = join(&format!("{base} {index}"));
        index += 1;
    }
    candidate
}

/// L'id di riga di una cartella nell'Outliner: il bit alto acceso, che negli
/// id delle entità di Bevy (indice e generazione) non c'è.
pub fn row_id(path: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish() | (1 << 63)
}

pub fn is_folder_row(id: u64) -> bool {
    id & (1 << 63) != 0
}

/// Orders names as Unreal's Outliner does: case-insensitive, with runs of
/// digits compared as numbers, so "Band 2" comes before "Band 10".
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.next_if(char::is_ascii_digit) {
                        digits.push(c);
                    }
                    digits.trim_start_matches('0').to_owned()
                };
                let (x, y) = (number(&mut a), number(&mut b));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(&y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(normalize(" Enemies / /Guards\\ "), "Enemies/Guards");
        assert_eq!(parent("Enemies/Guards"), Some("Enemies"));
        assert_eq!(parent("Enemies"), None);
        assert_eq!(leaf("Enemies/Guards"), "Guards");
        assert_eq!(with_ancestors("A/B/C").collect::<Vec<_>>(), ["A", "A/B", "A/B/C"]);
        assert!(is_inside("A/B", "A") && is_inside("A", "A") && !is_inside("AB", "A"));
    }

    #[test]
    fn moving_and_renaming_folders() {
        assert_eq!(moved("A/B/C", "A/B", Some("X")), Some(Some("X/C".into())));
        assert_eq!(moved("A/B", "A/B", Some("X/Y")), Some(Some("X/Y".into())));
        // Eliminare una cartella porta il contenuto un livello su.
        assert_eq!(moved("A/B/C", "A/B", Some("A")), Some(Some("A/C".into())));
        assert_eq!(moved("A/C", "A", None), Some(Some("C".into())));
        assert_eq!(moved("A", "A", None), Some(None));
        assert_eq!(moved("AB", "A", None), None);
    }

    #[test]
    fn new_folder_names_are_unique() {
        let existing: BTreeSet<String> = ["New Folder", "Props/New Folder"].map(String::from).into();
        assert_eq!(unique_child(&existing, None, NEW_FOLDER), "New Folder 2");
        assert_eq!(unique_child(&existing, Some("Props"), NEW_FOLDER), "Props/New Folder 2");
        assert_eq!(unique_child(&existing, Some("Lights"), NEW_FOLDER), "Lights/New Folder");
        assert!(is_folder_row(row_id("A")) && !is_folder_row(4294966238));
    }

    #[test]
    fn names_sort_with_numbers_as_numbers() {
        let mut names = vec!["Band 10", "band 2", "Band 1", "Band 02a", "Light", "Band"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["Band", "Band 1", "band 2", "Band 02a", "Band 10", "Light"]);
    }
}
