//! What git says about a project (`docs/git.md`): the files that are not committed, a
//! commit, going back to what was committed, and the lines `.gitignore` and
//! `.gitattributes` need.
//!
//! It runs the `git` program of the machine, that has the user's name, credentials, hooks,
//! signature and Git LFS; and it reads without locks, so a command given in a terminal at
//! the same moment does not fail.

use std::collections::{BTreeMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::{Context as _, bail};
use serde::{Deserialize, Serialize};

/// Larger than this, a file is better in Git LFS: GitHub warns from here on, and refuses
/// from twice as much.
pub const BIG_FILE: u64 = 50 * 1024 * 1024;

/// What the engine and the build write, and does not go in git.
const IGNORED: [(&str, &str); 5] = [("/target", "target/x"), ("/.oxide/", ".oxide/x"), ("/Build/", "Build/x"), ("/Saved", "Saved/x"), ("*.pdb", "x.pdb")];

/// Files that are not text and are often large: Git LFS keeps them out of the history.
const LARGE: [&str; 24] = [
    "png", "jpg", "jpeg", "webp", "tga", "tif", "tiff", "bmp", "hdr", "exr", "ktx2", "glb", "bin", "blend", "fbx", "ply", "spz", "fga", "wav", "ogg", "flac", "mp3", "oxterraindata", "psd",
];

/// How a file differs from the last commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Two versions of it, from a merge, wait for somebody to choose.
    Conflict,
    /// Git does not have it yet.
    New,
    Changed,
    Renamed,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// From the folder of the project, always with `/`.
    pub path: String,
    pub change: Change,
    /// Where it was, if it was renamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub size: u64,
    /// It is [`BIG_FILE`] or more and Git LFS does not take care of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub too_big: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// `None`: no branch, a commit of the past is open.
    pub branch: Option<String>,
    /// Nothing was ever committed.
    pub empty: bool,
    pub files: Vec<ChangedFile>,
    /// Commits of this branch that no other repository has. `None`: there is no other.
    pub not_pushed: Option<u32>,
    /// A merge waits for its commit.
    pub merging: bool,
}

/// How a project is with git.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GitState {
    /// It was not looked at yet.
    #[default]
    Unknown,
    /// There is no git on this machine.
    NoGit,
    /// The project is in no repository.
    NoRepository,
    Repository(Status),
    /// Git refuses to answer, and says why.
    Failed { error: String },
}

impl GitState {
    pub fn status(&self) -> Option<&Status> {
        match self {
            Self::Repository(status) => Some(status),
            _ => None,
        }
    }
}

/// Lines to add to a file of git.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// `.gitignore` or `.gitattributes`.
    pub file: String,
    pub lines: Vec<String>,
}

/// Git, in the folder of a project.
#[derive(Debug, Clone)]
pub struct Git {
    project: PathBuf,
}

/// Paths on the standard input: no limit to how many, and names with spaces, stars or
/// accents are only names.
const PATHS: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

impl Git {
    pub fn new(project: impl Into<PathBuf>) -> Self {
        Self { project: project.into() }
    }

    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command.args(["-c", "core.quotepath=off"]).current_dir(&self.project);
        // No lock to refresh the index, no question on a terminal nobody sees, and answers
        // that do not depend on the language.
        command.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // No console flashes over the editor.
            command.creation_flags(0x0800_0000);
        }
        command
    }

    /// Runs git; what it says on the error output is the error.
    fn run(&self, arguments: &[&str], input: Option<&[u8]>) -> anyhow::Result<Vec<u8>> {
        let mut command = self.command();
        // Not always: some commands refuse it (`check-ignore`).
        if arguments.contains(&PATHS[0]) {
            command.arg("--literal-pathspecs");
        }
        command.args(arguments);
        if input.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().context("git cannot be started")?;
        // Written aside: git may answer before it has read everything.
        let writing = child.stdin.take().zip(input).map(|(mut pipe, input)| {
            let input = input.to_vec();
            std::thread::spawn(move || pipe.write_all(&input).ok())
        });
        let output = child.wait_with_output()?;
        if let Some(writing) = writing {
            writing.join().ok();
        }
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            let said = if said.trim().is_empty() { String::from_utf8_lossy(&output.stdout) } else { said };
            bail!("{}", said.trim());
        }
        Ok(output.stdout)
    }

    fn line(&self, arguments: &[&str]) -> Option<String> {
        let said = self.run(arguments, None).ok()?;
        Some(String::from_utf8_lossy(&said).trim().to_owned()).filter(|line| !line.is_empty())
    }

    /// Git LFS is installed.
    pub fn has_lfs(&self) -> bool {
        self.run(&["lfs", "version"], None).is_ok()
    }

    /// Everything about the project now. It takes from some milliseconds to seconds.
    pub fn state(&self) -> GitState {
        let place = match self.run(&["rev-parse", "--show-prefix"], None) {
            Ok(place) => String::from_utf8_lossy(&place).trim_end_matches(['\r', '\n']).to_owned(),
            Err(error) => {
                let error = format!("{error:#}");
                return if error.contains("not a git repository") {
                    GitState::NoRepository
                } else if self.run(&["--version"], None).is_err() {
                    GitState::NoGit
                } else {
                    GitState::Failed { error }
                };
            }
        };
        match self.status(&place) {
            Ok(status) => GitState::Repository(status),
            Err(error) => GitState::Failed { error: format!("{error:#}") },
        }
    }

    /// `place`: the folder of the project in its repository (`games/one/`).
    fn status(&self, place: &str) -> anyhow::Result<Status> {
        let said = self.run(&["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=all", "--", "."], None)?;
        let mut status = parse(&String::from_utf8_lossy(&said), place);
        for file in &mut status.files {
            file.size = std::fs::metadata(self.project.join(&file.path)).map_or(0, |data| data.len());
        }
        let big: Vec<&str> = status.files.iter().filter(|file| file.size >= BIG_FILE).map(|file| file.path.as_str()).collect();
        if !big.is_empty() {
            let filters = self.attributes(&["filter"], &big)?;
            for file in &mut status.files {
                file.too_big = file.size >= BIG_FILE && filters.get(&(file.path.clone(), "filter".to_owned())).is_none_or(|filter| filter != "lfs");
            }
        }
        if !status.empty && self.line(&["remote"]).is_some() {
            status.not_pushed = self.line(&["rev-list", "--count", "HEAD", "--not", "--remotes"]).and_then(|count| count.parse().ok());
        }
        status.merging = self.folder().is_some_and(|folder| folder.join("MERGE_HEAD").exists());
        Ok(status)
    }

    /// Where git keeps its things, for this checkout.
    pub fn folder(&self) -> Option<PathBuf> {
        self.line(&["rev-parse", "--absolute-git-dir"]).map(PathBuf::from)
    }

    /// Changes when something was committed, added or checked out, whoever did it. `folder`
    /// from [`Self::folder`]. It costs next to nothing.
    pub fn signature(folder: &Path) -> Vec<Option<(SystemTime, u64)>> {
        ["index", "HEAD", "logs/HEAD", "MERGE_HEAD", "FETCH_HEAD", "packed-refs"]
            .iter()
            .map(|file| std::fs::metadata(folder.join(file)).ok().and_then(|data| Some((data.modified().ok()?, data.len()))))
            .collect()
    }

    /// The attributes of some files: `(path, attribute)` → value.
    fn attributes(&self, names: &[&str], paths: &[&str]) -> anyhow::Result<BTreeMap<(String, String), String>> {
        let mut arguments = vec!["check-attr", "-z", "--stdin"];
        arguments.extend(names);
        let said = self.run(&arguments, Some(&nul(paths.iter().copied())))?;
        let said = String::from_utf8_lossy(&said).into_owned();
        let words: Vec<&str> = said.split('\0').collect();
        Ok(words.chunks_exact(3).map(|word| ((word[0].to_owned(), word[1].to_owned()), word[2].to_owned())).collect())
    }

    /// The name and the email git signs the commits with; `None` for what is missing.
    pub fn identity(&self) -> (Option<String>, Option<String>) {
        (self.line(&["config", "user.name"]), self.line(&["config", "user.email"]))
    }

    /// Says who commits, in the settings of git of this user: it is asked once.
    pub fn set_identity(&self, name: &str, email: &str) -> anyhow::Result<()> {
        let (name, email) = (name.trim(), email.trim());
        if name.is_empty() || !email.contains('@') {
            bail!("a name and an email are needed");
        }
        self.run(&["config", "--global", "user.name", name], None)?;
        self.run(&["config", "--global", "user.email", email], None)?;
        Ok(())
    }

    /// Makes a repository of the project, with the two files of git.
    pub fn start(&self) -> anyhow::Result<()> {
        // Its own hooks and default branch, if the user chose one.
        let branch = self.line(&["config", "init.defaultBranch"]).unwrap_or_else(|| "main".to_owned());
        self.run(&["init", "-b", &branch], None)?;
        for suggestion in self.suggestions()? {
            self.add_lines(&suggestion)?;
        }
        Ok(())
    }

    /// Commits these files of the project as they are on the disk, and nothing else, even if
    /// other things were added in a terminal. Returns the short name of the commit.
    pub fn commit(&self, message: &str, paths: &[String]) -> anyhow::Result<String> {
        let message = message.trim();
        if message.is_empty() {
            bail!("the commit needs a message");
        }
        let GitState::Repository(status) = self.state() else { bail!("the project is not in a git repository") };
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let files: Vec<&ChangedFile> = status.files.iter().filter(|file| wanted.contains(file.path.as_str())).collect();
        if files.is_empty() {
            bail!("there is nothing to commit");
        }
        // Both names of a renamed file: where it was is a deletion.
        let names = || files.iter().flat_map(|file| [Some(file.path.as_str()), file.from.as_deref()]).flatten();
        if status.merging {
            // A merge is committed whole.
            if status.files.iter().any(|file| file.change == Change::Conflict && !wanted.contains(file.path.as_str())) {
                bail!("a merge is not finished: choose the files in conflict too, once they are as they should be");
            }
            self.run(&["add", "-A", PATHS[0], PATHS[1]], Some(&nul(names())))?;
            self.run(&["commit", "-m", message], None)?;
        } else {
            // Git is told of the new ones without taking them yet: if the commit fails
            // nothing has changed for the others.
            let new = files.iter().filter(|file| file.change == Change::New).map(|file| file.path.as_str());
            if files.iter().any(|file| file.change == Change::New) {
                self.run(&["add", "-N", PATHS[0], PATHS[1]], Some(&nul(new)))?;
            }
            self.run(&["commit", "-m", message, "--only", PATHS[0], PATHS[1]], Some(&nul(names())))?;
        }
        self.line(&["rev-parse", "--short", "HEAD"]).context("the commit was made, but git does not say which one it is")
    }

    /// Takes these files back to how they were committed. The changes are lost. Files git
    /// does not have are left alone, and returned: only the caller can throw them away.
    pub fn discard(&self, paths: &[String]) -> anyhow::Result<Vec<String>> {
        let GitState::Repository(status) = self.state() else { bail!("the project is not in a git repository") };
        let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let files: Vec<&ChangedFile> = status.files.iter().filter(|file| wanted.contains(file.path.as_str())).collect();
        let known: Vec<&str> = files.iter().filter(|file| !matches!(file.change, Change::New | Change::Renamed)).map(|file| file.path.as_str()).collect();
        if !known.is_empty() {
            self.run(&["restore", "--source=HEAD", "--staged", "--worktree", PATHS[0], PATHS[1]], Some(&nul(known)))?;
        }
        let mut new: Vec<String> = files.iter().filter(|file| file.change == Change::New).map(|file| file.path.clone()).collect();
        for file in files.iter().filter(|file| file.change == Change::Renamed) {
            // The old one comes back; the new name is a file git does not have any more.
            let old: Vec<&str> = file.from.as_deref().into_iter().collect();
            self.run(&["restore", "--source=HEAD", "--staged", "--worktree", PATHS[0], PATHS[1]], Some(&nul(old)))?;
            self.run(&["rm", "--cached", "--quiet", "--force", PATHS[0], PATHS[1]], Some(&nul([file.path.as_str()])))?;
            new.push(file.path.clone());
        }
        // Added in a terminal but never committed: git forgets them.
        let added: Vec<&str> = new.iter().map(String::as_str).collect();
        if !added.is_empty() && !status.empty {
            self.run(&["restore", "--source=HEAD", "--staged", PATHS[0], PATHS[1]], Some(&nul(added))).ok();
        }
        Ok(new)
    }

    /// The lines that are missing. It asks git what the files that are there already do, so
    /// a line written another way is not proposed again.
    pub fn suggestions(&self) -> anyhow::Result<Vec<Suggestion>> {
        let mut suggestions = Vec::new();
        // Git answers with an error when nothing is ignored.
        let probes = nul(IGNORED.iter().map(|(_, probe)| *probe));
        let ignored = self.run(&["check-ignore", "--no-index", "-z", "--stdin"], Some(&probes)).unwrap_or_default();
        let ignored = String::from_utf8_lossy(&ignored).into_owned();
        let ignored: HashSet<&str> = ignored.split('\0').collect();
        let lines: Vec<String> = IGNORED.iter().filter(|(_, probe)| !ignored.contains(probe)).map(|(line, _)| (*line).to_owned()).collect();
        if !lines.is_empty() {
            suggestions.push(Suggestion { file: ".gitignore".to_owned(), lines });
        }

        let content = "Content/.oxassets";
        let probes: Vec<String> = LARGE.iter().map(|extension| format!("Content/x.{extension}")).collect();
        let mut asked: Vec<&str> = probes.iter().map(String::as_str).collect();
        asked.push(content);
        let now = self.attributes(&["filter", "text", "merge", "binary"], &asked)?;
        let set = |path: &str, name: &str| now.get(&(path.to_owned(), name.to_owned())).is_some_and(|value| value != "unspecified");
        let mut lines = Vec::new();
        if !set(content, "merge") {
            // One asset per line: both sides of a conflict are kept.
            lines.push(".oxassets merge=union text eol=lf".to_owned());
        }
        if self.has_lfs() {
            // What is in the history as it is stays there: with the filter git would see
            // every one of those files as changed.
            let tracked = self.run(&["ls-files", "-z", "."], None).unwrap_or_default();
            let tracked = String::from_utf8_lossy(&tracked).to_ascii_lowercase();
            let tracked: HashSet<&str> = tracked.split('\0').filter_map(|path| path.rsplit_once('.')).map(|(_, extension)| extension).collect();
            for (extension, probe) in LARGE.iter().zip(&probes) {
                if !set(probe, "filter") && !set(probe, "binary") && !tracked.contains(extension) {
                    lines.push(lfs_line(extension));
                }
            }
        }
        if !lines.is_empty() {
            suggestions.push(Suggestion { file: ".gitattributes".to_owned(), lines });
        }
        Ok(suggestions)
    }

    /// Adds lines at the end of `.gitignore` or `.gitattributes`: what is there stays.
    pub fn add_lines(&self, suggestion: &Suggestion) -> anyhow::Result<()> {
        if !matches!(suggestion.file.as_str(), ".gitignore" | ".gitattributes") {
            bail!("{} is not a file of git", suggestion.file);
        }
        append(&self.project.join(&suggestion.file), &suggestion.lines)?;
        Ok(())
    }
}

fn lfs_line(extension: &str) -> String {
    format!("*.{extension} filter=lfs diff=lfs merge=lfs -text")
}

fn append(file: &Path, lines: &[String]) -> std::io::Result<()> {
    let mut text = std::fs::read_to_string(file).unwrap_or_default();
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    for line in lines {
        if text.lines().any(|existing| existing.trim() == line) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push_str(end);
        }
        text.push_str(line);
        text.push_str(end);
    }
    std::fs::write(file, text)
}

/// Writes `.gitignore` and `.gitattributes` for a new project, that is not in git yet: the
/// large files go in Git LFS if the machine has it. What a template brings stays.
pub fn write_files(project: &Path) -> std::io::Result<()> {
    append(&project.join(".gitignore"), &IGNORED.map(|(line, _)| line.to_owned()))?;
    let mut lines = vec![".oxassets merge=union text eol=lf".to_owned()];
    if Git::new(project).has_lfs() {
        lines.extend(LARGE.iter().map(|extension| lfs_line(extension)));
    }
    append(&project.join(".gitattributes"), &lines)
}

fn nul<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend(path.as_bytes());
        bytes.push(0);
    }
    bytes
}

/// `git status --porcelain=v2 -z --branch`. The paths are from the root of the repository.
fn parse(said: &str, place: &str) -> Status {
    let mut status = Status::default();
    let here = |path: &str| path.strip_prefix(place).map(str::to_owned);
    let mut entries = said.split('\0');
    while let Some(entry) = entries.next() {
        let Some((kind, rest)) = entry.split_once(' ') else { continue };
        // `XY` says how it changed; the path is after a number of fields.
        let field = |count: usize| rest.splitn(count, ' ').last().unwrap_or_default();
        let (change, path, from) = match kind {
            "#" => {
                match rest.split_once(' ') {
                    Some(("branch.oid", id)) => status.empty = id == "(initial)",
                    Some(("branch.head", head)) if head != "(detached)" => status.branch = Some(head.to_owned()),
                    _ => {}
                }
                continue;
            }
            "1" => {
                let how = rest.split(' ').next().unwrap_or_default();
                let change = match how {
                    // Added, perhaps only by name.
                    how if how.starts_with('A') || how == ".A" => Change::New,
                    how if how.contains('D') => Change::Deleted,
                    _ => Change::Changed,
                };
                (change, field(8), None)
            }
            "2" => (Change::Renamed, field(9), entries.next()),
            "u" => (Change::Conflict, field(10), None),
            "?" => (Change::New, rest, None),
            _ => continue,
        };
        let Some(path) = here(path) else { continue };
        let from = from.and_then(here);
        // Renamed from outside of the project, or copied into it: here it is new.
        let change = if change == Change::Renamed && from.is_none() { Change::New } else { change };
        status.files.push(ChangedFile { path, change, from, size: 0, too_big: false });
    }
    status.files.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("oxide-git-{name}-{}", std::process::id()));
            std::fs::remove_dir_all(&folder).ok();
            std::fs::create_dir_all(folder.join("Content")).unwrap();
            Self(folder)
        }

        fn write(&self, path: &str, text: &str) {
            let file = self.0.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.0.join(path)).unwrap()
        }

        /// A repository with its own identity, so the settings of the machine do not matter.
        fn repository(name: &str) -> (Self, Git) {
            let scratch = Self::new(name);
            let git = Git::new(&scratch.0);
            git.run(&["init", "-b", "main"], None).unwrap();
            for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false"), ("core.hooksPath", "none")] {
                git.run(&["config", key, value], None).unwrap();
            }
            (scratch, git)
        }
    }

    fn files(git: &Git) -> Vec<(String, Change)> {
        match git.state() {
            GitState::Repository(status) => status.files.into_iter().map(|file| (file.path, file.change)).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn all(git: &Git) -> Vec<String> {
        files(git).into_iter().map(|(path, _)| path).collect()
    }

    #[test]
    fn the_answer_of_git_is_read() {
        let said = "# branch.oid 1234\0# branch.head main\01 .M N... 100644 100644 100644 a b game/Content/a b.png\0\
                    1 A. N... 0 100644 100644 a b game/new.ox\01 .D N... 100644 100644 0 a b game/gone.ox\0\
                    2 R. N... 100644 100644 100644 a b R100 game/to.ox\0game/from.ox\0\
                    u UU N... 1 2 3 4 a b c game/both.ox\0? game/other.ox\0? elsewhere.txt\0";
        let status = parse(said, "game/");
        assert_eq!((status.branch.as_deref(), status.empty), (Some("main"), false));
        let of = |path: &str| status.files.iter().find(|file| file.path == path).unwrap();
        assert_eq!(status.files.len(), 6, "only the project: {:?}", status.files);
        assert_eq!(of("Content/a b.png").change, Change::Changed);
        assert_eq!(of("new.ox").change, Change::New);
        assert_eq!(of("gone.ox").change, Change::Deleted);
        assert_eq!((of("to.ox").change, of("to.ox").from.as_deref()), (Change::Renamed, Some("from.ox")));
        assert_eq!(of("both.ox").change, Change::Conflict);
        assert_eq!(of("other.ox").change, Change::New);
        assert_eq!(parse("# branch.oid (initial)\0# branch.head (detached)\0", ""), Status { empty: true, ..Default::default() });
    }

    #[test]
    fn only_the_chosen_files_are_committed() {
        let (scratch, git) = Scratch::repository("commit");
        scratch.write("Content/one è [1].ox", "1");
        scratch.write("Content/two.ox", "2");
        assert!(git.state().status().unwrap().empty);
        assert!(git.commit("  ", &all(&git)).is_err(), "no message");
        assert!(git.commit("Nothing", &["missing.ox".to_owned()]).is_err());
        let commit = git.commit("First", &["Content/one è [1].ox".to_owned()]).unwrap();
        assert!(commit.len() >= 4);
        assert_eq!(files(&git), [("Content/two.ox".to_owned(), Change::New)]);
        // Something added in a terminal does not enter the commit.
        git.run(&["add", "Content/two.ox"], None).unwrap();
        scratch.write("Content/one è [1].ox", "changed");
        git.commit("Second\n\nWith more \"words\".", &["Content/one è [1].ox".to_owned()]).unwrap();
        assert_eq!(files(&git), [("Content/two.ox".to_owned(), Change::New)]);
        git.commit("Third", &all(&git)).unwrap();
        // Renamed and deleted ones.
        std::fs::rename(scratch.0.join("Content/two.ox"), scratch.0.join("Content/three.ox")).unwrap();
        std::fs::remove_file(scratch.0.join("Content/one è [1].ox")).unwrap();
        git.commit("Fourth", &all(&git)).unwrap();
        assert!(files(&git).is_empty());
        assert_eq!(git.state().status().unwrap().not_pushed, None, "there is nowhere to push");
    }

    #[test]
    fn a_project_inside_a_repository_sees_only_itself() {
        let (scratch, git) = Scratch::repository("inside");
        scratch.write("games/one/Content/a.ox", "a");
        scratch.write("games/two/b.ox", "b");
        let one = Git::new(scratch.0.join("games/one"));
        assert_eq!(all(&one), ["Content/a.ox"]);
        one.commit("One", &all(&one)).unwrap();
        assert_eq!(all(&git), ["games/two/b.ox"]);
    }

    #[test]
    fn changes_are_discarded_and_new_files_are_left_to_the_caller() {
        let (scratch, git) = Scratch::repository("discard");
        for (path, text) in [("a.ox", "a"), ("b.ox", "a long enough text to be recognised when it is renamed"), ("c.ox", "c")] {
            scratch.write(path, text);
        }
        git.commit("First", &all(&git)).unwrap();
        scratch.write("a.ox", "changed");
        std::fs::remove_file(scratch.0.join("c.ox")).unwrap();
        git.run(&["mv", "b.ox", "moved.ox"], None).unwrap();
        scratch.write("new.ox", "new");
        assert_eq!(files(&git).iter().map(|(_, change)| *change).collect::<Vec<_>>(), [Change::Changed, Change::Deleted, Change::Renamed, Change::New]);
        let mut left = git.discard(&all(&git)).unwrap();
        left.sort();
        assert_eq!(left, ["moved.ox", "new.ox"]);
        assert_eq!((scratch.read("a.ox").as_str(), scratch.read("c.ox").as_str()), ("a", "c"));
        assert!(scratch.read("b.ox").starts_with("a long"));
        assert_eq!(all(&git), ["moved.ox", "new.ox"]);
        assert_eq!(scratch.read("new.ox"), "new");
    }

    #[test]
    fn a_merge_is_committed_whole() {
        let (scratch, git) = Scratch::repository("merge");
        scratch.write("a.ox", "start\n");
        scratch.write("b.ox", "b");
        git.commit("First", &all(&git)).unwrap();
        git.run(&["checkout", "-b", "other"], None).unwrap();
        scratch.write("a.ox", "theirs\n");
        git.commit("Theirs", &all(&git)).unwrap();
        git.run(&["checkout", "main"], None).unwrap();
        scratch.write("a.ox", "ours\n");
        git.commit("Ours", &all(&git)).unwrap();
        assert!(git.run(&["merge", "other"], None).is_err());
        assert_eq!(files(&git), [("a.ox".to_owned(), Change::Conflict)]);
        scratch.write("b.ox", "changed");
        assert!(git.commit("Half", &["b.ox".to_owned()]).is_err());
        scratch.write("a.ox", "both\n");
        git.commit("Merge", &all(&git)).unwrap();
        assert!(files(&git).is_empty() && !git.state().status().unwrap().merging);
    }

    #[test]
    fn commits_that_were_not_pushed_are_counted() {
        let (scratch, git) = Scratch::repository("push");
        let other = Scratch::new("push-other");
        Git::new(&other.0).run(&["init", "--bare"], None).unwrap();
        git.run(&["remote", "add", "origin", &other.0.to_string_lossy()], None).unwrap();
        scratch.write("a.ox", "a");
        git.commit("First", &all(&git)).unwrap();
        assert_eq!(git.state().status().unwrap().not_pushed, Some(1));
        git.run(&["push", "origin", "main"], None).unwrap();
        assert_eq!(git.state().status().unwrap().not_pushed, Some(0));
    }

    #[test]
    fn only_the_missing_lines_are_suggested() {
        let (scratch, git) = Scratch::repository("suggest");
        scratch.write(".gitignore", "# mine\r\ntarget/\r\nSaved/");
        scratch.write(".gitattributes", "*.png binary\n");
        scratch.write("Content/a.wav", "in the history as it is");
        git.commit("First", &all(&git)).unwrap();
        let suggestions = git.suggestions().unwrap();
        assert_eq!(suggestions[0], Suggestion { file: ".gitignore".into(), lines: vec!["/.oxide/".into(), "/Build/".into(), "*.pdb".into()] });
        let attributes = &suggestions[1].lines;
        assert!(attributes[0].starts_with(".oxassets"), "{attributes:?}");
        assert!(!attributes.iter().any(|line| line.starts_with("*.png") || line.starts_with("*.wav")), "{attributes:?}");
        assert_eq!(attributes.iter().any(|line| line.starts_with("*.glb filter=lfs")), git.has_lfs());
        for suggestion in &suggestions {
            git.add_lines(suggestion).unwrap();
        }
        assert_eq!(git.suggestions().unwrap(), []);
        assert_eq!(scratch.read(".gitignore"), "# mine\r\ntarget/\r\nSaved/\r\n/.oxide/\r\n/Build/\r\n*.pdb\r\n");
        assert!(git.add_lines(&Suggestion { file: "../other".into(), lines: vec![] }).is_err());
    }

    #[test]
    fn a_folder_without_git_becomes_a_repository() {
        let scratch = Scratch::new("start");
        let git = Git::new(&scratch.0);
        // The folder of the tests may be in a repository of the machine.
        if git.state() != GitState::NoRepository {
            return;
        }
        write_files(&scratch.0).unwrap();
        git.start().unwrap();
        let folder = git.folder().unwrap();
        let before = Git::signature(&folder);
        assert_eq!(git.suggestions().unwrap(), [], "a new project has everything");
        assert_eq!(all(&git), [".gitattributes", ".gitignore"]);
        git.run(&["add", ".gitignore"], None).unwrap();
        assert_ne!(Git::signature(&folder), before);
    }
}
