//! Quale copia dell'engine usa un progetto, e come passarlo a un'altra.
//!
//! Un gioco dipende da `oxide_runtime` con un percorso: se quella copia è di
//! un'altra versione, l'editor non può parlarci.

use crate::template::BEVY_VERSION;
use anyhow::{Context as _, Result, bail};
use oxide_project::Project;
use std::path::{Path, PathBuf};

const RUNTIME: &str = "crates/oxide_runtime";

/// La radice dell'engine usato dal gioco in `game_dir`. `None`: non dipende da
/// `oxide_runtime` con un percorso, quindi non si sa.
pub fn engine_of(game_dir: &Path) -> Option<PathBuf> {
    match runtime_path(&std::fs::read_to_string(game_dir.join("Cargo.toml")).ok()?) {
        Some(path) => Some(game_dir.join(path).parent()?.parent()?.to_path_buf()),
        // Dentro il repository dell'engine la dipendenza è del workspace.
        None => game_dir.ancestors().find(|dir| dir.join(RUNTIME).join("Cargo.toml").is_file()).map(Path::to_path_buf),
    }
}

/// La versione del protocollo di una copia dell'engine, letta dai sorgenti.
pub fn protocol_of(engine: &Path) -> Option<u32> {
    let source = std::fs::read_to_string(engine.join("crates/oxide_protocol/src/lib.rs")).ok()?;
    let value = source.split("pub const PROTOCOL_VERSION: u32 =").nth(1)?;
    value.split(';').next()?.trim().parse().ok()
}

/// Fa usare al progetto la copia dell'engine in `engine`.
pub fn update_project(project: &mut Project, engine: &Path) -> Result<()> {
    // Il gioco sta in un'altra copia dell'engine: si passa allo stesso gioco di questa.
    if let Some(dir) = &project.config.game.dir
        && let dir = project.root.join(dir)
        && std::fs::read_to_string(dir.join("Cargo.toml")).map_or(true, |manifest| runtime_path(&manifest).is_none())
        && let Some(game) = same_game(&dir, engine)
    {
        project.config.game.dir = Some(forward_slashes(&game));
        return project.save();
    }
    let game_dir = project.game_dir()?;
    let manifest = game_dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;
    let Some(text) = retarget(&text, &forward_slashes(engine)) else {
        bail!("{} belongs to another copy of OxideEngine", game_dir.display());
    };
    std::fs::write(&manifest, text).with_context(|| format!("writing {}", manifest.display()))?;
    // Come alla creazione: le stesse versioni delle dipendenze dell'engine.
    for (from, to) in [("Cargo.lock", "Cargo.lock"), ("templates/game/rust-toolchain.toml", "rust-toolchain.toml")] {
        let from = engine.join(from);
        if from.is_file() {
            std::fs::copy(&from, game_dir.join(to)).with_context(|| format!("copying {}", from.display()))?;
        }
    }
    Ok(())
}

fn forward_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn dependency<'a>(manifest: &'a toml::Table, name: &str) -> Option<&'a toml::Value> {
    manifest.get("dependencies")?.get(name)
}

fn runtime_path(manifest: &str) -> Option<String> {
    let manifest: toml::Table = toml::from_str(manifest).ok()?;
    Some(dependency(&manifest, "oxide_runtime")?.get("path")?.as_str()?.to_owned())
}

/// Il `Cargo.toml` con i percorsi dell'engine e la versione di Bevy nuovi. Si
/// cambia il testo, così commenti e ordine restano. `None` se non dipende
/// dall'engine con un percorso.
fn retarget(text: &str, engine: &str) -> Option<String> {
    let path = runtime_path(text)?;
    let old = path.replace('\\', "/").strip_suffix("oxide_runtime")?.len();
    let mut updated = text.replace(&path[..old], &format!("{engine}/crates/"));
    let manifest: toml::Table = toml::from_str(text).ok()?;
    let bevy = dependency(&manifest, "bevy").and_then(|bevy| bevy.as_str().or_else(|| bevy.get("version")?.as_str()));
    if let Some(bevy) = bevy {
        updated = updated
            .split_inclusive('\n')
            .map(|line| if line.starts_with("bevy ") || line.starts_with("bevy=") { line.replacen(bevy, BEVY_VERSION, 1) } else { line.to_owned() })
            .collect();
    }
    Some(updated)
}

/// Lo stesso gioco in `engine`: `<altra copia>/games/sponza` → `<engine>/games/sponza`.
fn same_game(dir: &Path, engine: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .filter_map(|ancestor| dir.strip_prefix(ancestor).ok())
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(|relative| engine.join(relative))
        // La prima è la più corta: le altre copie possono stare dentro `engine`.
        .find(|game| game.join("Cargo.toml").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn this_engine() -> PathBuf {
        crate::template::engine_root_from_build().unwrap()
    }

    #[test]
    fn finds_the_engine_and_its_protocol() {
        let engine = this_engine();
        assert_eq!(protocol_of(&engine), Some(oxide_protocol::PROTOCOL_VERSION));
        assert_eq!(engine_of(&engine.join("games/sponza")).as_deref(), Some(engine.as_path()));
    }

    #[test]
    fn retargets_the_manifest_keeping_the_rest() {
        let text = "# commento\n[dependencies]\noxide_runtime = { path = \"N:/old/crates/oxide_runtime\" }\noxide_ui = { path = \"N:/old/crates/oxide_ui\" }\nbevy = \"=0.19.0\"\nrand = \"0.9\"\n";
        let updated = retarget(text, "N:/new").unwrap();
        assert_eq!(runtime_path(&updated).as_deref(), Some("N:/new/crates/oxide_runtime"));
        assert!(updated.contains("N:/new/crates/oxide_ui") && updated.contains("# commento") && updated.contains("rand = \"0.9\""));
        assert!(updated.contains(&format!("bevy = \"{BEVY_VERSION}\"")), "{updated}");
        assert!(retarget("[dependencies]\noxide_runtime.workspace = true\n", "N:/new").is_none());
    }

    #[test]
    fn finds_the_same_game_in_this_engine() {
        let engine = this_engine();
        assert_eq!(same_game(Path::new("X:/gone/copy/games/sponza"), &engine), Some(engine.join("games/sponza")));
        let nested = engine.join(".claude/worktrees/old/games/sponza");
        assert_eq!(same_game(&nested, &engine), Some(engine.join("games/sponza")));
        assert_eq!(same_game(Path::new("X:/somewhere/mine"), &engine), None);
    }
}
