//! What the editor remembers of a project on this machine, in one file:
//! `.oxide/state.toml` (ignored by git, like the rest of `.oxide/`).
//!
//! New values of this kind are fields here, not new files. Paths are relative
//! to the project, with `/`, so they still hold when its folder is moved or
//! renamed; only a path outside the project stays absolute.

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalState {
    /// The level open last time: it is reopened with the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_level: Option<StoredPath>,
    /// The game executable built last time: the level runs on it while the
    /// new build compiles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_game_build: Option<StoredPath>,
    /// How many play when Play begins; without it, one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_players: Option<u32>,
    /// The network between them: delay (ms), jitter (ms), lost packets (%).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_network: Option<[f32; 3]>,
}

/// The files that held one value each before `state.toml`.
const OLD_FILES: [&str; 2] = ["last_level.txt", "last_scene.txt"];

impl LocalState {
    pub fn file(root: &Path) -> PathBuf {
        root.join(oxide_project::project::CACHE_DIR).join("state.toml")
    }

    /// The state of the project in `root`; empty if there is none, or if the
    /// file cannot be read.
    pub fn read(root: &Path) -> Self {
        let file = Self::file(root);
        for old in OLD_FILES {
            let _ = std::fs::remove_file(file.with_file_name(old));
        }
        let Ok(text) = std::fs::read_to_string(&file) else { return Self::default() };
        toml::from_str(&text).unwrap_or_else(|err| {
            eprintln!("cannot read {}: {err}", file.display());
            Self::default()
        })
    }

    /// Changes the state and writes it, if it is different.
    pub fn update(root: &Path, change: impl FnOnce(&mut Self)) {
        let before = Self::read(root);
        let mut state = before.clone();
        change(&mut state);
        if state == before {
            return;
        }
        if let Err(err) = state.write(root) {
            eprintln!("cannot write {}: {err:#}", Self::file(root).display());
        }
    }

    fn write(&self, root: &Path) -> anyhow::Result<()> {
        let file = Self::file(root);
        std::fs::create_dir_all(file.parent().unwrap_or(root))?;
        // First to the side: an error halfway does not ruin the previous one.
        let partial = file.with_extension("toml.tmp");
        std::fs::write(&partial, toml::to_string_pretty(self)?)?;
        std::fs::rename(partial, file)?;
        Ok(())
    }
}

/// A path as `state.toml` holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StoredPath(String);

impl StoredPath {
    pub fn new(root: &Path, path: &Path) -> Self {
        let text = match inside(root, path) {
            Some(relative) => relative.to_string_lossy().replace('\\', "/"),
            None => path.to_string_lossy().into_owned(),
        };
        Self(text)
    }

    pub fn resolve(&self, root: &Path) -> PathBuf {
        // Component by component, to have the separators of Windows.
        root.join(&self.0).components().collect()
    }
}

/// `path` relative to `root`, if it is inside it. Windows does not look at
/// upper and lower case.
fn inside(root: &Path, path: &Path) -> Option<PathBuf> {
    let root = std::path::absolute(root).ok()?;
    let path = std::path::absolute(path).ok()?;
    let mut rest = path.components();
    let same = |a: Component, b: Component| a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase();
    root.components().all(|part| rest.next().is_some_and(|other| same(part, other))).then(|| rest.as_path().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-local-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".oxide")).unwrap();
        dir
    }

    #[test]
    fn paths_inside_the_project_are_relative() {
        let root = Path::new("N:\\Games\\MyGame");
        let stored = |path: &str| StoredPath::new(root, Path::new(path)).0;
        assert_eq!(stored("N:\\Games\\MyGame\\Content\\levels\\main.scn.ron"), "Content/levels/main.scn.ron");
        assert_eq!(stored("n:/games/mygame/Content/Main.scn.ron"), "Content/Main.scn.ron");
        // Outside: another drive, or a folder whose name only begins the same.
        assert_eq!(stored("T:\\target\\development\\game-1.exe"), "T:\\target\\development\\game-1.exe");
        assert_eq!(stored("N:\\Games\\MyGame2\\a.scn.ron"), "N:\\Games\\MyGame2\\a.scn.ron");
    }

    #[test]
    fn the_state_follows_a_moved_project() {
        let before = scratch("before");
        LocalState::update(&before, |state| {
            state.last_level = Some(StoredPath::new(&before, &before.join("Content\\levels\\main.scn.ron")));
        });
        LocalState::update(&before, |state| {
            state.last_game_build = Some(StoredPath::new(&before, &before.join("target\\development\\game-1.exe")));
        });
        let text = std::fs::read_to_string(LocalState::file(&before)).unwrap();
        assert_eq!(text, "last_level = \"Content/levels/main.scn.ron\"\nlast_game_build = \"target/development/game-1.exe\"\n");

        let after = before.with_file_name(format!("{}-moved", before.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&after);
        std::fs::rename(&before, &after).unwrap();
        let state = LocalState::read(&after);
        assert_eq!(state.last_level.unwrap().resolve(&after), after.join("Content\\levels\\main.scn.ron"));
        assert_eq!(state.last_game_build.unwrap().resolve(&after), after.join("target\\development\\game-1.exe"));
        std::fs::remove_dir_all(&after).unwrap();
    }

    #[test]
    fn old_files_go_and_a_broken_state_is_empty() {
        let root = scratch("old");
        for old in OLD_FILES {
            std::fs::write(root.join(".oxide").join(old), "C:\\somewhere").unwrap();
        }
        std::fs::write(LocalState::file(&root), "last_level = [").unwrap();
        assert_eq!(LocalState::read(&root), LocalState::default());
        for old in OLD_FILES {
            assert!(!root.join(".oxide").join(old).exists());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
