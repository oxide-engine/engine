//! Finds the functions a game exposes to its scripts with `#[tarsia_fn]` by reading
//! its Rust sources, without compiling them.

use std::path::Path;

use crate::types::RustLocation;

/// The name each `#[tarsia_fn]` under `root` has in the scripts, and where it is.
/// Skips what is not source of the game: `target`, `Content` and hidden folders.
pub fn scan(root: &Path) -> Vec<(String, RustLocation)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !name.starts_with('.') && !matches!(name.as_str(), "target" | "Content" | "node_modules" | "Saved") {
                    folders.push(path);
                }
            } else if name.ends_with(".rs")
                && let Ok(source) = std::fs::read_to_string(&path)
            {
                found.extend(names_in(&source).into_iter().map(|(name, line)| {
                    (name, RustLocation { file: path.to_string_lossy().into_owned(), line })
                }));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Names and lines (from 1) of the `#[tarsia_fn]` functions of one source.
fn names_in(source: &str) -> Vec<(String, u32)> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(offset) = source[at..].find("tarsia_fn") {
        let start = at + offset;
        at = start + "tarsia_fn".len();
        let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
        let before = source[line_start..start].trim();
        if before != "#[" && !(before.starts_with("#[") && before.ends_with("::")) {
            continue;
        }
        let rest = source[at..].trim_start();
        let after_attribute = if rest.starts_with('(') {
            let Some(end) = rest.find(")]") else { continue };
            if let Some(name) = quoted_name(&rest[1..end]) {
                found.push((name, line_of(source, start)));
                continue;
            }
            &rest[end + 2..]
        } else if let Some(rest) = rest.strip_prefix(']') {
            rest
        } else {
            continue;
        };
        // The first `fn` outside comments and other attributes.
        let name = after_attribute
            .lines()
            .filter(|line| !line.trim_start().starts_with("//") && !line.trim_start().starts_with("#["))
            .find_map(|line| {
                let words = line.trim_start();
                let from = if words.starts_with("fn ") { 3 } else { words.find(" fn ")? + 4 };
                let name: String = words[from..].trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                (!name.is_empty()).then_some(name)
            });
        if let Some(name) = name {
            found.push((name, line_of(source, start)));
        }
    }
    found
}

/// `name = "..."` among the arguments of the attribute.
fn quoted_name(arguments: &str) -> Option<String> {
    arguments.split(',').find_map(|argument| {
        let value = argument.trim().strip_prefix("name")?.trim_start().strip_prefix('=')?.trim();
        Some(value.strip_prefix('"')?.strip_suffix('"')?.to_owned())
    })
}

fn line_of(source: &str, at: usize) -> u32 {
    source[..at].matches('\n').count() as u32 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_functions_the_game_exposes() {
        let source = r#"
use oxide_tarsia::tarsia_fn;

#[tarsia_fn]
/// Gold in the purse of the player, not of fn anybody.
pub fn gold() -> f32 { 0.0 }

#[tarsia_fn(name = "quest.start", capability = "gameplay")]
fn start_quest(name: String) {}

#[oxide_tarsia::tarsia_fn(capability = "mod_safe")]
#[inline]
pub(crate) fn heal(amount: f32) {}

// #[tarsia_fn]
fn not_exposed() {}
"#;
        let names: Vec<(String, u32)> = names_in(source);
        assert_eq!(names, [("gold".to_owned(), 4), ("quest.start".to_owned(), 8), ("heal".to_owned(), 11)]);
    }
}
