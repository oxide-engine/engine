//! Il file di progetto (`<Nome>.oxideprj`) e i percorsi standard di un
//! progetto.
//!
//! Il file di progetto è TOML, come il vecchio `oxide.toml`, ma ha la sua
//! estensione come il `.uproject` di Unreal: Windows lo apre con l'editor e
//! gli dà la sua icona. I progetti con ancora `oxide.toml` si aprono lo
//! stesso; [`Project::migrate`] lo rinomina.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// L'estensione del file di progetto, senza punto.
pub const PROJECT_EXTENSION: &str = "oxideprj";
/// Il file di progetto di prima di `.oxideprj`: si legge ancora.
pub const LEGACY_PROJECT_FILE: &str = "oxide.toml";

/// Il file di progetto di una cartella: il primo `*.oxideprj` (in ordine di
/// nome), altrimenti un `oxide.toml`.
pub fn project_file_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(PROJECT_EXTENSION)))
        .collect();
    found.sort();
    found.into_iter().next().or_else(|| Some(dir.join(LEGACY_PROJECT_FILE)).filter(|file| file.is_file()))
}

/// `path` è un file di progetto (`.oxideprj` o il vecchio `oxide.toml`).
pub fn is_project_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(PROJECT_EXTENSION))
        || path.file_name().is_some_and(|name| name == LEGACY_PROJECT_FILE)
}

/// Il nome del file di progetto per un progetto chiamato `name`: il nome
/// senza i caratteri che Windows non accetta (`Gameplay Demo.oxideprj`).
pub fn project_file_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()).collect();
    let clean = clean.trim().trim_end_matches('.').trim();
    format!("{}.{PROJECT_EXTENSION}", if clean.is_empty() { "Project" } else { clean })
}
/// Console variables della macchina, relative alla radice del progetto.
pub const USER_CVARS_FILE: &str = "Saved/cvars.toml";
/// Cartella della cache locale. Si rigenera da `Content`, quindi va ignorata da git.
pub const CACHE_DIR: &str = ".oxide";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub project: ProjectSection,
    #[serde(default)]
    pub content: ContentSection,
    #[serde(default)]
    pub import: ImportSection,
    #[serde(default)]
    pub package: PackageSection,
    #[serde(default, skip_serializing_if = "GameSection::is_empty")]
    pub game: GameSection,
    /// Console variables del progetto (`[cvars]`), vedi
    /// `docs/console-variables.md`. Chiavi con i punti fra virgolette
    /// (`"r.patina.radiance_cache" = false`) o tabelle annidate (`[cvars.r.patina]`).
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub cvars: toml::Table,
}

/// Dove sta il crate del gioco. Senza `dir` si cerca un `Cargo.toml` nella
/// radice del progetto, poi in `Source/*`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GameSection {
    /// Cartella del crate, relativa alla radice del progetto o assoluta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// La configurazione con cui l'editor compila il gioco (`debug`,
    /// `development`, `release`); senza, quella delle preferenze dell'editor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<BuildConfiguration>,
    /// Il livello (`.scn.ron` nel Content) con cui parte il gioco quando gira
    /// da solo, distribuito o lanciato fuori dall'editor. Entra sempre nel
    /// pacchetto, con ciò che usa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_level: Option<String>,
}

impl GameSection {
    fn is_empty(&self) -> bool {
        self.dir.is_none() && self.profile.is_none() && self.start_level.is_none()
    }
}

/// Come compilare il gioco, con i nomi delle configurazioni di Unreal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildConfiguration {
    /// Profilo `dev`: il nostro codice a opt-level 1, veloce da ricompilare,
    /// con tutte le verifiche.
    Debug,
    /// Profilo `development`: ottimizzato ma con build incrementale.
    #[default]
    Development,
    /// Profilo `release`.
    Release,
}

impl BuildConfiguration {
    pub const ALL: [BuildConfiguration; 3] = [Self::Debug, Self::Development, Self::Release];

    pub fn key(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Development => "development",
            Self::Release => "release",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Debug => "Debug",
            Self::Development => "Development",
            Self::Release => "Release",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|config| config.key().eq_ignore_ascii_case(key))
    }

    /// Il profilo cargo (`dev`, `development`, `release`).
    pub fn cargo_profile(self) -> &'static str {
        match self {
            Self::Debug => "dev",
            Self::Development => "development",
            Self::Release => "release",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectSection {
    pub name: String,
    /// Versione del formato di `oxide.toml`.
    #[serde(default = "default_format")]
    pub format: u32,
}

fn default_format() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContentSection {
    pub dir: String,
}

impl Default for ContentSection {
    fn default() -> Self {
        Self { dir: "Content".into() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ImportSection {
    /// Lato massimo delle texture processate. Le sorgenti restano intatte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_texture_size: Option<u32>,
    /// Luci puntiformi per glTF oltre le quali l'import le accorpa in una
    /// griglia (default 256).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_point_lights: Option<u32>,
    /// Qualità della compressione BCn: `ultrafast`, `veryfast`, `fast`,
    /// `basic` (default), `slow`, `veryslow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Passo della griglia delle posizioni di Facet, `2^-n` metri (default 14).
    /// Una griglia unica per progetto evita crepe fra mesh adiacenti.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet_position_precision: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackageSection {
    /// Asset radice del gioco distribuito, come percorsi in `Content`. Il
    /// pacchetto contiene queste radici e la chiusura delle loro dipendenze.
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default = "default_output")]
    pub output: String,
}

fn default_output() -> String {
    "Build".into()
}

impl Default for PackageSection {
    fn default() -> Self {
        Self { roots: Vec::new(), output: default_output() }
    }
}

/// Un progetto aperto: la cartella radice più la configurazione letta.
#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    /// Il file di progetto letto (e riscritto da [`Project::save`]).
    pub file: PathBuf,
    pub config: ProjectConfig,
}

impl Project {
    /// Crea un progetto nuovo in `root`. La cartella può già esistere (per
    /// esempio con dei contenuti dentro), ma non deve avere già un file di
    /// progetto.
    pub fn create(root: &Path, name: &str) -> anyhow::Result<Self> {
        if project_file_in(root).is_some() {
            bail!("a project already exists in {}", root.display());
        }
        let file = root.join(project_file_name(name));
        std::fs::create_dir_all(root)?;
        let config = ProjectConfig {
            project: ProjectSection { name: name.to_owned(), format: default_format() },
            content: ContentSection::default(),
            import: ImportSection::default(),
            package: PackageSection::default(),
            game: GameSection::default(),
            cvars: toml::Table::new(),
        };
        let project = Self { root: root.to_owned(), file, config };
        project.save()?;
        std::fs::create_dir_all(project.content_dir())?;
        // In coda a un `.gitignore` già presente (per esempio quello del template).
        let ignore = root.join(".gitignore");
        let mut text = std::fs::read_to_string(&ignore).unwrap_or_default();
        for line in [format!("/{CACHE_DIR}/"), "/Build/".to_owned(), format!("/{USER_CVARS_FILE}")] {
            if !text.lines().any(|existing| existing.trim() == line) {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&line);
                text.push('\n');
            }
        }
        std::fs::write(&ignore, text)?;
        Ok(project)
    }

    /// Apre il progetto che contiene `path`, risalendo le cartelle come fa
    /// cargo. `path` può essere anche il file di progetto stesso.
    pub fn discover(path: &Path) -> anyhow::Result<Self> {
        let start = std::path::absolute(path)?;
        if start.is_file() && is_project_file(&start) {
            return Self::open_file(&start);
        }
        for dir in start.ancestors() {
            if let Some(file) = project_file_in(dir) {
                return Self::open_file(&file);
            }
        }
        bail!("{} is not an Oxide project (there is no .{PROJECT_EXTENSION} file in it or in the folders above)", start.display())
    }

    /// Apre il progetto della cartella `root`.
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let file = project_file_in(root).with_context(|| format!("{} has no .{PROJECT_EXTENSION} file", root.display()))?;
        Self::open_file(&file)
    }

    /// Apre il progetto dal suo file (`.oxideprj` o `oxide.toml`).
    pub fn open_file(file: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let config: ProjectConfig = toml::from_str(&text).with_context(|| format!("invalid {}", file.display()))?;
        let root = file.parent().context("the project file has no folder")?.to_owned();
        Ok(Self { root, file: file.to_owned(), config })
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::write(&self.file, toml::to_string_pretty(&self.config)?)?;
        Ok(())
    }

    /// Un progetto con il vecchio `oxide.toml` passa a `<Nome>.oxideprj`
    /// (stesso contenuto). Restituisce il file nuovo se l'ha rinominato.
    pub fn migrate(&mut self) -> anyhow::Result<Option<PathBuf>> {
        if self.file.file_name().is_none_or(|name| name != LEGACY_PROJECT_FILE) {
            return Ok(None);
        }
        let target = self.root.join(project_file_name(self.name()));
        if target.exists() {
            return Ok(None);
        }
        std::fs::rename(&self.file, &target).with_context(|| format!("renaming {} to {}", self.file.display(), target.display()))?;
        self.file = target.clone();
        Ok(Some(target))
    }

    pub fn content_dir(&self) -> PathBuf {
        self.root.join(&self.config.content.dir)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(CACHE_DIR)
    }

    pub fn database_path(&self) -> PathBuf {
        self.cache_dir().join("assets.json")
    }

    /// Cartella dei processati: blob indirizzati per contenuto più `manifest.json`.
    pub fn imported_dir(&self) -> PathBuf {
        self.cache_dir().join("imported")
    }

    pub fn output_dir(&self) -> PathBuf {
        self.root.join(&self.config.package.output)
    }

    /// Le catture del profiler (`Saved/Profiling`, come in Unreal).
    pub fn profiling_dir(&self) -> PathBuf {
        self.root.join("Saved").join("Profiling")
    }

    /// Le console variables di questa macchina (`Saved/cvars.toml`): non si
    /// versionano, il `.gitignore` del progetto le esclude.
    pub fn user_cvars_file(&self) -> PathBuf {
        self.root.join(USER_CVARS_FILE)
    }

    /// Cartella delle miniature dell'editor (cache).
    pub fn thumbnails_dir(&self) -> PathBuf {
        self.cache_dir().join("thumbnails")
    }

    /// Il nome mostrato: quello del file di progetto.
    pub fn name(&self) -> &str {
        &self.config.project.name
    }

    /// La cartella del crate del gioco: `[game] dir`, altrimenti la radice se
    /// ha un `Cargo.toml`, altrimenti l'unico crate in `Source/`.
    pub fn game_dir(&self) -> anyhow::Result<PathBuf> {
        if let Some(dir) = &self.config.game.dir {
            let dir = self.root.join(dir);
            if !dir.join("Cargo.toml").is_file() {
                bail!("[game] dir = {:?}: {} has no Cargo.toml", self.config.game.dir.as_deref().unwrap_or(""), dir.display());
            }
            return Ok(dir);
        }
        if self.root.join("Cargo.toml").is_file() {
            return Ok(self.root.clone());
        }
        let source = self.root.join("Source");
        let mut found: Vec<PathBuf> = std::fs::read_dir(&source)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|dir| dir.join("Cargo.toml").is_file())
            .collect();
        match found.len() {
            1 => Ok(found.pop().unwrap()),
            0 => bail!(
                "no game crate for {}: it needs a Cargo.toml in the project folder, in Source/<game>, or [game] dir in the project file",
                self.root.display()
            ),
            _ => bail!("several crates in {}: choose one with [game] dir in the project file", source.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_profile_is_read_from_oxide_toml() {
        let config: ProjectConfig = toml::from_str("[project]
name = \"X\"
[game]
profile = \"release\"
").unwrap();
        assert_eq!(config.game.profile, Some(BuildConfiguration::Release));
        let config: ProjectConfig = toml::from_str("[project]
name = \"X\"
").unwrap();
        assert_eq!(config.game.profile, None);
        assert_eq!(BuildConfiguration::parse("Development"), Some(BuildConfiguration::Development));
        assert_eq!(BuildConfiguration::Development.cargo_profile(), "development");
    }

    #[test]
    fn project_files_are_named_after_the_project_and_old_ones_migrate() {
        assert_eq!(project_file_name("Gameplay Demo"), "Gameplay Demo.oxideprj");
        assert_eq!(project_file_name("A/B: c?"), "AB c.oxideprj");
        assert_eq!(project_file_name("  "), "Project.oxideprj");
        let root = std::env::temp_dir().join(format!("oxide_project_file_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let created = Project::create(&root, "Demo").unwrap();
        assert_eq!(created.file, root.join("Demo.oxideprj"));
        assert!(Project::create(&root, "Altro").is_err(), "un progetto per cartella");
        // Si apre dalla cartella, da una sottocartella e dal file.
        std::fs::create_dir_all(root.join("Content/sub")).unwrap();
        assert_eq!(Project::discover(&root.join("Content/sub")).unwrap().name(), "Demo");
        assert_eq!(Project::discover(&root.join("Demo.oxideprj")).unwrap().root, root);
        // Un progetto vecchio si apre e si rinomina.
        std::fs::remove_file(root.join("Demo.oxideprj")).unwrap();
        std::fs::write(root.join("oxide.toml"), "[project]\nname = \"Vecchio\"\n").unwrap();
        let mut old = Project::open(&root).unwrap();
        assert_eq!(old.name(), "Vecchio");
        assert_eq!(old.migrate().unwrap(), Some(root.join("Vecchio.oxideprj")));
        assert!(!root.join("oxide.toml").exists());
        assert_eq!(Project::open(&root).unwrap().file, root.join("Vecchio.oxideprj"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn create_keeps_an_existing_gitignore_and_finds_the_game() {
        let root = std::env::temp_dir().join(format!("oxide_project_gitignore_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
        let mut project = Project::create(&root, "Prova").unwrap();
        let ignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert_eq!(ignore, "/target\n/.oxide/\n/Build/\n/Saved/cvars.toml\n");
        assert!(project.game_dir().is_err());
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(project.game_dir().unwrap(), root);
        std::fs::create_dir_all(root.join("altro")).unwrap();
        std::fs::write(root.join("altro/Cargo.toml"), "[package]").unwrap();
        project.config.game.dir = Some("altro".into());
        project.save().unwrap();
        let project = Project::open(&root).unwrap();
        assert_eq!(project.game_dir().unwrap(), root.join("altro"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
