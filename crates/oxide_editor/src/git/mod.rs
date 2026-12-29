//! Git in the editor (`docs/git.md`): how the project is, for the status bar, the panel over
//! it ([`panel`]), the marks of the Content Browser and the control API ([`control`]).
//!
//! Git is asked on another thread, after the changes the editor sees on the files, when a
//! commit or a checkout was made anywhere, and now and then while the editor is in use; on a
//! project where git takes long, less often. The interface only reads the last answer.

pub mod control;
pub mod panel;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crate::i18n::{tr, trf};
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, Context, Entity, Global, PromptButton, PromptLevel, SharedString, Window};
use oxide_project::git::{Change, Git, GitState, Status, Suggestion};

/// How often it is looked at whether something is to be asked.
const TICK: Duration = Duration::from_millis(500);
/// Changes come many at a time (a save, an import): git is asked when they are over.
const QUIET: Duration = Duration::from_millis(700);
/// Files outside of Content change without the editor knowing (code): asked this often.
const EVERY: Duration = Duration::from_secs(6);
/// Where git is slow it is left alone for this many times what it took: after a file changed,
/// and when nothing did.
const RESTS: (u32, u32) = (3, 20);

/// What the project has to do before the first commit goes well.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Advice {
    /// Lines to add to `.gitignore` and `.gitattributes`.
    pub lines: Vec<Suggestion>,
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Advice {
    pub fn has_identity(&self) -> bool {
        self.name.is_some() && self.email.is_some()
    }
}

/// What git answered.
struct Answer {
    state: GitState,
    folder: Option<PathBuf>,
    advice: Option<Advice>,
    took: Duration,
}

pub struct ProjectGit {
    root: Option<PathBuf>,
    pub state: GitState,
    pub advice: Advice,
    /// By path under Content.
    marks: HashMap<String, Change>,
    /// The folders of Content that hold something not committed, with the most important mark.
    folders: HashMap<String, Change>,
    /// Files the user took out of the next commit.
    pub left_out: HashSet<String>,
    /// The folder of git, and how it was at the last answer.
    folder: Option<PathBuf>,
    signature: Vec<Option<(SystemTime, u64)>>,
    asking: bool,
    asked: Option<Instant>,
    took: Duration,
    /// Something changed at this moment.
    changed: Option<Instant>,
    /// Something was just done here: asked at once, however long git takes.
    now: bool,
    /// The advice is to be asked again too.
    advise: bool,
    /// A commit or something else that changes files is running.
    pub busy: bool,
    /// The panel over the status bar.
    pub open: bool,
    /// When a click outside closed it: the same click on its button must not open it again.
    closed: Option<Instant>,
}

struct GlobalGit(Entity<ProjectGit>);
impl Global for GlobalGit {}

impl ProjectGit {
    pub fn init(cx: &mut App) {
        let git = cx.new(|cx: &mut Context<Self>| {
            cx.observe(&ProjectState::global(cx), |this, _, cx| this.follow_project(cx)).detach();
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                        return;
                    }
                }
            })
            .detach();
            Self {
                root: None,
                state: GitState::Unknown,
                advice: Advice::default(),
                marks: HashMap::new(),
                folders: HashMap::new(),
                left_out: HashSet::new(),
                folder: None,
                signature: Vec::new(),
                asking: false,
                asked: None,
                took: Duration::ZERO,
                changed: None,
                now: false,
                advise: true,
                busy: false,
                open: false,
                closed: None,
            }
        });
        cx.set_global(GlobalGit(git));
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalGit>().0.clone()
    }

    pub fn status(&self) -> Option<&Status> {
        self.state.status()
    }

    /// How an asset differs from the last commit.
    pub fn mark(&self, content_path: &str) -> Option<Change> {
        self.marks.get(content_path).copied()
    }

    /// The assets that are not committed as they are.
    pub fn marked_assets(&self) -> HashSet<String> {
        self.marks.keys().cloned().collect()
    }

    /// Whether a folder of Content holds something not committed.
    pub fn folder_mark(&self, folder: &str) -> Option<Change> {
        self.folders.get(folder).copied()
    }

    /// The project folder, if one is open.
    pub fn git(&self) -> Option<Git> {
        self.root.clone().map(Git::new)
    }

    /// The files of the next commit: all of them, but those left out.
    pub fn chosen(&self) -> Vec<String> {
        self.status().map(|status| status.files.iter().map(|file| file.path.clone()).filter(|path| !self.left_out.contains(path)).collect()).unwrap_or_default()
    }

    fn follow_project(&mut self, cx: &mut Context<Self>) {
        let root = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.project.root.clone());
        if root != self.root {
            self.root = root;
            self.state = GitState::Unknown;
            self.advice = Advice::default();
            self.index();
            self.left_out.clear();
            self.folder = None;
            self.asked = None;
            self.took = Duration::ZERO;
            self.advise = true;
            cx.notify();
        }
        // The project tells when files change on the disk, and when an import is over.
        self.changed = Some(Instant::now());
    }

    /// Asks again soon: something changed.
    pub fn refresh(&mut self, with_advice: bool) {
        self.now = true;
        self.advise |= with_advice;
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        if self.asking || self.busy || matches!(self.state, GitState::NoGit) && !self.open {
            return;
        }
        if let Some(folder) = &self.folder
            && self.changed.is_none()
            && Git::signature(folder) != self.signature
        {
            self.changed = Some(Instant::now());
        }
        let since = self.asked.map(|asked| asked.elapsed());
        let changed = self.changed.is_some_and(|changed| changed.elapsed() >= QUIET) && since.is_some_and(|since| since >= self.took * RESTS.0);
        let old = cx.active_window().is_some() && since.is_some_and(|since| since >= EVERY.max(self.took * RESTS.1));
        if since.is_some() && !(self.now || changed || old) {
            return;
        }
        self.now = false;
        self.asking = true;
        self.asked = Some(Instant::now());
        self.changed = None;
        let advise = std::mem::take(&mut self.advise);
        cx.spawn(async move |this, cx| {
            let asked = root.clone();
            let answer = cx.background_executor().spawn(async move { ask(&Git::new(asked), advise) }).await;
            this.update(cx, |this, cx| {
                this.asking = false;
                if this.root.as_ref() == Some(&root) {
                    this.take(answer, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, answer: Answer, cx: &mut Context<Self>) {
        self.took = answer.took;
        self.signature = answer.folder.as_deref().map(Git::signature).unwrap_or_default();
        self.folder = answer.folder;
        // The files of git changed: perhaps the advice was followed by hand.
        let ours = |state: &GitState| state.status().is_some_and(|status| status.files.iter().any(|file| matches!(file.path.as_str(), ".gitignore" | ".gitattributes")));
        self.advise |= answer.advice.is_none() && ours(&answer.state) != ours(&self.state);
        let mut changed = self.state != answer.state;
        self.state = answer.state;
        if let Some(advice) = answer.advice
            && advice != self.advice
        {
            self.advice = advice;
            changed = true;
        }
        if changed {
            self.index();
            cx.notify();
        }
    }

    /// The marks of the Content Browser, by path.
    fn index(&mut self) {
        self.marks.clear();
        self.folders.clear();
        let files = self.state.status().map(|status| status.files.as_slice()).unwrap_or_default();
        self.left_out.retain(|path| files.iter().any(|file| file.path == *path));
        for file in files {
            let Some(asset) = file.path.strip_prefix("Content/") else { continue };
            // The file next to an asset (the edits of a sound, the heights of a terrain) is
            // part of it.
            let owner = [".oxwave", ".oxbeat"].iter().find_map(|end| asset.strip_suffix(end)).or_else(|| asset.strip_suffix("data").filter(|asset| asset.ends_with(".oxterrain")));
            for path in [Some(asset), owner].into_iter().flatten() {
                let mark = self.marks.entry(path.to_owned()).or_insert(file.change);
                // A new companion of an old asset is a change of the asset.
                if Some(path) == owner && *mark == Change::New && !files.iter().any(|other| other.path.strip_prefix("Content/") == owner) {
                    *mark = Change::Changed;
                }
            }
            // A folder says the most important thing in it.
            let mut folder = project::parent_folder(asset);
            while let Some(path) = folder {
                self.folders.entry(path.to_owned()).and_modify(|mark| *mark = (*mark).min(file.change)).or_insert(file.change);
                folder = project::parent_folder(path);
            }
        }
    }

    pub fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            if open {
                self.refresh(true);
            }
            cx.notify();
        }
    }

    /// The button in the status bar.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let just_closed = self.closed.is_some_and(|at| at.elapsed() < Duration::from_millis(300));
        let open = !self.open && !just_closed;
        self.set_open(open, cx);
    }

    fn close_by_click(&mut self, cx: &mut Context<Self>) {
        self.closed = Some(Instant::now());
        self.set_open(false, cx);
    }

    /// Runs something that changes the repository, then looks at it again. `done` gets what
    /// came out, on the interface thread.
    pub fn work<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(Git) -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T>, &mut Context<Self>) + 'static,
    ) {
        let Some(git) = self.git().filter(|_| !self.busy) else { return };
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work(git) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.refresh(true);
                done(this, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn ask(git: &Git, advise: bool) -> Answer {
    let started = Instant::now();
    let state = git.state();
    let took = started.elapsed();
    let advice = (advise && state.status().is_some()).then(|| {
        let (name, email) = git.identity();
        Advice { lines: git.suggestions().unwrap_or_default(), name, email }
    });
    let folder = state.status().and_then(|_| git.folder());
    Answer { state, folder, advice, took }
}

/// What a mark says, its letter and its colour.
pub fn describe(change: Change) -> (SharedString, &'static str, u32) {
    match change {
        Change::New => (tr("New: not in git yet"), "N", 0x5fd08a),
        Change::Changed => (tr("Changed since the last commit"), "M", 0xe0b040),
        Change::Renamed => (tr("Renamed since the last commit"), "R", 0x6fb8f2),
        Change::Deleted => (tr("Deleted since the last commit"), "D", 0xd8685f),
        Change::Conflict => (tr("In conflict: a merge found two versions of it"), "!", ui::ERROR),
    }
}

/// What a folder holds, in words.
pub fn describe_folder(change: Change) -> SharedString {
    match change {
        Change::Conflict => tr("Holds files in conflict"),
        _ => tr("Holds files that are not committed"),
    }
}

/// `New: not in git yet` for a file; the folder of Content as the user sees it.
pub fn panel_for(files: &[String], cx: &mut App) {
    let files: HashSet<String> = files.iter().cloned().collect();
    ProjectGit::global(cx).update(cx, |git, cx| {
        git.left_out = git.status().map(|status| status.files.iter().map(|file| file.path.clone()).filter(|path| !files.contains(path)).collect()).unwrap_or_default();
        git.set_open(true, cx);
    });
}

/// The files that are not committed at a path of Content: an asset with its companions, or
/// everything in a folder.
pub fn files_at(content_path: &str, is_folder: bool, cx: &App) -> Vec<String> {
    let git = ProjectGit::global(cx).read(cx);
    let companions = if is_folder { Vec::new() } else { oxide_project::companions(content_path) };
    let inside = |path: &str| {
        let Some(asset) = path.strip_prefix("Content/") else { return false };
        if is_folder {
            return content_path.is_empty() || asset.strip_prefix(content_path).is_some_and(|rest| rest.starts_with('/'));
        }
        // A companion can be a folder: the tiles of a large world.
        asset == content_path || companions.iter().any(|companion| asset.strip_prefix(companion.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    };
    git.status().map(|status| status.files.iter().map(|file| file.path.clone()).filter(|path| inside(path)).collect()).unwrap_or_default()
}

/// Unsaved things: what is on the disk is not what one sees.
pub fn unsaved(cx: &App) -> Vec<String> {
    let session = Session::global(cx).read(cx);
    let mut names = Vec::new();
    if session.has_unsaved_changes() {
        names.push(session.scene_path.as_ref().and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())).unwrap_or_else(|| tr("the level").to_string()));
    }
    let workspace = crate::workspace::Workspace::global(cx).read(cx);
    names.extend(workspace.dirty_documents().into_iter().filter_map(|id| workspace.document(id)).map(|document| project::file_name(&document.key()).to_owned()));
    names
}

/// Saves the open level and every asset with changes.
pub fn save_everything(cx: &mut App) {
    let documents: Vec<String> = {
        let workspace = crate::workspace::Workspace::global(cx).read(cx);
        workspace.dirty_documents().into_iter().filter_map(|id| workspace.document(id).map(|document| document.key())).collect()
    };
    for path in documents {
        if let Err(error) = crate::panels::asset_document::save_draft(&path, cx) {
            Toast::error(trf("Cannot save {path}", &[("path", &path)])).text(format!("{error:#}")).show(cx);
        }
    }
    if Session::global(cx).read(cx).has_unsaved_changes() {
        crate::actions::save_scene(|cx| ProjectGit::global(cx).update(cx, |git, _| git.refresh(false)), cx);
    }
}

/// Commits, and says how it went.
pub fn commit(message: String, paths: Vec<String>, done: impl FnOnce(&Result<String>, &mut App) + 'static, cx: &mut App) {
    let count = paths.len();
    let title: String = message.trim().lines().next().unwrap_or_default().to_owned();
    ProjectGit::global(cx).update(cx, |git, cx| {
        git.work(
            cx,
            move |git| git.commit(&message, &paths),
            move |this, result, cx| {
                match &result {
                    Ok(commit) => {
                        this.left_out.clear();
                        Toast::success(if count == 1 { tr("Committed 1 file").to_string() } else { trf("Committed {count} files", &[("count", &count)]) }).text(format!("{commit}  {title}")).show(cx);
                    }
                    Err(error) => {
                        Toast::error(tr("Git did not commit")).text(format!("{error:#}")).show(cx);
                    }
                }
                done(&result, cx);
            },
        );
    });
}

/// Takes files back to the last commit, after the question.
pub fn ask_discard(files: Vec<String>, window: &mut Window, cx: &mut App) {
    if files.is_empty() {
        return;
    }
    const SHOWN: usize = 8;
    let (new, changed): (Vec<String>, Vec<String>) = {
        let git = ProjectGit::global(cx).read(cx);
        let is_new = |path: &String| git.status().is_some_and(|status| status.files.iter().any(|file| file.path == *path && file.change == Change::New));
        files.iter().cloned().partition(is_new)
    };
    let list = |files: &[String]| {
        let mut names = files.iter().take(SHOWN).map(|path| format!("• {path}")).collect::<Vec<_>>().join("\n");
        if files.len() > SHOWN {
            names.push_str(&trf("\n…and {count} more", &[("count", &(files.len() - SHOWN))]));
        }
        names
    };
    let mut detail = Vec::new();
    if !changed.is_empty() {
        detail.push(trf("These go back to the last commit, and what was changed since is lost:\n{files}", &[("files", &list(&changed))]));
    }
    if !new.is_empty() {
        detail.push(trf("These are not in git and go to the Recycle Bin:\n{files}", &[("files", &list(&new))]));
    }
    let answer = window.prompt(
        PromptLevel::Warning,
        &tr("Discard the changes?"),
        Some(&detail.join("\n\n")),
        &[PromptButton::ok(tr("Discard Changes")), PromptButton::cancel(tr("Cancel"))],
        cx,
    );
    cx.spawn(async move |cx| {
        if let Ok(0) = answer.await {
            cx.update(|cx| discard(files, |_, _| {}, cx));
        }
    })
    .detach();
}

/// Takes files back to the last commit; the new ones go to the Recycle Bin.
pub fn discard(files: Vec<String>, done: impl FnOnce(&Result<usize>, &mut App) + 'static, cx: &mut App) {
    // An open document must not write its text over what comes back.
    for asset in files.iter().filter_map(|path| path.strip_prefix("Content/")) {
        crate::panels::asset_document::discard_draft(asset);
    }
    let level = Session::global(cx).read(cx).scene_path.clone();
    let git = ProjectGit::global(cx);
    let root = git.read(cx).root.clone();
    let open_level = level.filter(|level| root.as_ref().is_some_and(|root| files.iter().any(|path| project::is_of_level(&root.join(path), level))));
    git.update(cx, |git, cx| {
        git.work(
            cx,
            move |git| {
                let new = git.discard(&files)?;
                let root = root.context("no project is open")?;
                let new: Vec<PathBuf> = new.iter().map(|path| root.join(path)).filter(|path| path.exists()).collect();
                crate::win32::recycle(&new)?;
                Ok(files.len())
            },
            move |_, result, cx| {
                match &result {
                    Ok(count) => {
                        Toast::success(if *count == 1 { tr("The file is as in the last commit").to_string() } else { trf("{count} files are as in the last commit", &[("count", count)]) }).show(cx);
                        // The level in the viewport is one of them: it is opened again.
                        if let Some(level) = open_level.filter(|level| level.exists()) {
                            Session::global(cx).update(cx, |session, cx| session.load_scene(level, cx));
                        }
                    }
                    Err(error) => {
                        Toast::error(tr("Cannot discard the changes")).text(format!("{error:#}")).show(cx);
                    }
                }
                done(&result, cx);
            },
        );
    });
}

/// Adds the suggested lines to `.gitignore` and `.gitattributes`.
pub fn add_suggested_lines(cx: &mut App) {
    ProjectGit::global(cx).update(cx, |git, cx| {
        let lines = git.advice.lines.clone();
        git.work(
            cx,
            move |git| lines.iter().try_for_each(|suggestion| git.add_lines(suggestion)),
            |this, result, cx| match result {
                Ok(()) => this.advice.lines.clear(),
                Err(error) => {
                    Toast::error(tr("Cannot write the files of git")).text(format!("{error:#}")).show(cx);
                }
            },
        );
    });
}

/// "Start Version Control".
pub fn start(cx: &mut App) {
    ProjectGit::global(cx).update(cx, |git, cx| {
        git.work(
            cx,
            |git| git.start(),
            |_, result, cx| {
                match result {
                    Ok(()) => Toast::success(tr("The project is in git")).text(tr("Write a message and commit: that is the first version you can go back to.")).show(cx),
                    Err(error) => Toast::error(tr("Cannot start version control")).text(format!("{error:#}")).show(cx),
                };
            },
        );
    });
}
