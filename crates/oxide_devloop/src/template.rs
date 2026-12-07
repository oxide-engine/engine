//! Creazione di un progetto di gioco dal template in `templates/game`.

use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};

/// Versione di Bevy usata dall'engine. Il gioco deve dipendere dalla stessa,
/// altrimenti ne compila una seconda copia incompatibile (un test lo verifica).
pub const BEVY_VERSION: &str = "=0.20.1";

/// I file del template, inclusi nell'eseguibile: (percorso relativo, contenuto).
const FILES: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../../../templates/game/Cargo.toml")),
    (".gitignore", include_str!("../../../templates/game/.gitignore")),
    ("rust-toolchain.toml", include_str!("../../../templates/game/rust-toolchain.toml")),
    ("src/main.rs", include_str!("../../../templates/game/src/main.rs")),
    ("src/rotator.rs", include_str!("../../../templates/game/src/rotator.rs")),
    ("src/stroller.rs", include_str!("../../../templates/game/src/stroller.rs")),
    ("Content/characters/mannequin/mannequin.oxanim", include_str!("../../../templates/game/Content/characters/mannequin/mannequin.oxanim")),
    ("Content/characters/mannequin/LICENSE-UAL.txt", include_str!("../../../templates/game/Content/characters/mannequin/LICENSE-UAL.txt")),
    ("Content/shaders/pulse.wesl", include_str!("../../../templates/game/Content/shaders/pulse.wesl")),
    ("Content/effects/fire.oxfx", include_str!("../../../templates/game/Content/effects/fire.oxfx")),
    ("Content/effects/smoke.oxfx", include_str!("../../../templates/game/Content/effects/smoke.oxfx")),
    ("Content/effects/sparks.oxfx", include_str!("../../../templates/game/Content/effects/sparks.oxfx")),
    ("Content/materials/stone.oxmat", include_str!("../../../templates/game/Content/materials/stone.oxmat")),
    ("Content/materials/lava.oxmat", include_str!("../../../templates/game/Content/materials/lava.oxmat")),
    ("Content/materials/water.oxmat", include_str!("../../../templates/game/Content/materials/water.oxmat")),
    ("Content/materials/foliage.oxmat", include_str!("../../../templates/game/Content/materials/foliage.oxmat")),
    ("Content/materials/crystal.oxmat", include_str!("../../../templates/game/Content/materials/crystal.oxmat")),
    ("Content/materials/functions/rim_glow.oxmatfn", include_str!("../../../templates/game/Content/materials/functions/rim_glow.oxmatfn")),
    ("Content/materials/stone_mossy.oxmatinst", include_str!("../../../templates/game/Content/materials/stone_mossy.oxmatinst")),
    ("Content/materials/lava_blue.oxmatinst", include_str!("../../../templates/game/Content/materials/lava_blue.oxmatinst")),
    // UI: le stringhe del gioco, più il tema e le schermate standard di Oxide
    // (le stesse incorporate in oxide_ui), da modificare col UI Editor.
    ("Content/ui/locale/en.oxloc", include_str!("../../../templates/game/Content/ui/locale/en.oxloc")),
    ("Content/ui/locale/it.oxloc", include_str!("../../../templates/game/Content/ui/locale/it.oxloc")),
    ("Content/ui/theme.oxtheme", include_str!("../../oxide_ui/builtin/ui/theme.oxtheme")),
    ("Content/ui/screens/main_menu.oxui", include_str!("../../oxide_ui/builtin/ui/screens/main_menu.oxui")),
    ("Content/ui/screens/pause.oxui", include_str!("../../oxide_ui/builtin/ui/screens/pause.oxui")),
    ("Content/ui/screens/settings.oxui", include_str!("../../oxide_ui/builtin/ui/screens/settings.oxui")),
    ("Content/ui/screens/save_load.oxui", include_str!("../../oxide_ui/builtin/ui/screens/save_load.oxui")),
];

/// I file binari del template (suoni, il manichino animato, le texture dei
/// materiali d'esempio), copiati così come sono.
const BINARY_FILES: &[(&str, &[u8])] = &[
    ("Content/audio/hum.wav", include_bytes!("../../../templates/game/Content/audio/hum.wav")),
    ("Content/characters/mannequin/Mannequin.glb", include_bytes!("../../../templates/game/Content/characters/mannequin/Mannequin.glb")),
    ("Content/materials/textures/rock_albedo.png", include_bytes!("../../../templates/game/Content/materials/textures/rock_albedo.png")),
    ("Content/materials/textures/rock_normal.png", include_bytes!("../../../templates/game/Content/materials/textures/rock_normal.png")),
];

#[derive(Debug, Clone)]
pub struct NewGame {
    /// Cartella da creare.
    pub dir: PathBuf,
    /// Nome del crate; di default il nome della cartella.
    pub name: Option<String>,
    /// Titolo della finestra; di default il nome.
    pub title: Option<String>,
    /// Radice del repository dell'engine (contiene `crates/oxide_runtime`).
    pub engine_root: PathBuf,
}

/// Crea il progetto e restituisce il nome del crate.
pub fn instantiate(new: &NewGame) -> Result<String> {
    let runtime = new.engine_root.join("crates").join("oxide_runtime");
    if !runtime.join("Cargo.toml").is_file() {
        bail!("{} does not look like the OxideEngine root", new.engine_root.display());
    }
    if new.dir.exists() && std::fs::read_dir(&new.dir)?.next().is_some() {
        bail!("{} already exists and is not empty", new.dir.display());
    }
    let folder = new
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("folder without a name")?;
    let name = new.name.clone().unwrap_or_else(|| crate_name(folder));
    let title = new.title.clone().unwrap_or_else(|| folder.to_owned());
    let runtime = std::path::absolute(&runtime)?;
    // Barre normali: il percorso finisce in una stringa TOML.
    let runtime_path = runtime.to_string_lossy().replace('\\', "/");

    for (relative, content) in FILES {
        let path = new.dir.join(relative);
        std::fs::create_dir_all(path.parent().expect("ha un genitore"))?;
        let content = content
            .replace("{{name}}", &name)
            .replace("{{title}}", &title.replace('"', "\\\""))
            .replace("{{oxide_runtime_path}}", &runtime_path)
            .replace("{{bevy_version}}", BEVY_VERSION);
        std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    }
    for (relative, bytes) in BINARY_FILES {
        let path = new.dir.join(relative);
        std::fs::create_dir_all(path.parent().expect("ha un genitore"))?;
        std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    }
    // Lo stesso Cargo.lock dell'engine: stesse versioni delle dipendenze, e la
    // cache di build si può condividere.
    let lock = new.engine_root.join("Cargo.lock");
    if lock.is_file() {
        std::fs::copy(&lock, new.dir.join("Cargo.lock"))?;
    }
    Ok(name)
}

/// Un progetto Oxide completo: il gioco dal template più `<nome>.oxideprj` e
/// `Content/` nella stessa cartella. È quello che fanno `oxide new` e il
/// pulsante New del Project Browser dell'editor.
pub fn create_project(new: &NewGame) -> Result<oxide_project::Project> {
    instantiate(new)?;
    let name = new.title.clone().unwrap_or_else(|| {
        new.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Game".into())
    });
    oxide_project::Project::create(&new.dir, &name)
}

/// Un nome di cartella reso valido come nome di crate.
fn crate_name(folder: &str) -> String {
    let mut name: String = folder
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert_str(0, "game_");
    }
    name
}

/// La radice dell'engine dedotta dalla posizione di questo crate (vale quando
/// `oxide-dev` è compilato dal repository).
pub fn engine_root_from_build() -> Option<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bevy_version_matches_workspace() {
        let root = engine_root_from_build().unwrap();
        let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(
            manifest.contains(&format!("bevy = \"{BEVY_VERSION}\"")),
            "BEVY_VERSION non corrisponde a [workspace.dependencies]"
        );
    }

    #[test]
    fn crate_names() {
        assert_eq!(crate_name("My Game"), "my_game");
        assert_eq!(crate_name("3d-demo"), "game_3d_demo");
    }

    #[test]
    fn creates_a_project_with_its_game() {
        let dir = std::env::temp_dir().join(format!("oxide-template-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = create_project(&NewGame {
            dir: dir.join("Space Game"),
            name: None,
            title: None,
            engine_root: engine_root_from_build().unwrap(),
        })
        .unwrap();
        assert_eq!(project.name(), "Space Game");
        assert_eq!(project.game_dir().unwrap(), dir.join("Space Game"));
        assert!(project.content_dir().is_dir());
        let ignore = std::fs::read_to_string(dir.join("Space Game/.gitignore")).unwrap();
        assert!(ignore.contains("/.oxide/"), "{ignore}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn instantiates_template() {
        let dir = std::env::temp_dir().join(format!("oxide-template-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let name = instantiate(&NewGame {
            dir: dir.join("Demo Game"),
            name: None,
            title: None,
            engine_root: engine_root_from_build().unwrap(),
        })
        .unwrap();
        assert_eq!(name, "demo_game");
        let manifest = std::fs::read_to_string(dir.join("Demo Game/Cargo.toml")).unwrap();
        assert!(manifest.contains("name = \"demo_game\""));
        assert!(!manifest.contains("{{"));
        let main = std::fs::read_to_string(dir.join("Demo Game/src/main.rs")).unwrap();
        assert!(main.contains("OxidePlugins::new(\"Demo Game\")"));
        let hum = std::fs::read(dir.join("Demo Game/Content/audio/hum.wav")).unwrap();
        assert!(hum.starts_with(b"RIFF"));
        let mannequin = std::fs::read(dir.join("Demo Game/Content/characters/mannequin/Mannequin.glb")).unwrap();
        assert!(mannequin.starts_with(b"glTF"));
        assert!(std::fs::read_to_string(dir.join("Demo Game/Content/characters/mannequin/mannequin.oxanim")).unwrap().contains("Mannequin.glb#Walk_Loop"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
