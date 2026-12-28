//! The git control API (`git.*`): the same operations as the panel, for the CLI and agents.

use super::{ProjectGit, commit, discard};
use crate::control::Step;
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_project::git::{Git, GitState};
use oxide_protocol::editor_control::methods;
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    if !method.starts_with("git.") {
        return None;
    }
    Some(run(method, params, cx))
}

fn git(cx: &App) -> Result<Git> {
    ProjectGit::global(cx).read(cx).git().context("no project is open")
}

/// Works on git on another thread, then the editor looks at it again.
fn work(work: impl FnOnce() -> Result<Value> + Send + 'static) -> Step {
    Step::Offload { work: Box::new(work), after: Some(Box::new(|_, cx| ProjectGit::global(cx).update(cx, |git, _| git.refresh(true)))) }
}

/// The paths of a call: files of the project, or folders of it.
fn paths(params: &Value, state: &GitState) -> Result<Vec<String>> {
    let status = state.status().context("the project is not in a git repository")?;
    let all = || status.files.iter().map(|file| file.path.clone());
    let Some(asked) = params.get("paths").filter(|paths| !paths.is_null()) else { return Ok(all().collect()) };
    let asked: Vec<String> = match asked {
        Value::String(path) => vec![path.clone()],
        other => serde_json::from_value(other.clone()).context("`paths`: a path or a list")?,
    };
    let mut found = Vec::new();
    for path in asked {
        let path = path.replace('\\', "/");
        let path = path.trim_end_matches('/');
        let before = found.len();
        found.extend(all().filter(|file| file == path || file.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))));
        if found.len() == before {
            bail!("nothing to commit or discard at {path:?}: paths are from the folder of the project, as in git.status");
        }
    }
    found.sort();
    found.dedup();
    Ok(found)
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Step> {
    let flag = |name: &str| params.get(name).and_then(Value::as_bool).unwrap_or(false);
    match method {
        methods::GIT_STATUS => {
            if let Some(open) = params.get("panel").and_then(Value::as_bool) {
                ProjectGit::global(cx).update(cx, |git, cx| git.set_open(open, cx));
            }
            let git = git(cx)?;
            let unsaved = super::unsaved(cx);
            Ok(work(move || {
                let state = git.state();
                let mut answer = serde_json::to_value(&state)?;
                if state.status().is_some() {
                    let (name, email) = git.identity();
                    answer["identity"] = json!({ "name": name, "email": email });
                    answer["suggestions"] = serde_json::to_value(git.suggestions()?)?;
                }
                answer["unsaved"] = json!(unsaved);
                Ok(answer)
            }))
        }
        methods::GIT_COMMIT => {
            let message = params.get("message").and_then(Value::as_str).context("`message`")?.to_owned();
            let (git, params) = (git(cx)?, params.clone());
            Ok(work(move || {
                let paths = paths(&params, &git.state())?;
                let commit = git.commit(&message, &paths)?;
                Ok(json!({ "commit": commit, "files": paths, "left": git.state().status().map_or(0, |status| status.files.len()) }))
            }))
        }
        methods::GIT_DISCARD => {
            // What is new goes to the Recycle Bin, what is changed is lost: it is never a
            // default to take everything.
            if params.get("paths").is_none_or(Value::is_null) {
                bail!("`paths`: which files go back to the last commit");
            }
            let (git, params) = (git(cx)?, params.clone());
            Ok(Step::Offload {
                work: Box::new(move || Ok(json!({ "discarding": paths(&params, &git.state())? }))),
                after: Some(Box::new(|value, cx| {
                    if let Ok(paths) = serde_json::from_value(value["discarding"].clone()) {
                        discard(paths, |_, _| {}, cx);
                    }
                })),
            })
        }
        methods::GIT_IGNORE => {
            let (git, apply) = (git(cx)?, flag("apply"));
            Ok(work(move || {
                let suggestions = git.suggestions()?;
                if apply {
                    suggestions.iter().try_for_each(|suggestion| git.add_lines(suggestion))?;
                }
                Ok(json!({ "suggestions": suggestions, "applied": apply }))
            }))
        }
        methods::GIT_START => {
            let git = git(cx)?;
            Ok(work(move || {
                if !matches!(git.state(), GitState::NoRepository) {
                    bail!("the project is already in a git repository, or there is no git on this machine");
                }
                git.start()?;
                Ok(serde_json::to_value(git.state())?)
            }))
        }
        _ => bail!("unknown git method {method:?}; see methods.list"),
    }
}

/// Commits from the panel's own state: what Ctrl+Enter does.
pub fn commit_chosen(message: String, done: impl FnOnce(&Result<String>, &mut App) + 'static, cx: &mut App) {
    let chosen = ProjectGit::global(cx).read(cx).chosen();
    commit(message, chosen, done, cx);
}

#[cfg(test)]
mod tests {
    use super::super::describe;
    use super::*;
    use oxide_project::git::{Change, ChangedFile, Status};

    #[test]
    fn paths_are_files_or_folders() {
        let file = |path: &str| ChangedFile { path: path.into(), change: Change::New, from: None, size: 0, too_big: false };
        let state = GitState::Repository(Status { files: vec![file("Content/a.ox"), file("Content/props/b.ox"), file("Content/props2/c.ox"), file("src/main.rs")], ..Default::default() });
        assert_eq!(paths(&json!({}), &state).unwrap().len(), 4);
        assert_eq!(paths(&json!({ "paths": "Content/props" }), &state).unwrap(), ["Content/props/b.ox"]);
        assert_eq!(paths(&json!({ "paths": ["src\\main.rs", "Content/a.ox"] }), &state).unwrap(), ["Content/a.ox", "src/main.rs"]);
        assert!(paths(&json!({ "paths": ["nowhere"] }), &state).is_err());
        assert!(paths(&json!({}), &GitState::NoRepository).is_err());
        for change in [Change::New, Change::Changed, Change::Renamed, Change::Deleted, Change::Conflict] {
            assert!(!describe(change).0.is_empty());
        }
    }
}
