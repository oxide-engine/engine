//! What a packaged game is called and looks like.
//!
//! It comes from the project file (`.oxideprj`): the name of the project and its
//! `[package]` section, see [`oxide_project::project::PackageSection`]. What is missing
//! comes from the game's `Cargo.toml`; so does everything for a game without a project.

use std::path::PathBuf;

use oxide_project::Project;

/// The final metadata, with defaults already resolved: what ends up in the
/// executable and in file names.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ProductInfo {
    pub name: String,
    pub executable: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub copyright: String,
    /// The picture of the project; `None` for the engine's icon.
    pub icon: Option<PathBuf>,
}

impl ProductInfo {
    pub fn resolve(project: Option<&Project>, cargo_name: &str, cargo_version: &str) -> Self {
        let package = project.map(|project| project.config.package.clone()).unwrap_or_default();
        let name = project.map_or(cargo_name, |project| project.name()).to_owned();
        let publisher = package.publisher.unwrap_or_default();
        Self {
            executable: package.executable.as_deref().map(executable_name).unwrap_or_else(|| executable_name(&name)),
            version: package.version.unwrap_or_else(|| cargo_version.to_owned()),
            description: package.description.unwrap_or_else(|| name.clone()),
            copyright: package.copyright.unwrap_or_else(|| if publisher.is_empty() { String::new() } else { format!("© {publisher}") }),
            icon: project.and_then(Project::icon_file),
            name,
            publisher,
        }
    }

    /// The four numeric parts of `VERSIONINFO`. The semver pre-release
    /// (`-beta.1`) has no place there and stays only in the strings.
    pub fn version_parts(&self) -> [u16; 4] {
        let core = self.version.split(['-', '+']).next().unwrap_or("");
        let mut parts = [0u16; 4];
        for (slot, piece) in parts.iter_mut().zip(core.split('.')) {
            *slot = piece.parse().unwrap_or(0);
        }
        parts
    }

    /// Name of the folder and of the zip: `Gameplay Demo` 0.1.0 → `GameplayDemo-0.1.0-server-linux64`.
    pub fn bundle_of(&self, kind: super::Kind) -> String {
        format!("{}-{}-{}", executable_name(&self.name), self.version, kind.suffix())
    }

    /// That of the game: `GameplayDemo-0.1.0-win64`.
    pub fn bundle_name(&self) -> String {
        self.bundle_of(super::Kind::Game)
    }
}

/// A safe file name: letters, digits, `-` and `_`.
pub fn executable_name(name: &str) -> String {
    let out: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    if out.is_empty() { "game".to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(text: &str) -> Project {
        Project { root: "p".into(), file: "p/P.oxideprj".into(), config: toml::from_str(text).unwrap() }
    }

    #[test]
    fn without_a_project_everything_comes_from_cargo() {
        let info = ProductInfo::resolve(None, "sandbox", "0.1.0");
        assert_eq!(info.name, "sandbox");
        assert_eq!(info.executable, "sandbox");
        assert_eq!(info.bundle_name(), "sandbox-0.1.0-win64");
        assert_eq!(info.version_parts(), [0, 1, 0, 0]);
        assert!(info.icon.is_none());
    }

    #[test]
    fn the_project_file_names_the_game() {
        let info = ProductInfo::resolve(
            Some(&project(
                "[project]\nname = \"My Game\"\n[package]\nversion = \"1.2.3-beta.1\"\npublisher = \"Oxide\"\nicon = \"icon.png\"\n",
            )),
            "my_game",
            "0.1.0",
        );
        assert_eq!(info.name, "My Game");
        assert_eq!(info.executable, "MyGame");
        assert_eq!(info.bundle_name(), "MyGame-1.2.3-beta.1-win64");
        assert_eq!(info.version_parts(), [1, 2, 3, 0]);
        assert_eq!(info.copyright, "© Oxide");
        assert_eq!(info.icon.unwrap(), std::path::Path::new("p").join("icon.png"));
        let plain = ProductInfo::resolve(Some(&project("[project]\nname = \"My Game\"\n")), "my_game", "0.4.0");
        assert_eq!((plain.name.as_str(), plain.version.as_str(), plain.icon), ("My Game", "0.4.0", None));
    }
}
