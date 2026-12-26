//! Which copy of the engine a project uses, and how to move it to another.
//!
//! A game depends on `oxide_runtime` through a path: if that copy is of
//! another version, the editor cannot talk to it.

use crate::template::BEVY_VERSION;
use anyhow::{Context as _, Result, bail};
use oxide_project::Project;
use std::path::{Path, PathBuf};

const RUNTIME: &str = "crates/oxide_runtime";

/// The root of the engine used by the game in `game_dir`. `None`: it does not depend on
/// `oxide_runtime` through a path, so it is not known.
pub fn engine_of(game_dir: &Path) -> Option<PathBuf> {
    match runtime_path(&std::fs::read_to_string(game_dir.join("Cargo.toml")).ok()?) {
        Some(path) => Some(game_dir.join(path).parent()?.parent()?.to_path_buf()),
        // Inside the engine repository the dependency comes from the workspace.
        None => game_dir.ancestors().find(|dir| dir.join(RUNTIME).join("Cargo.toml").is_file()).map(Path::to_path_buf),
    }
}

/// The protocol version of a copy of the engine: the fingerprint of its
/// `oxide_protocol` sources, as its build would compute it.
pub fn protocol_of(engine: &Path) -> Option<u32> {
    oxide_protocol::fingerprint::source_fingerprint(&engine.join("crates/oxide_protocol/src"))
}

/// Makes the project use the copy of the engine in `engine`.
pub fn update_project(project: &mut Project, engine: &Path) -> Result<()> {
    // The game lives in another copy of the engine: switch to the same game in this one.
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
    let text = with_corrected_crates(&text, engine).unwrap_or(text);
    std::fs::write(&manifest, text).with_context(|| format!("writing {}", manifest.display()))?;
    // As at creation: the same versions of the engine's dependencies.
    for (from, to) in [("Cargo.lock", "Cargo.lock"), ("rust-toolchain.toml", "rust-toolchain.toml")] {
        let from = engine.join(from);
        if from.is_file() {
            std::fs::copy(&from, game_dir.join(to)).with_context(|| format!("copying {}", from.display()))?;
        }
    }
    // The skills of the agents describe this engine.
    crate::skills::update_project(engine, &project.root)?;
    Ok(())
}

/// Makes the game in `game_dir` use the crates of others that the engine corrects
/// (`third_party`). `[patch.crates-io]` does not travel with a dependency: each project
/// says it in its own `Cargo.toml`, and one made before a correction does not have it.
/// Returns the crates it added.
pub fn use_corrected_crates(game_dir: &Path) -> Result<Vec<String>> {
    let manifest = game_dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;
    // A game of the engine's workspace has the corrections of the workspace.
    let Some(engine) = runtime_path(&text).and_then(|_| engine_of(game_dir)) else { return Ok(Vec::new()) };
    let added = missing_corrections(&text, &engine);
    if let Some(text) = with_corrected_crates(&text, &engine) {
        std::fs::write(&manifest, text).with_context(|| format!("writing {}", manifest.display()))?;
    }
    Ok(added)
}

/// The names of the corrected crates of `engine`.
fn corrected_crates(engine: &Path) -> Vec<String> {
    let folders = std::fs::read_dir(engine.join("third_party")).into_iter().flatten().flatten();
    let mut names: Vec<String> =
        folders.filter(|folder| folder.path().join("Cargo.toml").is_file()).map(|folder| folder.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn missing_corrections(manifest: &str, engine: &Path) -> Vec<String> {
    let Ok(manifest) = toml::from_str::<toml::Table>(manifest) else { return Vec::new() };
    let patched = manifest.get("patch").and_then(|patch| patch.get("crates-io"));
    corrected_crates(engine).into_iter().filter(|name| patched.is_none_or(|patched| patched.get(name).is_none())).collect()
}

/// The `Cargo.toml` with the corrections it does not have. `None`: it has them all.
fn with_corrected_crates(text: &str, engine: &Path) -> Option<String> {
    let missing = missing_corrections(text, engine);
    if missing.is_empty() {
        return None;
    }
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: String =
        missing.iter().map(|name| format!("{name} = {{ path = \"{}/third_party/{name}\" }}{newline}", forward_slashes(engine))).collect();
    let mut updated = String::with_capacity(text.len() + lines.len());
    let mut placed = false;
    for line in text.split_inclusive('\n') {
        updated.push_str(line);
        if !placed && line.trim_end() == "[patch.crates-io]" {
            if !line.ends_with('\n') {
                updated.push_str(newline);
            }
            updated.push_str(&lines);
            placed = true;
        }
    }
    if !placed {
        if !updated.ends_with('\n') {
            updated.push_str(newline);
        }
        updated.push_str(&format!("{newline}# Crates that the engine corrects: see OXIDE.md in their folders.{newline}[patch.crates-io]{newline}{lines}"));
    }
    // A table written in another way (`[patch]` with an inline table) is left to its author.
    toml::from_str::<toml::Table>(&updated).ok()?;
    Some(updated)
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

/// The `Cargo.toml` with the new engine paths and Bevy version. The text
/// is changed, so comments and order stay. `None` if it does not depend
/// on the engine through a path.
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

/// The same game in `engine`: `<other copy>/games/sponza` → `<engine>/games/sponza`.
fn same_game(dir: &Path, engine: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .filter_map(|ancestor| dir.strip_prefix(ancestor).ok())
        .filter(|relative| !relative.as_os_str().is_empty())
        .map(|relative| engine.join(relative))
        // The first is the shortest: the other copies can sit inside `engine`.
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
        let text = "# comment\n[dependencies]\noxide_runtime = { path = \"N:/old/crates/oxide_runtime\" }\noxide_ui = { path = \"N:/old/crates/oxide_ui\" }\nbevy = \"=0.19.0\"\nrand = \"0.9\"\n";
        let updated = retarget(text, "N:/new").unwrap();
        assert_eq!(runtime_path(&updated).as_deref(), Some("N:/new/crates/oxide_runtime"));
        assert!(updated.contains("N:/new/crates/oxide_ui") && updated.contains("# comment") && updated.contains("rand = \"0.9\""));
        assert!(updated.contains(&format!("bevy = \"{BEVY_VERSION}\"")), "{updated}");
        assert!(retarget("[dependencies]\noxide_runtime.workspace = true\n", "N:/new").is_none());
    }

    #[test]
    fn a_project_gets_the_corrected_crates() {
        let engine = this_engine();
        let names = corrected_crates(&engine);
        assert!(names.iter().any(|name| name == "wgpu-hal") && names.iter().any(|name| name == "bevy_rapier3d"), "{names:?}");
        let path = |text: &str, name: &str| {
            let manifest: toml::Table = toml::from_str(text).unwrap();
            manifest["patch"]["crates-io"][name]["path"].as_str().unwrap().to_owned()
        };
        let root = forward_slashes(&engine);
        // One made before there was any, and one with a part of them and something of its own.
        for text in [
            "[package]\nname = \"game\"".to_owned(),
            format!("[package]\r\nname = \"game\"\r\n\r\n# mine\r\n[patch.crates-io]\r\nwgpu-hal = {{ path = \"{root}/third_party/wgpu-hal\" }}\r\nrand = {{ path = \"../rand\" }}\r\n\r\n[profile.dev]\r\nopt-level = 1\r\n"),
        ] {
            let updated = with_corrected_crates(&text, &engine).unwrap();
            for name in &names {
                assert_eq!(path(&updated, name), format!("{root}/third_party/{name}"));
            }
            assert!(updated.starts_with(text.split("[patch").next().unwrap()), "{updated}");
            assert_eq!(updated.contains("rand"), text.contains("rand"));
            assert_eq!(with_corrected_crates(&updated, &engine), None, "once is enough");
        }
        // The games of the repository have the corrections of the workspace.
        assert!(use_corrected_crates(&engine.join("games/sponza")).unwrap().is_empty());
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
