//! The project file (`<Name>.oxideprj`) and the standard paths of a
//! project.
//!
//! The project file is TOML with its own extension:
//! Windows opens it with the editor and gives it its icon.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// The extension of the project file, without the dot.
pub const PROJECT_EXTENSION: &str = "oxideprj";

/// The project file of a folder: the first `*.oxideprj` by name.
pub fn project_file_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(PROJECT_EXTENSION)))
        .collect();
    found.sort();
    found.into_iter().next()
}

/// `path` is a project file (`.oxideprj`).
pub fn is_project_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(PROJECT_EXTENSION))
}

/// The project file name for a project called `name`: the name without the
/// characters Windows does not accept (`Gameplay Demo.oxideprj`).
pub fn project_file_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()).collect();
    let clean = clean.trim().trim_end_matches('.').trim();
    format!("{}.{PROJECT_EXTENSION}", if clean.is_empty() { "Project" } else { clean })
}
/// Console variables of the machine, relative to the project root.
pub const USER_CVARS_FILE: &str = "Saved/cvars.toml";
/// Folder of the local cache. It is regenerated from `Content`, so git must ignore it.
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
    /// Console variables of the project (`[cvars]`), see
    /// `docs/console-variables.md`. Keys with the dots in quotes
    /// (`"r.patina.radiance_cache" = false`) or nested tables (`[cvars.r.patina]`).
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub cvars: toml::Table,
    /// The same at each quality level (`[scalability.ultra]`), before `[cvars]` and before
    /// what the engine gives at that level.
    #[serde(default, skip_serializing_if = "crate::cvars::LevelTables::is_empty")]
    pub scalability: crate::cvars::LevelTables,
}

/// Where the game crate is. Without `dir`, a `Cargo.toml` is looked for in the
/// project root, then in `Source/*`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GameSection {
    /// Folder of the crate, relative to the project root or absolute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// The configuration the editor builds the game with (`debug`,
    /// `development`, `release`); without it, the one from the editor preferences.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<BuildConfiguration>,
    /// The level (`.scn.ron` in Content) the game starts with when it runs
    /// on its own, distributed or launched outside the editor. It always goes
    /// into the package, with what it uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_level: Option<String>,
    /// The game that runs on its own compiles its shaders before the start level is seen,
    /// behind a screen of the engine (`docs/shader-preparation.md`). Without it, that screen
    /// is up to the game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compile_shaders_first: Option<bool>,
}

impl GameSection {
    fn is_empty(&self) -> bool {
        self.dir.is_none() && self.profile.is_none() && self.start_level.is_none() && self.compile_shaders_first.is_none()
    }
}

/// How to build the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuildConfiguration {
    /// `dev` profile: our code at opt-level 1, quick to rebuild,
    /// with all the checks.
    Debug,
    /// `development` profile: optimised but with incremental builds.
    #[default]
    Development,
    /// `release` profile.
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

    /// The cargo profile (`dev`, `development`, `release`).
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
    /// Version of the project file format.
    #[serde(default = "default_format")]
    pub format: u32,
    /// The editor shows the `README.md` of the project when it opens. Projects
    /// made from a template have it on; missing means off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_readme_on_open: Option<bool>,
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
    /// Maximum side of the processed textures. The sources stay untouched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_texture_size: Option<u32>,
    /// The textures of the models and of the graph materials with the pixels of a square of
    /// this side, or more, are virtual by themselves (default 8192, 0 is never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub virtual_texture_size: Option<u32>,
    /// Point lights per glTF beyond which the import merges them into a
    /// grid (default 256).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_point_lights: Option<u32>,
    /// BCn compression quality: `ultrafast`, `veryfast`, `fast`,
    /// `basic` (default), `slow`, `veryslow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// Step of the Facet position grid, `2^-n` metres (default 14).
    /// A single grid per project avoids cracks between adjacent meshes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet_position_precision: Option<i32>,
}

/// The icon of a game that has not chosen its own: an `.ico` with every size.
pub const DEFAULT_GAME_ICON: &[u8] = include_bytes!("../assets/game.ico");

/// The packaged game: what it contains and what Windows says of its executable.
/// Its name is the one of the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackageSection {
    /// Root assets of the distributed game, as paths in `Content`. The
    /// package holds these roots and the closure of their dependencies.
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default = "default_output")]
    pub output: String,
    /// The icon: a PNG, an ICO or a JPEG, relative to the project folder.
    /// Without it, [`DEFAULT_GAME_ICON`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// `x.y.z`. Default: the version of the game's `Cargo.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Who makes the game (`CompanyName` in the file properties).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    /// Default: the name of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Default: `© <publisher>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    /// Name of the `.exe`, without extension. Default: the name of the project
    /// without spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executable: Option<String>,
    /// The cargo binary, when the game crate has more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Cargo features only the packaged game has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

fn default_output() -> String {
    "Build".into()
}

impl Default for PackageSection {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            output: default_output(),
            icon: None,
            version: None,
            publisher: None,
            description: None,
            copyright: None,
            executable: None,
            binary: None,
            features: Vec::new(),
        }
    }
}

/// An open project: the root folder plus the configuration read.
#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    /// The project file read (and rewritten by [`Project::save`]).
    pub file: PathBuf,
    pub config: ProjectConfig,
}

impl Project {
    /// Creates a new project in `root`. The folder may already exist (for
    /// example with content in it), but it must not already have a project
    /// file.
    pub fn create(root: &Path, name: &str) -> anyhow::Result<Self> {
        if project_file_in(root).is_some() {
            bail!("a project already exists in {}", root.display());
        }
        let file = root.join(project_file_name(name));
        std::fs::create_dir_all(root)?;
        let config = ProjectConfig {
            project: ProjectSection { name: name.to_owned(), format: default_format(), show_readme_on_open: None },
            content: ContentSection::default(),
            import: ImportSection::default(),
            package: PackageSection::default(),
            game: GameSection::default(),
            cvars: toml::Table::new(),
            scalability: Default::default(),
        };
        let project = Self { root: root.to_owned(), file, config };
        project.save()?;
        std::fs::create_dir_all(project.content_dir())?;
        // Added to those of the template, if it brings them.
        crate::git::write_files(root)?;
        Ok(project)
    }

    /// Opens the project that contains `path`, walking up the folders as
    /// cargo does. `path` may also be the project file itself.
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

    /// Opens the project of the folder `root`.
    pub fn open(root: &Path) -> anyhow::Result<Self> {
        let file = project_file_in(root).with_context(|| format!("{} has no .{PROJECT_EXTENSION} file", root.display()))?;
        Self::open_file(&file)
    }

    /// Opens the project from its file (`.oxideprj`).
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

    pub fn content_dir(&self) -> PathBuf {
        self.root.join(&self.config.content.dir)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join(CACHE_DIR)
    }

    /// Folder of the shaders that the game asked for (`docs/shader-preparation.md`).
    pub fn shaders_dir(&self) -> PathBuf {
        self.cache_dir().join("shaders")
    }

    pub fn database_path(&self) -> PathBuf {
        self.cache_dir().join("index.db")
    }

    /// Folder of the processed assets: blobs addressed by content plus `manifest.json`.
    pub fn imported_dir(&self) -> PathBuf {
        self.cache_dir().join("imported")
    }

    /// The logs of the last editor sessions. Not a cache: nothing makes them again.
    pub fn logs_dir(&self) -> PathBuf {
        self.cache_dir().join("logs")
    }

    pub fn output_dir(&self) -> PathBuf {
        self.root.join(&self.config.package.output)
    }

    /// The picture of the game's icon, if the project has its own.
    pub fn icon_file(&self) -> Option<PathBuf> {
        self.config.package.icon.as_ref().map(|icon| self.root.join(icon))
    }

    /// The profiler captures (`Saved/Profiling`).
    pub fn profiling_dir(&self) -> PathBuf {
        self.root.join("Saved").join("Profiling")
    }

    /// The console variables of this machine (`Saved/cvars.toml`): not
    /// versioned, the project's `.gitignore` excludes them.
    pub fn user_cvars_file(&self) -> PathBuf {
        self.root.join(USER_CVARS_FILE)
    }

    /// Folder of the editor thumbnails (cache).
    pub fn thumbnails_dir(&self) -> PathBuf {
        self.cache_dir().join("thumbnails")
    }

    /// The displayed name: the one in the project file.
    pub fn name(&self) -> &str {
        &self.config.project.name
    }

    /// The folder of the game crate: `[game] dir`, otherwise the root if it
    /// has a `Cargo.toml`, otherwise the only crate in `Source/`.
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
    fn a_project_has_its_values_for_each_quality_level() {
        let text = "[project]\nname = \"X\"\n[cvars]\n\"r.a\" = 1\n[scalability.low]\n\"r.a\" = 4\n[scalability.ultra.r]\na = 0.5\n";
        let config: ProjectConfig = toml::from_str(text).unwrap();
        let levels = config.scalability.flatten();
        let of = |value: &str| vec![("r.a".to_owned(), value.to_owned())];
        assert_eq!(levels, [of("4"), vec![], vec![], of("0.5")]);
        // Written and read again; a project that says nothing has no such section.
        let written = toml::to_string_pretty(&config).unwrap();
        assert_eq!(toml::from_str::<ProjectConfig>(&written).unwrap(), config);
        let config: ProjectConfig = toml::from_str("[project]\nname = \"X\"\n").unwrap();
        assert!(!toml::to_string_pretty(&config).unwrap().contains("scalability"));
    }

    #[test]
    fn game_profile_is_read_from_the_project_file() {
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
    fn project_files_are_named_after_the_project() {
        assert_eq!(project_file_name("Gameplay Demo"), "Gameplay Demo.oxideprj");
        assert_eq!(project_file_name("A/B: c?"), "AB c.oxideprj");
        assert_eq!(project_file_name("  "), "Project.oxideprj");
        let root = std::env::temp_dir().join(format!("oxide_project_file_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let created = Project::create(&root, "Demo").unwrap();
        assert_eq!(created.file, root.join("Demo.oxideprj"));
        assert!(Project::create(&root, "Other").is_err(), "one project per folder");
        // It opens from the folder, from a subfolder and from the file.
        std::fs::create_dir_all(root.join("Content/sub")).unwrap();
        assert_eq!(Project::discover(&root.join("Content/sub")).unwrap().name(), "Demo");
        assert_eq!(Project::discover(&root.join("Demo.oxideprj")).unwrap().root, root);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn create_keeps_an_existing_gitignore_and_finds_the_game() {
        let root = std::env::temp_dir().join(format!("oxide_project_gitignore_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
        let mut project = Project::create(&root, "Test").unwrap();
        let ignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert_eq!(ignore, "/target\n/.oxide/\n/Build/\n/Saved\n*.pdb\n");
        assert!(project.game_dir().is_err());
        std::fs::write(root.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(project.game_dir().unwrap(), root);
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("other/Cargo.toml"), "[package]").unwrap();
        project.config.game.dir = Some("other".into());
        project.save().unwrap();
        let project = Project::open(&root).unwrap();
        assert_eq!(project.game_dir().unwrap(), root.join("other"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
