//! Watching the game sources.

use anyhow::Result;
use notify::{EventKind, RecursiveMode, Watcher as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Watches `src/`, `Cargo.toml` and `build.rs` of a project plus any extra
/// folders (for example the engine crates during development).
pub struct SourceWatcher {
    _watcher: notify::RecommendedWatcher,
    changes: Receiver<PathBuf>,
}

impl SourceWatcher {
    pub fn new(project_dir: &Path, extra: &[PathBuf]) -> Result<Self> {
        let (tx, changes) = channel();
        let root = project_dir.to_path_buf();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)) {
                return;
            }
            for path in event.paths.into_iter().filter(|p| is_source(&root, p)) {
                let _ = tx.send(path);
            }
        })?;
        let src = project_dir.join("src");
        if src.is_dir() {
            watcher.watch(&src, RecursiveMode::Recursive)?;
        }
        for file in ["Cargo.toml", "build.rs"] {
            let path = project_dir.join(file);
            if path.is_file() {
                watcher.watch(&path, RecursiveMode::NonRecursive)?;
            }
        }
        for dir in extra {
            watcher.watch(dir, RecursiveMode::Recursive)?;
        }
        Ok(Self {
            _watcher: watcher,
            changes,
        })
    }

    /// Waits for a change, then lets `quiet` pass without other changes
    /// (a save often generates several events). Returns the instant of the
    /// first change, from which to measure the cycle, and the files touched.
    pub fn wait_for_change(&self, quiet: Duration) -> (Instant, Vec<PathBuf>) {
        let Ok(first) = self.changes.recv() else {
            return (Instant::now(), Vec::new());
        };
        let at = Instant::now();
        let mut changed = vec![first];
        self.collect(quiet, &mut changed);
        (at, changed)
    }

    /// Changes that arrived in the meantime (for example during a build), without waiting.
    pub fn pending(&self, quiet: Duration) -> Vec<PathBuf> {
        let mut changed: Vec<PathBuf> = self.changes.try_iter().collect();
        if !changed.is_empty() {
            self.collect(quiet, &mut changed);
        }
        changed
    }

    fn collect(&self, quiet: Duration, changed: &mut Vec<PathBuf>) {
        loop {
            match self.changes.recv_timeout(quiet) {
                Ok(path) => changed.push(path),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        changed.sort();
        changed.dedup();
    }
}

/// Only the path relative to the project counts: the project itself can sit
/// inside somebody else's `target` folder.
fn is_source(root: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let in_target = relative.components().any(|c| c.as_os_str() == "target");
    let ext = path.extension().and_then(|e| e.to_str());
    !in_target && matches!(ext, Some("rs" | "toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_sources() {
        let root = Path::new("C:/g");
        assert!(is_source(root, Path::new("C:/g/src/main.rs")));
        assert!(is_source(root, Path::new("C:/g/Cargo.toml")));
        assert!(!is_source(root, Path::new("C:/g/src/main.rs~")));
        assert!(!is_source(root, Path::new("C:/g/target/debug/build/x/out.rs")));
        let nested = Path::new("C:/e/target/games/demo");
        assert!(is_source(nested, Path::new("C:/e/target/games/demo/src/rotator.rs")));
    }
}
