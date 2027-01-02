//! Project templates: new games are copied from a folder in `templates/`.
//!
//! Each template is a folder `templates/<id>/` with a `template.toml`
//! ([`TemplateInfo`]), a preview image and the files of the game: `Cargo.toml`,
//! `src/`, `Content/` with its levels. Templates are read from disk when a
//! project is created, so adding a template means adding a folder; nothing is
//! compiled into the binaries.
//!
//! Every text file of a template can use placeholders, replaced at creation:
//! `{{name}}` (crate name), `{{title}}` (project name), `{{oxide_runtime_path}}`,
//! `{{engine_path}}` and `{{bevy_version}}`.
//!
//! Where the engine and its templates are is decided at run time
//! ([`engine_root`]): `OXIDE_ENGINE_ROOT`, then the `Engine` folder of an
//! installation (`<exe folder>\..\Engine`), then the repository the binary was
//! built from.

use anyhow::{Context as _, Result, bail};
use oxide_project::AssetRegistry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The Bevy version of the engine. A game must use the same one, otherwise it
/// builds a second, incompatible copy (a test checks it).
pub const BEVY_VERSION: &str = "=0.20.1";

/// Environment variable with the engine root (the folder with `crates/` and
/// `templates/`). It wins over the installation and the build-time folder.
pub const ENV_ENGINE_ROOT: &str = "OXIDE_ENGINE_ROOT";

/// The description of a template in its folder.
pub const TEMPLATE_FILE: &str = "template.toml";

/// Folder names never copied from a template into a project: build output and
/// per-machine state left there while working on the template.
const SKIPPED_DIRS: &[&str] = &["target", ".oxide", "Saved", "Build"];

/// A project template, from `templates/<id>/template.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateInfo {
    /// Identifier used by `--template` and the control API; the folder name.
    pub id: String,
    /// Name shown in the Project Browser.
    pub name: String,
    /// One or two sentences on what the project starts with.
    pub description: String,
    /// Position in lists, lowest first.
    #[serde(default)]
    pub order: i32,
    /// The template chosen when none is asked for. Exactly one has it.
    #[serde(default)]
    pub default: bool,
    /// Preview image, relative to the template folder (not copied).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// The level the game opens with (`[game] start_level` of the project),
    /// a path in `Content/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_level: Option<String>,
    /// The console variables the project starts with (`[cvars]` of the project).
    #[serde(default, skip_serializing_if = "toml::Table::is_empty")]
    pub cvars: toml::Table,
    /// The same at each quality level (`[scalability.*]` of the project).
    #[serde(default, skip_serializing_if = "oxide_project::cvars::LevelTables::is_empty")]
    pub scalability: oxide_project::cvars::LevelTables,
    /// Files of other templates that are part of this one too: what two templates have in
    /// common is on disk once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<Shares>,
    /// A project that exists already can have the level of this template too ([`add_level`]):
    /// what *New Level* calls it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<LevelPreset>,
    /// The template folder (filled in when it is read).
    #[serde(skip_deserializing)]
    pub dir: PathBuf,
}

/// Folders and files of another template (`[[shares]]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shares {
    /// Its id.
    pub template: String,
    /// Relative to its folder: `Content/foliage`.
    pub paths: Vec<String>,
}

/// How a template's level is offered to a project that exists already (`[level]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LevelPreset {
    pub name: String,
    pub description: String,
}

impl TemplateInfo {
    /// Reads `template.toml` from a template folder.
    pub fn read(dir: &Path) -> Result<Self> {
        let file = dir.join(TEMPLATE_FILE);
        let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let mut info: Self = toml::from_str(&text).with_context(|| format!("invalid {}", file.display()))?;
        let folder = dir.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if info.id != folder {
            bail!("{}: the id `{}` must be the folder name `{folder}`", file.display(), info.id);
        }
        info.dir = dir.to_owned();
        Ok(info)
    }

    /// The preview image, if the template has one on disk.
    pub fn preview_path(&self) -> Option<PathBuf> {
        self.preview.as_ref().map(|preview| self.dir.join(preview)).filter(|path| path.is_file())
    }
}

/// The templates in a folder (one sub-folder with a `template.toml` each),
/// sorted by `order`, then by name. Folders without `template.toml` are not
/// templates and are skipped.
pub fn list_templates(templates_dir: &Path) -> Result<Vec<TemplateInfo>> {
    let entries = std::fs::read_dir(templates_dir).with_context(|| format!("reading {}", templates_dir.display()))?;
    let mut templates = Vec::new();
    for entry in entries {
        let dir = entry?.path();
        if dir.join(TEMPLATE_FILE).is_file() {
            templates.push(TemplateInfo::read(&dir)?);
        }
    }
    templates.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    Ok(templates)
}

/// The templates of the engine in `engine_root`.
pub fn engine_templates(engine_root: &Path) -> Result<Vec<TemplateInfo>> {
    list_templates(&templates_dir(engine_root))
}

/// The templates folder of an engine.
pub fn templates_dir(engine_root: &Path) -> PathBuf {
    engine_root.join("templates")
}

/// The template with `id`, or the default one (`default = true`, else the
/// first) when `id` is `None`.
pub fn find_template<'a>(templates: &'a [TemplateInfo], id: Option<&str>) -> Result<&'a TemplateInfo> {
    match id {
        Some(id) => templates.iter().find(|template| template.id == id).with_context(|| {
            let ids: Vec<&str> = templates.iter().map(|template| template.id.as_str()).collect();
            format!("there is no template `{id}` (templates: {})", ids.join(", "))
        }),
        None => templates
            .iter()
            .find(|template| template.default)
            .or_else(|| templates.first())
            .context("there are no project templates"),
    }
}

#[derive(Debug, Clone)]
pub struct NewGame {
    /// Folder to create.
    pub dir: PathBuf,
    /// Crate name; the folder name by default.
    pub name: Option<String>,
    /// Window title and project name; the folder name by default.
    pub title: Option<String>,
    /// Root of the engine (with `crates/oxide_runtime` and `templates/`).
    pub engine_root: PathBuf,
    /// Template id; the default template when `None`.
    pub template: Option<String>,
}

/// Creates the game from its template and returns the crate name and the
/// template used.
pub fn instantiate(new: &NewGame) -> Result<(String, TemplateInfo)> {
    let runtime = new.engine_root.join("crates").join("oxide_runtime");
    if !runtime.join("Cargo.toml").is_file() {
        bail!("{} does not look like the OxideEngine root", new.engine_root.display());
    }
    let templates = engine_templates(&new.engine_root)?;
    let template = find_template(&templates, new.template.as_deref())?.clone();
    if new.dir.exists() && std::fs::read_dir(&new.dir)?.next().is_some() {
        bail!("{} already exists and is not empty", new.dir.display());
    }
    let folder = new.dir.file_name().and_then(|n| n.to_str()).context("folder without a name")?;
    let name = new.name.clone().unwrap_or_else(|| crate_name(folder));
    let title = new.title.clone().unwrap_or_else(|| folder.to_owned());
    let runtime = std::path::absolute(&runtime)?;
    // Forward slashes: the path ends up in a TOML string.
    let runtime_path = runtime.to_string_lossy().replace('\\', "/");
    let engine_path = std::path::absolute(&new.engine_root)?.to_string_lossy().replace('\\', "/");
    let placeholders = [
        ("{{name}}", name.clone()),
        ("{{title}}", title.replace('"', "\\\"")),
        ("{{oxide_runtime_path}}", runtime_path),
        ("{{engine_path}}", engine_path.trim_end_matches('/').to_owned()),
        ("{{bevy_version}}", BEVY_VERSION.to_owned()),
    ];

    for (from, relative) in all_files(&template, &templates)? {
        let to = new.dir.join(&relative);
        std::fs::create_dir_all(to.parent().expect("has a parent"))?;
        let bytes = std::fs::read(&from).with_context(|| format!("reading {}", from.display()))?;
        // Placeholders only in text files; everything else is copied as is.
        let bytes = match String::from_utf8(bytes) {
            Ok(text) if text.contains("{{") => {
                placeholders.iter().fold(text, |text, (key, value)| text.replace(key, value)).into_bytes()
            }
            Ok(text) => text.into_bytes(),
            Err(binary) => binary.into_bytes(),
        };
        std::fs::write(&to, bytes).with_context(|| format!("writing {}", to.display()))?;
    }
    if !template.shares.is_empty() {
        settings(&template, &templates)?.save(&new.dir.join("Content"))?;
    }
    // The engine's own Cargo.lock: same dependency versions, and the build
    // cache can be shared.
    let lock = new.engine_root.join("Cargo.lock");
    if lock.is_file() {
        std::fs::copy(&lock, new.dir.join("Cargo.lock"))?;
    }
    Ok((name, template))
}

/// Everything a template copies into a project: from where, and where to in the project. The
/// template's own files win over those it shares with another.
fn all_files(template: &TemplateInfo, templates: &[TemplateInfo]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut files: std::collections::BTreeMap<PathBuf, PathBuf> =
        template_files(template)?.into_iter().map(|relative| (relative.clone(), template.dir.join(relative))).collect();
    for shares in &template.shares {
        let other = find_template(templates, Some(&shares.template)).with_context(|| format!("shared by `{}`", template.id))?;
        let theirs = template_files(other)?;
        for path in &shares.paths {
            let mut found = theirs.iter().filter(|relative| relative.starts_with(path)).peekable();
            if found.peek().is_none() {
                bail!("the template `{}` shares {path} of `{}`, which has no such file", template.id, other.id);
            }
            for relative in found {
                files.entry(relative.clone()).or_insert_with(|| other.dir.join(relative));
            }
        }
    }
    Ok(files.into_iter().map(|(relative, from)| (from, relative)).collect())
}

/// The import settings of everything a template copies: what its own registry says and, for
/// the files it shares with another, what the registry of the other says.
fn settings(template: &TemplateInfo, templates: &[TemplateInfo]) -> Result<AssetRegistry> {
    let mut registry = AssetRegistry::load(&template.dir.join("Content"))?;
    for shares in &template.shares {
        let theirs = AssetRegistry::load(&find_template(templates, Some(&shares.template))?.dir.join("Content"))?;
        for (path, meta) in &theirs.assets {
            if shares.paths.iter().any(|shared| Path::new("Content").join(path).starts_with(shared)) {
                registry.adopt(path, meta);
            }
        }
    }
    Ok(registry)
}

/// The templates whose level can be added to a project, as *New Level* shows them.
pub fn level_presets(templates: &[TemplateInfo]) -> impl Iterator<Item = (&TemplateInfo, &LevelPreset)> {
    templates.iter().filter(|template| template.start_level.is_some()).filter_map(|template| Some((template, template.level.as_ref()?)))
}

/// Puts the level of a template in a project that exists already, with what it is made of.
/// Returns its path in the Content.
///
/// The level and its terrains are this project's own, under names nobody has. Models, textures
/// and materials that are there already stay as they are: a second level of the same kind
/// costs its level and its terrain.
pub fn add_level(engine_root: &Path, id: &str, project: &oxide_project::Project) -> Result<String> {
    let templates = engine_templates(engine_root)?;
    let template = find_template(&templates, Some(id))?;
    let (Some(level), Some(preset)) = (&template.start_level, &template.level) else {
        bail!("the template `{id}` has no level for other projects");
    };
    let content = project.content_dir();
    let mut own = vec![(level.clone(), free_name(&content, "levels", &crate_name(&preset.name), ".scn.ron"))];
    let tiles = |level: &str| format!("{}.tiles/", level.trim_end_matches(".scn.ron"));
    let (old_tiles, new_tiles) = (tiles(level), tiles(&own[0].1));

    let mut files = Vec::new();
    for (from, relative) in all_files(template, &templates)? {
        let Ok(path) = relative.strip_prefix("Content") else { continue };
        let path = path.to_string_lossy().replace('\\', "/");
        if path.starts_with('.') {
            continue;
        }
        if let Some(stem) = path.strip_prefix("terrains/").and_then(|path| path.strip_suffix(".oxterrain")) {
            own.push((path.clone(), free_name(&content, "terrains", stem, ".oxterrain")));
        }
        files.push((from, path));
    }
    // A terrain is two files with the same name.
    let terrains: Vec<(String, String)> = own.iter().skip(1).map(|(old, new)| (old.trim_end_matches(".oxterrain").to_owned(), new.trim_end_matches(".oxterrain").to_owned())).collect();
    let place = |path: &str| -> Option<String> {
        if let Some((_, new)) = own.iter().find(|(old, _)| old == path) {
            return Some(new.clone());
        }
        if let Some(rest) = path.strip_prefix(&old_tiles) {
            return Some(format!("{new_tiles}{rest}"));
        }
        terrains.iter().find_map(|(old, new)| path.strip_prefix(old.as_str()).filter(|rest| rest.starts_with('.')).map(|rest| format!("{new}{rest}")))
    };
    // Another level of the template stays there, and what the project has already stays as it is.
    files.retain(|(_, path)| place(path).is_some() || !path.starts_with("levels/") && !content.join(path).exists());
    // Before the files: an open project imports them as soon as they are there.
    let theirs = settings(template, &templates)?;
    let mut registry = AssetRegistry::load(&content)?;
    for (_, path) in files.iter().filter(|(_, path)| place(path).is_none()) {
        if let Some(meta) = theirs.get(path) {
            registry.adopt(path, meta);
        }
    }
    registry.save(&content)?;

    for (from, path) in files {
        let mine = place(&path);
        let to = content.join(mine.as_deref().unwrap_or(&path));
        std::fs::create_dir_all(to.parent().expect("has a parent"))?;
        let bytes = std::fs::read(&from).with_context(|| format!("reading {}", from.display()))?;
        let bytes = match String::from_utf8(bytes) {
            // The level names its terrain by path.
            Ok(text) if mine.is_some() => own.iter().filter(|(old, new)| old != new).fold(text, |text, (old, new)| text.replace(&format!("\"{old}\""), &format!("\"{new}\""))).into_bytes(),
            Ok(text) => text.into_bytes(),
            Err(binary) => binary.into_bytes(),
        };
        std::fs::write(&to, bytes).with_context(|| format!("writing {}", to.display()))?;
    }
    Ok(own.swap_remove(0).1)
}

/// `levels/valley.scn.ron`, or `levels/valley_2.scn.ron` if there is one.
fn free_name(content: &Path, folder: &str, stem: &str, extension: &str) -> String {
    let names = std::iter::once(stem.to_owned()).chain((2..).map(|n| format!("{stem}_{n}")));
    let mut paths = names.map(|name| format!("{folder}/{name}{extension}"));
    paths.find(|path| !content.join(path).exists()).expect("there is always another number")
}

/// The files a template copies into a project, relative to its folder:
/// everything except `template.toml`, the preview image, build output and
/// project files left there by hand.
fn template_files(template: &TemplateInfo) -> Result<Vec<PathBuf>> {
    let preview = template.preview.as_deref().map(PathBuf::from);
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in std::fs::read_dir(template.dir.join(&relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                if !SKIPPED_DIRS.iter().any(|skipped| entry.file_name() == *skipped) {
                    pending.push(path);
                }
                continue;
            }
            let skipped = path == Path::new(TEMPLATE_FILE)
                || preview.as_deref() == Some(path.as_path())
                || path == Path::new("Cargo.lock")
                || oxide_project::project::is_project_file(&path);
            if !skipped {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// A complete Oxide project: the game from the template plus `<name>.oxideprj`
/// and `Content/` in the same folder, starting from the template's level, with
/// the engine's skills for AI agents ([`crate::skills`]). It is what `oxide new`
/// and Create in the editor's Project Browser do.
pub fn create_project(new: &NewGame) -> Result<oxide_project::Project> {
    let (_, template) = instantiate(new)?;
    let name = new.title.clone().unwrap_or_else(|| {
        new.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "Game".into())
    });
    let mut project = oxide_project::Project::create(&new.dir, &name)?;
    if let Some(level) = template.start_level {
        anyhow::ensure!(project.content_dir().join(&level).is_file(), "the template `{}` has no level {level}", template.id);
        project.config.game.start_level = Some(level);
        project.save()?;
    }
    project.config.game.compile_shaders_first = Some(true);
    project.save()?;
    if !template.cvars.is_empty() || !template.scalability.is_empty() {
        project.config.cvars = template.cvars;
        project.config.scalability = template.scalability;
        project.save()?;
    }
    // The first thing the editor shows is what the template is about.
    if project.root.join("README.md").is_file() {
        project.config.project.show_readme_on_open = Some(true);
        project.save()?;
    }
    // Agents that open the new project find the skills of this engine.
    crate::skills::install_in_project(&new.engine_root, &project.root)?;
    Ok(project)
}

/// Names a game's crate cannot have: the words of Rust (the levels name the game's
/// components by path, `final::Door`), and the crates it is built with.
const TAKEN_NAMES: &[&str] = &[
    "_", "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn", "else", "enum",
    "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro", "match", "mod", "move", "mut",
    "override", "priv", "pub", "ref", "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "union", "unsafe", "unsized", "use", "virtual", "where", "while", "yield", "alloc", "bevy", "core", "log", "proc_macro", "rand",
    "serde", "std", "test",
];

/// A folder name made into a valid crate name.
fn crate_name(folder: &str) -> String {
    let mut name: String = folder
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let taken = TAKEN_NAMES.contains(&name.as_str()) || name.starts_with("oxide_");
    if name.is_empty() || taken || name.starts_with(|c: char| c.is_ascii_digit()) {
        name.insert_str(0, "game_");
    }
    name
}

/// The engine root, looked up at run time: `OXIDE_ENGINE_ROOT`, then the
/// `Engine` folder next to the installed binaries (`<exe folder>\..\Engine`),
/// then the repository this crate was built from. Only folders with
/// `crates/oxide_runtime` count.
pub fn engine_root() -> Option<PathBuf> {
    let env = std::env::var_os(ENV_ENGINE_ROOT).map(PathBuf::from);
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Engine")));
    [env, installed, engine_root_from_build()].into_iter().flatten().find(|root| is_engine_root(root))
}

/// `dir` holds a copy of the engine sources.
pub fn is_engine_root(dir: &Path) -> bool {
    dir.join("crates").join("oxide_runtime").join("Cargo.toml").is_file()
}

/// The engine root this crate was built from (the repository, during
/// development). Prefer [`engine_root`], which also finds an installation.
pub fn engine_root_from_build() -> Option<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> PathBuf {
        engine_root_from_build().unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-template-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn bevy_version_matches_workspace() {
        let manifest = std::fs::read_to_string(engine().join("Cargo.toml")).unwrap();
        assert!(manifest.contains(&format!("bevy = \"{BEVY_VERSION}\"")), "BEVY_VERSION does not match [workspace.dependencies]");
    }

    #[test]
    fn crate_names() {
        assert_eq!(crate_name("My Game"), "my_game");
        assert_eq!(crate_name("3d-demo"), "game_3d_demo");
        // The words of Rust, and the crates of the game.
        assert_eq!(crate_name("Final"), "game_final");
        assert_eq!(crate_name("Match"), "game_match");
        assert_eq!(crate_name("Bevy"), "game_bevy");
        assert_eq!(crate_name("Finale"), "finale");
    }

    #[test]
    fn engine_root_is_found() {
        assert!(is_engine_root(&engine_root().unwrap()));
    }

    /// The templates of the repository: one default (Blank), each with a
    /// preview, a start level and a game that uses the engine by path.
    #[test]
    fn repository_templates_are_complete() {
        let templates = engine_templates(&engine()).unwrap();
        let ids: Vec<&str> = templates.iter().map(|t| t.id.as_str()).collect();
        for expected in ["blank", "first_person", "third_person", "motion_matching", "coop", "landscape", "large_world", "live"] {
            assert!(ids.contains(&expected), "missing template {expected}: {ids:?}");
        }
        let defaults: Vec<&str> = templates.iter().filter(|t| t.default).map(|t| t.id.as_str()).collect();
        assert_eq!(defaults, ["blank"]);
        assert_eq!(find_template(&templates, None).unwrap().id, "blank");
        for template in &templates {
            assert!(template.preview_path().is_some(), "{}: the preview image is missing", template.id);
            let level = template.start_level.as_deref().unwrap_or_else(|| panic!("{}: no start level", template.id));
            assert!(template.dir.join("Content").join(level).is_file(), "{}: {level} is missing", template.id);
            let manifest = std::fs::read_to_string(template.dir.join("Cargo.toml")).unwrap();
            assert!(manifest.contains("{{oxide_runtime_path}}") && manifest.contains("{{bevy_version}}"), "{}: Cargo.toml", template.id);
            // Without wgpu-hal the memory of the game grows by gigabytes, without bevy_rapier3d
            // bodies under a turned and scaled parent go elsewhere, without bevy_render nothing
            // compiles.
            for corrected in ["wgpu-hal", "bevy_rapier3d", "bevy_render", "bevy_pbr"] {
                assert!(manifest.contains(&format!("{corrected} = {{ path = \"{{{{engine_path}}}}/third_party/{corrected}\" }}")), "{}: Cargo.toml", template.id);
                assert!(engine().join("third_party").join(corrected).join("Cargo.toml").is_file());
            }
            assert!(template.dir.join("src/main.rs").is_file(), "{}: src/main.rs", template.id);
            assert!(template.dir.join("README.md").is_file(), "{}: README.md", template.id);
        }
    }

    /// The UI screens in the templates are copies of the ones built into `oxide_ui`, so the
    /// UI Editor starts from the real ones.
    #[test]
    fn template_ui_screens_match_the_builtin_ones() {
        let builtin = engine().join("crates/oxide_ui/builtin/ui");
        let same: [(&str, &[&str]); 2] = [
            ("third_person", &["theme.oxtheme", "screens/main_menu.oxui", "screens/pause.oxui", "screens/settings.oxui", "screens/save_load.oxui"]),
            // The rest is its own.
            ("coop", &["screens/settings.oxui", "screens/save_load.oxui"]),
        ];
        for (template, files) in same {
            for file in files {
                let a = std::fs::read_to_string(builtin.join(file)).unwrap();
                let b = std::fs::read_to_string(engine().join("templates").join(template).join("Content/ui").join(file)).unwrap();
                assert_eq!(a.replace("\r\n", "\n"), b.replace("\r\n", "\n"), "{template}: {file} differs from oxide_ui's builtin copy");
            }
        }
    }

    #[test]
    fn unknown_template_is_an_error() {
        let templates = engine_templates(&engine()).unwrap();
        let error = find_template(&templates, Some("nope")).unwrap_err().to_string();
        assert!(error.contains("blank"), "{error}");
    }

    #[test]
    fn creates_a_project_from_the_default_template() {
        let dir = scratch("project");
        let project = create_project(&NewGame {
            dir: dir.join("Space Game"),
            name: None,
            title: None,
            engine_root: engine(),
            template: None,
        })
        .unwrap();
        assert_eq!(project.name(), "Space Game");
        assert_eq!(project.game_dir().unwrap(), dir.join("Space Game"));
        assert!(project.content_dir().is_dir());
        let level = project.config.game.start_level.clone().unwrap();
        assert!(project.content_dir().join(&level).is_file(), "{level}");
        let saved = oxide_project::Project::open(&dir.join("Space Game")).unwrap();
        assert_eq!(saved.config.project.show_readme_on_open, Some(true), "the README is shown the first time");
        let ignore = std::fs::read_to_string(dir.join("Space Game/.gitignore")).unwrap();
        assert!(ignore.contains("/.oxide/"), "{ignore}");
        // Template metadata stays in the template.
        assert!(!dir.join("Space Game").join(TEMPLATE_FILE).exists());
        let blank = find_template(&engine_templates(&engine()).unwrap(), None).unwrap().clone();
        assert!(!dir.join("Space Game").join(blank.preview.unwrap()).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_project_starts_with_the_console_variables_of_its_template() {
        let dir = scratch("cvars");
        let template = dir.join("Engine/templates/slow");
        std::fs::create_dir_all(template.join("Content/levels")).unwrap();
        std::fs::write(template.join("Content/levels/main.scn.ron"), "()").unwrap();
        let runtime = dir.join("Engine/crates/oxide_runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("Cargo.toml"), "").unwrap();
        let info = "id = \"slow\"\nname = \"Slow\"\ndescription = \"\"\nstart_level = \"levels/main.scn.ron\"\n[cvars]\n\"r.screen_percentage\" = 67\n[scalability.low]\n\"r.screen_percentage\" = 50\n";
        std::fs::write(template.join(TEMPLATE_FILE), info).unwrap();
        let project = create_project(&NewGame {
            dir: dir.join("Valley"),
            name: None,
            title: None,
            engine_root: dir.join("Engine"),
            template: Some("slow".into()),
        })
        .unwrap();
        let saved = oxide_project::Project::open(&project.root).unwrap();
        assert_eq!(oxide_project::cvars::flatten(&saved.config.cvars), [("r.screen_percentage".to_owned(), "67".to_owned())]);
        assert_eq!(saved.config.scalability.flatten()[0], [("r.screen_percentage".to_owned(), "50".to_owned())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn instantiates_every_template() {
        let dir = scratch("each");
        for template in engine_templates(&engine()).unwrap() {
            let game = dir.join(format!("Demo {}", template.id));
            let (name, used) = instantiate(&NewGame {
                dir: game.clone(),
                name: None,
                title: None,
                engine_root: engine(),
                template: Some(template.id.clone()),
            })
            .unwrap();
            assert_eq!(used.id, template.id);
            assert_eq!(name, format!("demo_{}", template.id));
            let manifest = std::fs::read_to_string(game.join("Cargo.toml")).unwrap();
            assert!(manifest.contains(&format!("name = \"{name}\"")), "{manifest}");
            assert!(!manifest.contains("{{"), "{manifest}");
            let main = std::fs::read_to_string(game.join("src/main.rs")).unwrap();
            assert!(main.contains(&format!("OxidePlugins::new(\"Demo {}\")", template.id)), "{}", template.id);
            assert!(!main.contains("{{"));
            assert!(game.join("Cargo.lock").is_file());
        }
        // Binary files are copied byte for byte.
        let third = dir.join("Demo third_person");
        assert!(std::fs::read(third.join("Content/audio/hum.wav")).unwrap().starts_with(b"RIFF"));
        assert!(std::fs::read(third.join("Content/characters/mannequin/Mannequin.glb")).unwrap().starts_with(b"glTF"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_template_is_just_a_folder() {
        let engine_copy = scratch("engine");
        let templates = engine_copy.join("templates");
        std::fs::create_dir_all(templates.join("tiny/src")).unwrap();
        std::fs::create_dir_all(templates.join("tiny/target")).unwrap();
        std::fs::create_dir_all(templates.join("not_a_template")).unwrap();
        std::fs::write(
            templates.join("tiny/template.toml"),
            "id = \"tiny\"\nname = \"Tiny\"\ndescription = \"A test.\"\npreview = \"preview.png\"\n",
        )
        .unwrap();
        std::fs::write(templates.join("tiny/preview.png"), [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(templates.join("tiny/src/main.rs"), "// {{title}} ({{name}})\n").unwrap();
        std::fs::write(templates.join("tiny/target/junk"), "x").unwrap();
        let list = list_templates(&templates).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(find_template(&list, None).unwrap().id, "tiny");
        let files = template_files(&list[0]).unwrap();
        assert_eq!(files, [PathBuf::from("src/main.rs")]);
        std::fs::remove_dir_all(&engine_copy).unwrap();
    }

    /// Two templates with the same trees, and a project that already has some of its own.
    #[test]
    fn a_level_is_added_to_a_project_that_exists() {
        let dir = scratch("level");
        let templates = dir.join("Engine/templates");
        let write = |path: &str, text: &str| {
            let path = templates.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("valley/template.toml", "id = \"valley\"\nname = \"Valley\"\ndescription = \"\"\nstart_level = \"levels/main.scn.ron\"\n[level]\nname = \"Valley Sample\"\ndescription = \"\"\n");
        write("valley/Content/levels/main.scn.ron", "(\"terrains/valley.oxterrain\", \"foliage/pine.gltf\")");
        write("valley/Content/terrains/valley.oxterrain", "heights");
        write("valley/Content/terrains/valley.oxterraindata", "data");
        write("valley/Content/foliage/pine.gltf", "pine");
        write("valley/Content/foliage/oak.gltf", "oak");
        let [level, pine, oak] = ["11111111", "22222222", "33333333"].map(|id| format!("{id}-0000-4000-8000-000000000000"));
        write(
            "valley/Content/.oxassets",
            &format!(
                "{{\"path\":\"levels/main.scn.ron\",\"guid\":\"{level}\"}}\n{{\"path\":\"foliage/pine.gltf\",\"guid\":\"{pine}\",\"gltf\":{{\"virtual_geometry\":true}}}}\n{{\"path\":\"foliage/oak.gltf\",\"guid\":\"{oak}\",\"gltf\":{{\"virtual_geometry\":true}}}}\n"
            ),
        );
        write(
            "island/template.toml",
            "id = \"island\"\nname = \"Island\"\ndescription = \"\"\nstart_level = \"levels/main.scn.ron\"\n[[shares]]\ntemplate = \"valley\"\npaths = [\"Content/foliage\"]\n[level]\nname = \"Island\"\ndescription = \"\"\n",
        );
        write("island/Content/levels/main.scn.ron", "island");
        write("island/Content/levels/main.tiles/x0_y0.oxtile", "a tile");
        write("island/Content/foliage/oak.gltf", "an oak of its own");
        let engine = dir.join("Engine");
        let list = engine_templates(&engine).unwrap();
        assert_eq!(level_presets(&list).map(|(_, level)| level.name.as_str()).collect::<Vec<_>>(), ["Island", "Valley Sample"]);
        assert_eq!(all_files(&list[0], &list).unwrap().len(), 4, "with the pine of the other");
        assert_eq!(settings(&list[0], &list).unwrap().assets.keys().collect::<Vec<_>>(), ["foliage/oak.gltf", "foliage/pine.gltf"], "and its settings");

        let project = oxide_project::Project::create(&dir.join("Game"), "Game").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("foliage")).unwrap();
        std::fs::write(content.join("foliage/pine.gltf"), "my pine").unwrap();
        let read = |path: &str| std::fs::read_to_string(content.join(path)).unwrap_or_else(|err| panic!("{path}: {err}"));
        assert_eq!(add_level(&engine, "valley", &project).unwrap(), "levels/valley_sample.scn.ron");
        assert_eq!((read("foliage/pine.gltf").as_str(), read("foliage/oak.gltf").as_str()), ("my pine", "oak"));
        assert_eq!(read("levels/valley_sample.scn.ron"), "(\"terrains/valley.oxterrain\", \"foliage/pine.gltf\")");
        // The oak has the settings it had there; the pine is this project's own.
        let registry = AssetRegistry::load(&content).unwrap();
        assert_eq!(registry.assets.keys().collect::<Vec<_>>(), ["foliage/oak.gltf"]);
        let kept = registry.get("foliage/oak.gltf").unwrap();
        assert!(kept.guid.to_string() == oak && kept.gltf.as_ref().unwrap().virtual_geometry == Some(true));
        // A second one is another level, with a terrain of its own.
        assert_eq!(add_level(&engine, "valley", &project).unwrap(), "levels/valley_sample_2.scn.ron");
        assert_eq!(read("levels/valley_sample_2.scn.ron"), "(\"terrains/valley_2.oxterrain\", \"foliage/pine.gltf\")");
        assert_eq!((read("terrains/valley_2.oxterrain").as_str(), read("terrains/valley_2.oxterraindata").as_str()), ("heights", "data"));

        assert_eq!(add_level(&engine, "island", &project).unwrap(), "levels/island.scn.ron");
        assert_eq!((read("levels/island.tiles/x0_y0.oxtile").as_str(), read("foliage/oak.gltf").as_str()), ("a tile", "oak"));
        assert!(!content.join("levels/main.scn.ron").exists());
        assert!(add_level(&engine, "nowhere", &project).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn template_id_must_match_its_folder() {
        let dir = scratch("id");
        std::fs::create_dir_all(dir.join("one")).unwrap();
        std::fs::write(dir.join("one/template.toml"), "id = \"two\"\nname = \"x\"\ndescription = \"x\"\n").unwrap();
        assert!(list_templates(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
