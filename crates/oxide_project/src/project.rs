//! `oxide.toml` e i percorsi standard di un progetto.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

pub const PROJECT_FILE: &str = "oxide.toml";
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
    pub config: ProjectConfig,
}

impl Project {
    /// Crea un progetto nuovo in `root`. La cartella può già esistere (per
    /// esempio con dei contenuti dentro), ma non deve avere un `oxide.toml`.
    pub fn create(root: &Path, name: &str) -> anyhow::Result<Self> {
        let file = root.join(PROJECT_FILE);
        if file.exists() {
            bail!("esiste già un progetto in {}", root.display());
        }
        std::fs::create_dir_all(root)?;
        let config = ProjectConfig {
            project: ProjectSection { name: name.to_owned(), format: default_format() },
            content: ContentSection::default(),
            import: ImportSection::default(),
            package: PackageSection::default(),
        };
        let project = Self { root: root.to_owned(), config };
        project.save()?;
        std::fs::create_dir_all(project.content_dir())?;
        std::fs::write(root.join(".gitignore"), format!("/{CACHE_DIR}/\n/Build/\n"))?;
        Ok(project)
    }

    /// Apre il progetto che contiene `path`, risalendo le cartelle come fa cargo.
    pub fn discover(path: &Path) -> anyhow::Result<Self> {
        let start = std::path::absolute(path)?;
        for dir in start.ancestors() {
            if dir.join(PROJECT_FILE).is_file() {
                return Self::open(dir);
            }
        }
        bail!("nessun {PROJECT_FILE} in {} o nelle cartelle superiori", start.display())
    }

    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let file = root.join(PROJECT_FILE);
        let text =
            std::fs::read_to_string(&file).with_context(|| format!("lettura di {}", file.display()))?;
        let config: ProjectConfig =
            toml::from_str(&text).with_context(|| format!("{} non valido", file.display()))?;
        Ok(Self { root: root.to_owned(), config })
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::write(self.root.join(PROJECT_FILE), toml::to_string_pretty(&self.config)?)?;
        Ok(())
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
}
