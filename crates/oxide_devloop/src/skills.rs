//! Skills for AI agents: instructions that teach an agent (Claude Code, Codex,
//! Cursor, Copilot, Gemini CLI…) to drive the editor and to write Tarsia.
//!
//! The skills live in the engine, in `skills/<name>/SKILL.md` (the open Agent
//! Skills format), so each version of the engine carries the skills that describe
//! it. Like the templates they are read from disk at run time. They are copied
//! into a project, where agents look for them:
//!
//! - `.claude/skills/` for Claude Code;
//! - `.agents/skills/`, the folder shared by most other agents.
//!
//! The copies belong to the engine: their folders start with `oxide-`, and an
//! update rewrites them and removes those the engine no longer has. Skills of
//! the user, with other names, are never touched.

use anyhow::{Context as _, Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file that makes a folder a skill.
pub const SKILL_FILE: &str = "SKILL.md";

/// Every skill of the engine has a name with this prefix: it marks the copies
/// an update may rewrite or remove.
pub const PREFIX: &str = "oxide-";

/// The folders of a project (or of the user's home) where agents look for
/// skills: Claude Code, then the folder shared by the other agents.
pub const AGENT_DIRS: &[&str] = &[".claude/skills", ".agents/skills"];

/// A skill of the engine.
#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    /// The folder name, also the `name` of its front matter.
    pub name: String,
    /// The `description` of its front matter: when an agent should use it.
    pub description: String,
    /// Its files, relative to its folder, with forward slashes.
    #[serde(skip)]
    pub files: BTreeMap<String, Vec<u8>>,
}

/// The skills folder of an engine.
pub fn skills_dir(engine_root: &Path) -> PathBuf {
    engine_root.join("skills")
}

/// The skills of the engine in `engine_root`, sorted by name.
pub fn engine_skills(engine_root: &Path) -> Result<Vec<Skill>> {
    let dir = skills_dir(engine_root);
    let entries = std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut skills = Vec::new();
    for entry in entries {
        let folder = entry?.path();
        if !folder.join(SKILL_FILE).is_file() {
            continue;
        }
        let name = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
        let text = std::fs::read_to_string(folder.join(SKILL_FILE))?;
        let front = front_matter(&text).with_context(|| format!("{}: no front matter", folder.join(SKILL_FILE).display()))?;
        if front.get("name").map(String::as_str) != Some(name.as_str()) {
            bail!("{}: `name` must be the folder name `{name}`", folder.join(SKILL_FILE).display());
        }
        if !name.starts_with(PREFIX) {
            bail!("{}: the name of an engine skill starts with `{PREFIX}`", folder.display());
        }
        let description = front.get("description").cloned().unwrap_or_default();
        if description.is_empty() {
            bail!("{}: `description` is missing", folder.join(SKILL_FILE).display());
        }
        skills.push(Skill { name, description, files: read_files(&folder)? });
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}

/// The `key: value` lines between the `---` lines that open a `SKILL.md`.
pub fn front_matter(text: &str) -> Option<BTreeMap<String, String>> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut fields = BTreeMap::new();
    for line in lines {
        if line.trim() == "---" {
            return Some(fields);
        }
        if let Some((key, value)) = line.split_once(':') {
            fields.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    None
}

/// Every file under `folder`, relative to it.
fn read_files(folder: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        for entry in std::fs::read_dir(folder.join(&relative))? {
            let entry = entry?;
            let path = relative.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(folder.join(&path))?;
                files.insert(path.to_string_lossy().replace('\\', "/"), bytes);
            }
        }
    }
    Ok(files)
}

/// What [`sync`] changed (or, with `dry_run`, would change) in one folder.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct SyncReport {
    /// The skills folder.
    pub dir: PathBuf,
    /// Skills that were not there.
    pub added: Vec<String>,
    /// Skills with at least one file changed, added or removed.
    pub updated: Vec<String>,
    /// Engine skills (`oxide-…`) the engine no longer has.
    pub removed: Vec<String>,
    /// Skills already the same as the engine's.
    pub unchanged: Vec<String>,
}

impl SyncReport {
    /// Nothing to add, update or remove.
    pub fn is_current(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }
}

/// Makes the engine skills in `dir` (a skills folder such as
/// `<project>/.claude/skills`) the same as `skills`. With `dry_run` it only
/// tells what it would do.
pub fn sync(skills: &[Skill], dir: &Path, dry_run: bool) -> Result<SyncReport> {
    let mut report = SyncReport { dir: dir.to_owned(), ..SyncReport::default() };
    for skill in skills {
        let folder = dir.join(&skill.name);
        let existing = if folder.is_dir() { Some(read_files(&folder)?) } else { None };
        match &existing {
            None => report.added.push(skill.name.clone()),
            Some(files) if *files == skill.files => {
                report.unchanged.push(skill.name.clone());
                continue;
            }
            Some(_) => report.updated.push(skill.name.clone()),
        }
        if dry_run {
            continue;
        }
        // Files of an older version that this one no longer has.
        for stale in existing.iter().flat_map(|files| files.keys()).filter(|path| !skill.files.contains_key(*path)) {
            std::fs::remove_file(folder.join(stale)).with_context(|| format!("removing {}", folder.join(stale).display()))?;
        }
        for (path, bytes) in &skill.files {
            let to = folder.join(path);
            std::fs::create_dir_all(to.parent().expect("has a parent"))?;
            std::fs::write(&to, bytes).with_context(|| format!("writing {}", to.display()))?;
        }
    }
    for name in installed(dir)? {
        if !skills.iter().any(|skill| skill.name == name) {
            if !dry_run {
                let folder = dir.join(&name);
                std::fs::remove_dir_all(&folder).with_context(|| format!("removing {}", folder.display()))?;
            }
            report.removed.push(name);
        }
    }
    Ok(report)
}

/// The engine skills (`oxide-…` folders with a `SKILL.md`) in a skills folder.
pub fn installed(dir: &Path) -> Result<Vec<String>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if name.starts_with(PREFIX) && path.join(SKILL_FILE).is_file() {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// The skills folders of a project: [`AGENT_DIRS`] under its root.
pub fn project_dirs(project_root: &Path) -> Vec<PathBuf> {
    AGENT_DIRS.iter().map(|dir| join(project_root, dir)).collect()
}

/// The skills folders in the user's home (`%USERPROFILE%`), for every project.
pub fn user_dirs() -> Result<Vec<PathBuf>> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).context("USERPROFILE is not set")?;
    Ok(AGENT_DIRS.iter().map(|dir| join(&home, dir)).collect())
}

/// `root` joined with a path written with forward slashes, one component at a
/// time, so the result has one kind of separator.
fn join(root: &Path, relative: &str) -> PathBuf {
    relative.split('/').fold(root.to_owned(), |path, part| path.join(part))
}

/// Copies the engine skills into every skills folder of a new project.
/// An engine without a `skills` folder (an older copy) installs nothing.
pub fn install_in_project(engine_root: &Path, project_root: &Path) -> Result<Vec<SyncReport>> {
    if !skills_dir(engine_root).is_dir() {
        return Ok(Vec::new());
    }
    let skills = engine_skills(engine_root)?;
    project_dirs(project_root).iter().map(|dir| sync(&skills, dir, false)).collect()
}

/// Brings up to date the skills folders of a project that already hold engine
/// skills; the others stay as they are (removing every `oxide-` skill from a
/// folder is how a user turns them off there). Done when a project is opened
/// and when it moves to another copy of the engine.
pub fn update_project(engine_root: &Path, project_root: &Path) -> Result<Vec<SyncReport>> {
    if !skills_dir(engine_root).is_dir() {
        return Ok(Vec::new());
    }
    let skills = engine_skills(engine_root)?;
    let mut reports = Vec::new();
    for dir in project_dirs(project_root) {
        if !installed(&dir)?.is_empty() {
            reports.push(sync(&skills, &dir, false)?);
        }
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::engine_root_from_build;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-skills-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn skill(name: &str, files: &[(&str, &str)]) -> Skill {
        Skill {
            name: name.to_owned(),
            description: "test".to_owned(),
            files: files.iter().map(|(path, text)| (path.to_string(), text.as_bytes().to_vec())).collect(),
        }
    }

    #[test]
    fn the_engine_skills_are_valid() {
        let skills = engine_skills(&engine_root_from_build().unwrap()).unwrap();
        let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
        assert!(names.contains(&"oxide-editor") && names.contains(&"oxide-tarsia"), "{names:?}");
    }

    #[test]
    fn reads_the_front_matter() {
        let front = front_matter("---\nname: oxide-x\ndescription: Does x: and y.\n---\n# X\n").unwrap();
        assert_eq!(front["name"], "oxide-x");
        assert_eq!(front["description"], "Does x: and y.");
        assert!(front_matter("# no front matter\n").is_none());
    }

    #[test]
    fn sync_adds_updates_and_removes_only_engine_skills() {
        let dir = scratch("sync");
        let first = [skill("oxide-a", &[("SKILL.md", "a1"), ("ref/old.md", "old")]), skill("oxide-gone", &[("SKILL.md", "g")])];
        let report = sync(&first, &dir, false).unwrap();
        assert_eq!(report.added, ["oxide-a", "oxide-gone"]);
        // A skill of the user, which an update must leave alone.
        std::fs::create_dir_all(dir.join("mine")).unwrap();
        std::fs::write(dir.join("mine/SKILL.md"), "mine").unwrap();

        let second = [skill("oxide-a", &[("SKILL.md", "a2")]), skill("oxide-b", &[("SKILL.md", "b")])];
        let preview = sync(&second, &dir, true).unwrap();
        assert_eq!((preview.added.clone(), preview.updated.clone(), preview.removed.clone()), (vec!["oxide-b".into()], vec!["oxide-a".into()], vec!["oxide-gone".into()]));
        assert_eq!(std::fs::read_to_string(dir.join("oxide-a/SKILL.md")).unwrap(), "a1", "a dry run writes nothing");

        assert_eq!(sync(&second, &dir, false).unwrap(), preview);
        assert_eq!(std::fs::read_to_string(dir.join("oxide-a/SKILL.md")).unwrap(), "a2");
        assert!(!dir.join("oxide-a/ref/old.md").exists() && !dir.join("oxide-gone").exists());
        assert!(dir.join("mine/SKILL.md").is_file());
        assert!(sync(&second, &dir, true).unwrap().is_current());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_a_project_updates_only_folders_that_have_skills() {
        let engine = engine_root_from_build().unwrap();
        let project = scratch("project");
        let claude = project.join(".claude/skills");
        std::fs::create_dir_all(claude.join("oxide-editor")).unwrap();
        std::fs::write(claude.join("oxide-editor/SKILL.md"), "old").unwrap();
        let reports = update_project(&engine, &project).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(!project.join(".agents").exists(), "a folder without engine skills stays as it is");
        assert!(sync(&engine_skills(&engine).unwrap(), &claude, true).unwrap().is_current());
        let _ = std::fs::remove_dir_all(&project);
    }
}
