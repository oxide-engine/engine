//! `oxide skills`: the skills for AI agents that come with the engine
//! (`skills/` in the engine folder, see `oxide_devloop::skills`).
//!
//! ```text
//! oxide skills list    [--json]
//! oxide skills install [--project <folder> | --user | --dir <skills folder>] [--json]
//! oxide skills update  [--project <folder> | --user | --dir <skills folder>] [--json]
//! oxide skills status  [--project <folder> | --user | --dir <skills folder>] [--json]
//! ```

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use oxide_devloop::skills::{self, Skill, SyncReport};
use oxide_project::Project;

pub struct SkillsArgs<'a> {
    pub positional: &'a [String],
    pub engine: Result<PathBuf>,
    pub project: Option<&'a str>,
    pub dir: Option<&'a str>,
    pub user: bool,
    pub json: bool,
}

pub fn run(args: SkillsArgs<'_>) -> Result<()> {
    let command = args.positional.first().map(String::as_str).unwrap_or("list");
    let engine = args.engine?;
    let engine_skills = skills::engine_skills(&engine)?;
    match command {
        "list" => {
            list(&engine_skills, args.json)?;
            return Ok(());
        }
        "install" | "update" | "status" => {}
        other => bail!("unknown command 'skills {other}': list, install, update, status"),
    }
    let dirs = target_dirs(args.project, args.dir, args.user)?;
    let mut reports = Vec::new();
    for dir in &dirs {
        // `update` refreshes only the folders that already hold engine skills.
        if command == "update" && skills::installed(dir)?.is_empty() {
            continue;
        }
        reports.push(skills::sync(&engine_skills, dir, command == "status")?);
    }
    if command == "update" && reports.is_empty() {
        bail!("there are no OxideEngine skills in {}: use `oxide skills install`", list_dirs(&dirs));
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&reports)?);
        return Ok(());
    }
    for report in &reports {
        print_report(report, command == "status");
    }
    Ok(())
}

fn list(engine_skills: &[Skill], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(engine_skills)?);
    } else {
        for skill in engine_skills {
            println!("{}\n    {}", skill.name, skill.description);
        }
    }
    Ok(())
}

/// `--dir`, otherwise the agents' folders in the user's home (`--user`),
/// otherwise those of the project (`--project`, or the one in the current folder).
fn target_dirs(project: Option<&str>, dir: Option<&str>, user: bool) -> Result<Vec<PathBuf>> {
    if let Some(dir) = dir {
        return Ok(vec![PathBuf::from(dir)]);
    }
    if user {
        return skills::user_dirs();
    }
    let start = project.map(PathBuf::from).unwrap_or(std::env::current_dir()?);
    let project = Project::discover(&start).context("no OxideEngine project here: use --project, --user or --dir")?;
    Ok(skills::project_dirs(&project.root))
}

fn list_dirs(dirs: &[PathBuf]) -> String {
    dirs.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join(", ")
}

fn print_report(report: &SyncReport, dry_run: bool) {
    let dir: &Path = &report.dir;
    if report.is_current() {
        println!("{}: up to date ({})", dir.display(), report.unchanged.join(", "));
        return;
    }
    let (added, updated, removed) = if dry_run { ("missing", "outdated", "no longer in the engine") } else { ("added", "updated", "removed") };
    println!("{}:", dir.display());
    for (label, names) in [(added, &report.added), (updated, &report.updated), (removed, &report.removed), ("up to date", &report.unchanged)] {
        if !names.is_empty() {
            println!("    {label}: {}", names.join(", "));
        }
    }
}

/// The skills must describe this engine: what they tell an agent to run exists.
#[cfg(test)]
mod tests {
    use oxide_devloop::skills::engine_skills;
    use oxide_devloop::template::engine_root_from_build;
    use oxide_protocol::editor_control::methods;

    /// The text of every `SKILL.md` of the engine, with its skill name.
    fn skill_texts() -> Vec<(String, String)> {
        let skills = engine_skills(&engine_root_from_build().unwrap()).unwrap();
        assert!(!skills.is_empty());
        skills
            .into_iter()
            .map(|skill| (skill.name, String::from_utf8(skill.files["SKILL.md"].clone()).unwrap()))
            .collect()
    }

    /// The two words after every `oxide` that starts a command: `oxide editor entity.select`
    /// → (`editor`, `entity.select`). A placeholder (`<method>`) is an empty word; `oxide`
    /// alone in a code span (`` `oxide` ``) is prose, not a command.
    fn commands(text: &str) -> Vec<(String, String)> {
        fn clean(word: &str) -> String {
            if word.starts_with('<') {
                return String::new();
            }
            let word: String = word
                .trim_start_matches(|c: char| !c.is_alphanumeric() && c != '-')
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .collect();
            word.trim_end_matches('.').to_owned()
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        words
            .windows(3)
            .filter(|window| matches!(window[0], "oxide" | "`oxide"))
            // `` `oxide editor` talks to… ``: the code span ends before the method.
            .map(|window| (clean(window[1]), if window[1].ends_with('`') { String::new() } else { clean(window[2]) }))
            .collect()
    }

    #[test]
    fn every_editor_method_in_the_skills_exists() {
        let known: Vec<&str> = methods::ALL.iter().map(|(name, _)| *name).collect();
        for (skill, text) in skill_texts() {
            for (command, method) in commands(&text) {
                if command == "editor" && !method.is_empty() && !method.starts_with('-') && !method.starts_with('<') {
                    assert!(
                        ["launch", "wait", "help"].contains(&method.as_str()) || known.contains(&method.as_str()),
                        "{skill}: `oxide editor {method}` is not a method of the editor"
                    );
                }
            }
            // Methods named alone in a code span, as in the tables: `entity.list`, `scene.save path=…`.
            let namespaces: Vec<&str> = known.iter().filter_map(|name| name.split('.').next()).collect();
            for span in text.split('`').skip(1).step_by(2) {
                let word = span.split_whitespace().next().unwrap_or_default();
                let is_method_like = word.contains('.') && word.chars().all(|c| c.is_ascii_lowercase() || matches!(c, '.' | '_'));
                if is_method_like && namespaces.contains(&word.split('.').next().unwrap()) {
                    assert!(known.contains(&word), "{skill}: `{word}` is not a method of the editor");
                }
            }
        }
    }

    #[test]
    fn every_other_command_in_the_skills_is_in_the_usage() {
        let usage = include_str!("usage.txt");
        for (skill, text) in skill_texts() {
            for (command, sub) in commands(&text) {
                if command == "editor" || command.is_empty() || command.starts_with('-') {
                    continue;
                }
                let call = if sub.is_empty() || !sub.chars().all(|c| c.is_ascii_lowercase()) { format!("oxide {command}") } else { format!("oxide {command} {sub}") };
                assert!(usage.contains(&call), "{skill}: `{call}` is not in usage.txt");
            }
        }
    }

    #[test]
    fn the_tarsia_examples_compile() {
        use oxide_tarsia::diagnostic::Severity;
        use oxide_tarsia::project::TarsiaProject;
        use oxide_tarsia::types::WorldSchema;
        for (skill, text) in skill_texts() {
            let mut inside = false;
            let mut blocks = vec![String::new()];
            for line in text.lines() {
                if line.starts_with("```") {
                    if inside {
                        blocks.push(String::new());
                    }
                    inside = !inside && line.trim() == "```rust";
                } else if inside {
                    let block = blocks.last_mut().unwrap();
                    block.push_str(line);
                    block.push('\n');
                }
            }
            for (index, source) in blocks.into_iter().filter(|block| !block.is_empty()).enumerate() {
                let mut project = TarsiaProject::new();
                project.add_or_update(&format!("{skill}_{index}.ox"), source.clone());
                let build = project.check_and_compile(&WorldSchema::with_oxide_builtins());
                let errors: Vec<&str> = build.diagnostics.iter().filter(|d| d.severity == Severity::Error).map(|d| d.message.as_str()).collect();
                assert!(errors.is_empty(), "{skill}, example {index}: {errors:?}\n{source}");
            }
        }
    }
}
