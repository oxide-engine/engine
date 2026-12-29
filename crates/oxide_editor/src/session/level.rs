//! The level is always there. Whoever uses the editor must not know that the
//! level lives in another process: if that one closes it restarts by itself
//! with the scene as it was, and a build replaces it only when it succeeded.
//!
//! The editor keeps a recent copy of the scene: after every change (with a
//! short delay), before Play and before a change of executable. The copy
//! is also on disk (`.oxide/recovery/`), for when it is the editor that closes.

use super::*;
use crate::local_state::{LocalState, StoredPath};
use oxide_protocol::editing::SceneCopy;
use std::path::Path;

/// After the last change we wait this long before copying the scene.
const COPY_DELAY: Duration = Duration::from_millis(800);
/// After a copy that failed, the next one is tried this much later.
const COPY_AGAIN: Duration = Duration::from_secs(10);
/// A level that restarts and has not given its copy after this long: the choice is offered.
const LATE_COPY: Duration = Duration::from_secs(10);
/// Too many errors in a short time: we stop and show the reason.
const CRASH_WINDOW: Duration = Duration::from_secs(90);
const CRASH_LIMIT: usize = 3;
/// When opening a project, how long we wait for the build before showing the
/// level with the executable of the last time.
const PREVIOUS_AFTER: Duration = Duration::from_secs(4);
/// After files of the open level were written, it is looked at who did it this much later: the
/// game may be about to know that assets have other names.
const DISK_DELAY: Duration = Duration::from_millis(500);
/// How long a notice stays in the viewport.
const NOTICE_TIME: Duration = Duration::from_secs(12);

/// Where the game code stands relative to what is running.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Code {
    #[default]
    UpToDate,
    /// The sources changed after the last build.
    Changed,
    /// With the percentage, when cargo reports it.
    Compiling(Option<u8>),
    /// Number of errors (0: cargo did not even start).
    Failed(usize),
}

/// Another folder for the builds of the games, and a new build with it.
fn choose_build_dir(cx: &mut App) {
    let receiver = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("Build Folder")) });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = receiver.await else { return };
        let Some(folder) = paths.into_iter().next() else { return };
        let _ = cx.update(|cx| match oxide_devloop::cargo::set_shared_build_dir(&folder) {
            Ok(()) => {
                let session = Session::global(cx);
                session.update(cx, |session, cx| session.compile(cx));
            }
            Err(error) => {
                crate::toasts::Toast::error(tr("Cannot use this folder")).text(format!("{error:#}")).show_log().show(cx);
            }
        });
    })
    .detach();
}

/// A discreet notice over the viewport.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// The level restarted after an error.
    Reloaded,
    /// The editor had closed with unsaved changes.
    Recovery,
}

/// The scene of an editor that closed badly, on disk.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    /// The process of the editor that wrote it: if it is alive there is nothing to recover.
    editor: u32,
    scene_path: Option<PathBuf>,
    data: String,
}

#[derive(Default)]
pub struct Level {
    pub code: Code,
    /// Why the last build failed.
    build_error: Option<String>,
    /// The executable that is running: that one is relaunched.
    pub(super) executable: Option<PathBuf>,
    copy: Option<Arc<str>>,
    /// The objects of the actor instances of the copy: undo names them.
    copy_parts: Vec<oxide_protocol::editing::PartInfo>,
    /// `undo.changes()` of the copy.
    copied: Option<u64>,
    last_change: Option<(u64, Instant)>,
    copying: bool,
    /// Files of the open level were written, by this editor or by somebody else.
    written: Option<Instant>,
    /// What was selected at Play.
    pub(super) selection: Vec<u64>,
    /// At the next connection scene, selection and camera are put back.
    pub(super) restore: bool,
    /// The scene is being put back into the level that just started.
    restoring: bool,
    /// There is something to show: scene put back and shaders compiled.
    shown: bool,
    pub(super) camera: Option<oxide_protocol::editing::CameraPose>,
    crashes: Vec<Instant>,
    notice: Option<(Notice, Instant)>,
    /// When cargo wrote the executable that is running.
    built: Option<std::time::SystemTime>,
    /// The executable of the last time the project was opened.
    previous: Option<PathBuf>,
    /// The project whose [`LocalState`] remembers level and executable.
    root: Option<PathBuf>,
    compiling_since: Option<Instant>,
    watcher: Option<oxide_devloop::watch::SourceWatcher>,
    found: Option<Saved>,
    /// The level opened last time: it is reopened as soon as the game is ready.
    reopen: Option<PathBuf>,
}

impl Session {
    pub fn level(&self) -> &Level {
        &self.level
    }

    /// The level can be shown. Until then, "Loading level…" is shown in its place.
    pub fn level_shown(&self) -> bool {
        self.state.is_connected() && self.level.shown
    }

    /// A new process: we wait until it has something to show.
    pub(super) fn hide_level(&mut self) {
        self.level.shown = false;
        self.level.restoring = false;
    }

    /// `ready`: the game has finished compiling the shaders. True if it changes.
    pub(super) fn show_level(&mut self, ready: bool) -> bool {
        let show = ready && !self.level.shown && !self.level.restoring;
        self.level.shown |= show;
        show
    }

    pub fn notice(&self) -> Option<&Notice> {
        // Recovery changes the scene: it is offered when not playing.
        self.level.notice.as_ref().map(|(notice, _)| notice).filter(|notice| !self.playing || **notice != Notice::Recovery)
    }

    pub fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        if let Some((Notice::Recovery, _)) = self.level.notice.take() {
            self.level.found = None;
            self.forget_saved_copy(cx);
        }
        cx.notify();
    }

    fn notify_user(&mut self, notice: Notice) {
        self.level.notice = Some((notice, Instant::now()));
    }

    /// A new project: nothing of the previous level holds any more.
    pub(super) fn reset_level(&mut self, cx: &mut Context<Self>) {
        let state = ProjectState::global(cx).read(cx);
        let sources = state.current.as_ref().and_then(|open| open.game_dir.as_ref().ok());
        let root = state.root().map(Path::to_path_buf);
        let remembered = root.as_deref().map(LocalState::read).unwrap_or_default();
        let resolve = |path: Option<StoredPath>| Some(path?.resolve(root.as_deref()?)).filter(|path| path.is_file());
        self.level = Level {
            watcher: sources.and_then(|dir| oxide_devloop::watch::SourceWatcher::new(dir, &[]).ok()),
            previous: resolve(remembered.last_game_build).filter(|_| self.game_override.is_none()),
            // The last level opened, or the one the game starts with.
            reopen: resolve(remembered.last_level).or_else(|| {
                let open = state.current.as_ref()?;
                Some(open.content_dir().join(state.start_level()?)).filter(|scene| scene.is_file())
            }),
            root,
            ..Default::default()
        };
        self.scene_path = None;
        self.recall_players(cx);
        self.look_for_saved_copy(cx);
    }

    // ---- Build --------------------------------------------------------------

    pub(super) fn compile_started(&mut self) {
        self.level.code = Code::Compiling(None);
        self.level.build_error = None;
        self.level.compiling_since = Some(Instant::now());
        if let Some(watcher) = &self.level.watcher {
            watcher.pending(Duration::ZERO);
        }
    }

    /// Why the last build failed, until the next one.
    pub fn build_error(&self) -> Option<&str> {
        self.level.build_error.as_deref()
    }

    /// The game that runs is older than its code: the sources changed, or the last
    /// build did not work.
    pub fn game_outdated(&self) -> bool {
        self.level.build_error.is_some() || matches!(self.level.code, Code::Changed | Code::Compiling(_))
    }

    /// When what is running was built, to avoid relaunching the same thing.
    pub(super) fn running_build(&self) -> Option<std::time::SystemTime> {
        self.game.as_ref().and(self.level.built)
    }

    pub(super) fn compile_finished(&mut self, result: std::result::Result<Option<Built>, BuildError>, cx: &mut Context<Self>) {
        match result {
            Ok(built) => {
                self.level.code = Code::UpToDate;
                self.level.previous = None;
                self.level.crashes.clear();
                let Some(built) = built else {
                    self.log.editor(super::Level::Info, tr("The code is up to date").to_string());
                    return;
                };
                self.level.built = Some(built.time);
                if let Some(root) = &self.level.root {
                    LocalState::update(root, |state| state.last_game_build = Some(StoredPath::new(root, &built.executable)));
                }
                self.pending_launch = Some(built.executable);
                let imported = ProjectState::global(cx).read(cx).current.as_ref().is_none_or(|open| open.imported);
                if self.game.is_none() && !imported {
                    self.state = GameState::WaitingForAssets;
                    self.loading = Loading::Assets;
                }
            }
            Err(error) => {
                self.level.code = Code::Failed(error.errors);
                self.log.editor(super::Level::Error, trf("Compile failed: {error}", &[("error", &error.text)]));
                let mut toast = crate::toasts::Toast::error(tr("Compile failed")).text(error.text.clone()).show_log();
                if error.build_dir && oxide_devloop::cargo::can_set_shared_build_dir() {
                    toast = toast.action(tr("Choose Another Folder…"), choose_build_dir);
                }
                toast.show(cx);
                self.level.build_error = Some(error.text);
                if self.game.is_none() && self.level.previous.is_none() {
                    self.state = GameState::Failed(tr("build failed").to_string());
                }
            }
        }
    }

    /// When opening a project: the executable of the last time, to use if the
    /// build is slow or fails.
    pub(super) fn previous_executable(&mut self) -> Option<PathBuf> {
        let late = self.level.compiling_since.is_some_and(|since| since.elapsed() > PREVIOUS_AFTER);
        if self.game.is_some() || !(late || matches!(self.level.code, Code::Failed(_))) {
            return None;
        }
        // The copy may have disappeared meanwhile: the build that just finished
        // removes the old ones when it prepares its own.
        self.level.previous.take().filter(|executable| executable.is_file())
    }

    /// Switches to another executable, keeping the scene.
    pub(super) fn switch_to(&mut self, executable: PathBuf, cx: &mut Context<Self>) {
        if self.game.is_none() {
            return self.launch(executable, cx);
        }
        self.switching = true;
        self.relaunch(executable, cx);
    }

    /// Starts the level again with the scene as it is now. With changes that are not saved
    /// and no copy of them, the level that has them stays: whoever wants to lose them says so.
    fn relaunch(&mut self, executable: PathBuf, cx: &mut Context<Self>) {
        // One that is late: it may be loading, or it may never answer. Whoever cannot wait
        // is given the choice.
        if self.has_unsaved_changes() && self.state.is_connected() {
            let (generation, changes, executable) = (self.generation, self.undo.changes(), executable.clone());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LATE_COPY).await;
                this.update(cx, |this, cx| {
                    if this.generation == generation && this.level.copying && this.level.copied != Some(changes) {
                        this.offer_restart(tr("The level is taking long to answer"), executable, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        self.copy_scene(cx, move |this, copied, cx| {
            if !copied && this.has_unsaved_changes() {
                this.switching = false;
                this.log.editor(super::Level::Error, tr("The level was not restarted: its changes are not saved and could not be copied").to_string());
                this.offer_restart(tr("The level was not restarted"), executable, cx);
                return cx.notify();
            }
            this.level.restore = true;
            this.launch(executable, cx);
        });
    }

    /// The level goes on; "Restart Anyway" loses what is not saved.
    fn offer_restart(&mut self, title: gpui::SharedString, executable: PathBuf, cx: &mut Context<Self>) {
        let generation = self.generation;
        crate::toasts::Toast::warning(title)
            .text(tr("It has changes that are not saved. Save the level and try again, or restart it without them."))
            .action(tr("Restart Anyway"), move |cx| {
                let executable = executable.clone();
                Session::global(cx).update(cx, |this, cx| {
                    // The level has restarted since: what it has now was not in the question.
                    if this.generation != generation {
                        return this.relaunch(executable, cx);
                    }
                    this.level.restore = true;
                    this.launch(executable, cx);
                });
            })
            .show_log()
            .show(cx);
    }

    pub(super) fn set_executable(&mut self, executable: &Path) {
        self.level.executable = Some(executable.to_path_buf());
    }

    /// To be called on every tick: copies the scene when needed, watches the sources.
    pub(super) fn keep_level(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if let Some((Notice::Reloaded, since)) = self.level.notice
            && since.elapsed() > NOTICE_TIME
        {
            self.level.notice = None;
            changed = true;
        }
        let sources_changed = self.level.watcher.as_ref().is_some_and(|watcher| !watcher.pending(Duration::ZERO).is_empty());
        if sources_changed && matches!(self.level.code, Code::UpToDate | Code::Failed(_)) {
            self.level.code = Code::Changed;
            changed = true;
        }
        let ready = self.state.is_connected() && !self.playing && !self.level.copying && !self.level.restoring;
        if ready && !self.is_reloading() && !self.is_building() && self.level.written.is_some_and(|since| since.elapsed() >= DISK_DELAY) {
            self.level.written = None;
            self.look_at_disk(cx);
        }
        if ready {
            let now = self.undo.changes();
            if self.level.copied != Some(now) {
                match self.level.last_change {
                    Some((seen, since)) if seen == now => {
                        if since.elapsed() >= COPY_DELAY {
                            self.copy_scene(cx, |_, _, _| {});
                        }
                    }
                    _ => self.level.last_change = Some((now, Instant::now())),
                }
            }
        }
        changed
    }

    /// Files of the open level were written: it is looked at who did it.
    pub fn level_was_written(&mut self) {
        self.level.written = Some(Instant::now());
    }

    /// Somebody else may have changed the open level: git, another program. The level is then
    /// as it is on disk, with what was changed here and not saved: of a large world, that is
    /// the tiles with changes.
    fn look_at_disk(&mut self, cx: &mut Context<Self>) {
        if self.scene_path.is_none() {
            return;
        }
        self.run_brp("Looking at the level on disk", cx, |client| client.level_on_disk(), |this, on_disk, cx| {
            let Some(path) = this.scene_path.clone().filter(|_| !on_disk.changed.is_empty()) else { return };
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            if !path.is_file() {
                return;
            }
            this.log.editor(super::Level::Info, trf("{name} was changed by another program: {count} files", &[("name", &name), ("count", &on_disk.changed.len())]));
            let title = tr("The level was changed by another program");
            if !this.has_unsaved_changes() {
                crate::toasts::Toast::info(title).text(trf("{name} is open again as it is now.", &[("name", &name)])).show(cx);
                this.load_scene(path, cx);
            } else if on_disk.large_world {
                this.scene_touched();
                this.copy_scene(cx, move |this, copied, cx| {
                    if !copied {
                        return;
                    }
                    crate::toasts::Toast::info(title).text(trf("{name} is as it is now, with the changes you made here and did not save.", &[("name", &name)])).show(cx);
                    this.level.restore = true;
                    this.restore_level(cx);
                });
            } else {
                crate::toasts::Toast::warning(title)
                    .text(trf("{name} has changes here that are not saved. Saving puts this one in place of the other.", &[("name", &name)]))
                    .action(tr("Open the Other"), move |cx| {
                        let path = path.clone();
                        Session::global(cx).update(cx, |session, cx| session.load_scene(path, cx));
                    })
                    .show(cx);
            }
            cx.notify();
        });
    }

    /// The scene changed without going through undo (loaded, or written
    /// by the control API): the copy must be redone.
    pub fn scene_touched(&mut self) {
        self.level.copied = None;
        self.level.last_change = None;
    }

    /// The scene of the level that just started is the one the project creates.
    pub(super) fn scene_is_fresh(&mut self) {
        if self.level.copy.is_none() {
            self.level.copied = Some(self.undo.changes());
        }
    }

    /// Copies the scene now, if the copy is not already recent; then `then`, told
    /// `false` if it could not be copied. Without a level to ask (it is closed, or playing: it
    /// was copied before Play) the copy there is is the last one.
    pub(super) fn copy_scene(&mut self, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static) {
        let changes = self.undo.changes();
        let Some(client) = self.client.clone().filter(|_| self.state.is_connected() && !self.playing) else {
            return then(self, true, cx);
        };
        if self.level.copied == Some(changes) {
            return then(self, true, cx);
        }
        self.level.copying = true;
        let generation = self.generation;
        let unsaved = self.has_unsaved_changes();
        let file = self.recovery_file(cx).filter(|_| unsaved);
        let scene_path = self.scene_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let copy = client.copy_scene()?;
                    if let Some(file) = file {
                        let saved = Saved { editor: std::process::id(), scene_path, data: copy.data.clone() };
                        if let Err(err) = write_saved(&file, &saved) {
                            eprintln!("cannot write {}: {err:#}", file.display());
                        }
                    }
                    anyhow::Ok(copy)
                })
                .await;
            this.update(cx, |this, cx| {
                this.level.copying = false;
                if this.generation != generation {
                    return;
                }
                let copied = result.is_ok();
                match result {
                    Ok(copy) => {
                        this.level.copy = Some(copy.data.into());
                        this.level.copy_parts = copy.parts;
                        this.level.copied = Some(changes);
                    }
                    // Nothing to lose: the level is the one in the file, which is read again.
                    Err(_) if !this.has_unsaved_changes() => this.level.copy = None,
                    Err(err) => {
                        this.log.editor(super::Level::Warn, trf("The scene could not be copied for recovery: {error}", &[("error", &format!("{err:#}"))]));
                    }
                }
                if !copied {
                    // Tried again a little later, not at every tick.
                    this.level.last_change = Some((changes, Instant::now() + COPY_AGAIN));
                }
                then(this, copied, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The level's process closed by itself.
    pub(super) fn level_exited(&mut self, reason: String, clean: bool, cx: &mut Context<Self>) {
        // Quitting the game while playing (its "Quit" menu) is not an error.
        let clean = clean && self.playing;
        self.drop_process();
        self.log.editor(super::Level::Warn, trf("The game process exited ({reason})", &[("reason", &reason)]));
        let now = Instant::now();
        self.level.crashes.retain(|crash| now - *crash < CRASH_WINDOW);
        if !clean {
            self.level.crashes.push(now);
        }
        self.level.notice = None;
        let executable = self.level.executable.clone();
        match executable {
            Some(executable) if self.level.crashes.len() < CRASH_LIMIT => {
                if !clean {
                    self.notify_user(Notice::Reloaded);
                }
                self.level.restore = true;
                self.launch(executable, cx);
            }
            _ => self.state = GameState::Exited(reason),
        }
    }

    /// "Try Again" when the level cannot be shown.
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        match self.level.code {
            Code::Failed(_) | Code::Changed => self.compile(cx),
            _ => self.reload_level(cx),
        }
    }

    /// "Reload Level": the level restarts with the scene as it is now.
    pub fn reload_level(&mut self, cx: &mut Context<Self>) {
        self.level.crashes.clear();
        let Some(executable) = self.level.executable.clone() else {
            return self.compile(cx);
        };
        self.relaunch(executable, cx);
    }

    /// Puts the previous scene, selection and camera back into the level that just started.
    pub(super) fn restore_level(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| std::mem::take(&mut self.level.restore)) else {
            self.scene_is_fresh();
            if let Some(scene) = self.level.reopen.take() {
                self.load_scene(scene, cx);
            }
            return;
        };
        // Until the scene is back, the one just created is not copied.
        self.level.copied = Some(self.undo.changes());
        let copy = self.level.copy.clone();
        let parts = self.level.copy_parts.clone();
        let level = self.scene_path.as_ref().map(|path| path.to_string_lossy().into_owned());
        let camera = self.level.camera.clone();
        let selection = std::mem::take(&mut self.selection);
        self.selected = None;
        let generation = self.generation;
        self.level.restoring = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(camera) = camera {
                        client.set_editor_camera(&camera)?;
                    }
                    match copy {
                        Some(copy) => client.recover_scene(&SceneCopy { data: copy.to_string(), level, parts }).map(|recovered| Some(recovered.entities)),
                        None => Ok(None),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.level.restoring = false;
                match result {
                    Ok(Some(entities)) => {
                        let map: HashMap<u64, u64> = entities.into_iter().collect();
                        this.undo.remap(&map);
                        this.level.copied = None;
                        this.set_selection(selection.iter().filter_map(|old| map.get(old).copied()).collect(), cx);
                    }
                    // The scene is the one the project creates: the previous ids no longer apply.
                    Ok(None) => {
                        this.undo.clear();
                        this.scene_is_fresh();
                        if let Some(scene) = this.level.reopen.take().or_else(|| this.scene_path.clone()) {
                            this.load_scene(scene, cx);
                        }
                    }
                    Err(err) => {
                        this.undo.clear();
                        this.log.editor(super::Level::Error, trf("The scene could not be recovered: {error}", &[("error", &format!("{err:#}"))]));
                        // At least as it was saved.
                        if let Some(scene) = this.scene_path.clone() {
                            this.load_scene(scene, cx);
                        }
                    }
                }
                this.refresh_entities(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Play begins: the level's undo and selection are set aside.
    pub(super) fn level_parked(&mut self) {
        if !self.playing {
            self.undo.park();
            self.level.selection = std::mem::take(&mut self.selection);
            self.selected = None;
        }
    }

    /// When Play is over the level is as it was; `map`: the recreated entities.
    pub(super) fn level_back(&mut self, map: HashMap<u64, u64>, cx: &mut Context<Self>) {
        self.undo.unpark(&map);
        // The game puts the selection back: it arrives with the next poll.
        self.level.selection.clear();
        self.selection.clear();
        self.selected = None;
        self.details = None;
        self.refresh_entities(cx);
    }

    // ---- Copy on disk -------------------------------------------------------

    /// The open level is this file: next time it is reopened.
    pub fn scene_is_file(&mut self, path: PathBuf, cx: &App) {
        if let Some(root) = ProjectState::global(cx).read(cx).root() {
            LocalState::update(root, |state| state.last_level = Some(StoredPath::new(root, &path)));
        }
        self.level.reopen = None;
        self.scene_path = Some(path);
    }

    /// A new scene does not have a file yet.
    pub fn scene_is_new(&mut self) {
        self.level.reopen = None;
        self.scene_path = None;
    }

    fn recovery_file(&self, cx: &App) -> Option<PathBuf> {
        Some(ProjectState::global(cx).read(cx).root()?.join(".oxide").join("recovery").join("scene.json"))
    }

    /// The scene is saved, or the changes were discarded.
    pub fn forget_saved_copy(&self, cx: &App) {
        if let Some(file) = self.recovery_file(cx)
            && read_saved(&file).is_some_and(|saved| saved.editor == std::process::id() || !process_alive(saved.editor))
        {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Renamed assets: the scene put back after a restart names the new paths.
    pub(super) fn copy_follows_moves(&mut self, moved: &[(String, String)]) {
        let Some(copy) = self.level.copy.as_ref() else { return };
        let followed = follow_moves_in_copy(copy, moved);
        if followed == **copy {
            return;
        }
        self.level.copy = Some(followed.into());
        // The one on disk is written again with the next copy.
        self.level.copied = None;
    }

    /// On opening: is there the scene of an editor that closed badly?
    pub(super) fn look_for_saved_copy(&mut self, cx: &mut Context<Self>) {
        let saved = self.recovery_file(cx).and_then(|file| read_saved(&file));
        if let Some(saved) = saved.filter(|saved| saved.editor != std::process::id() && !process_alive(saved.editor)) {
            self.level.found = Some(saved);
            self.notify_user(Notice::Recovery);
        }
    }

    /// The notice's "Recover" button.
    pub fn recover_saved_copy(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self.level.found.take() else { return };
        self.level.notice = None;
        self.run_brp(
            "Recover",
            cx,
            move |client| {
                let level = saved.scene_path.as_ref().map(|path| path.to_string_lossy().into_owned());
                client.recover_scene(&SceneCopy { data: saved.data, level, parts: Vec::new() }).map(|_| saved.scene_path)
            },
            |this, scene_path, cx| {
                match scene_path {
                    Some(path) => this.scene_is_file(path, cx),
                    None => this.scene_path = None,
                }
                this.undo.touch();
                this.scene_touched();
                // The recovered entities stay selected in the game: clear it there too.
                this.set_selection(Vec::new(), cx);
                this.forget_world(cx);
                cx.notify();
            },
        );
    }
}

/// The copy of a large world has the text of files in it, with its quotes written as in a
/// string.
fn follow_moves_in_copy(copy: &str, moved: &[(String, String)]) -> String {
    let copy = crate::asset_actions::follow_moves(copy, moved);
    moved.iter().fold(copy, |copy, (from, to)| {
        let (whole, part) = (format!("\\\"{from}\\\""), format!("\\\"{from}#"));
        if !copy.contains(&whole) && !copy.contains(&part) {
            return copy;
        }
        copy.replace(&whole, &format!("\\\"{to}\\\"")).replace(&part, &format!("\\\"{to}#"))
    })
}

fn write_saved(file: &Path, saved: &Saved) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // First to the side: an error halfway does not ruin the previous copy.
    let partial = file.with_extension("tmp");
    std::fs::write(&partial, serde_json::to_vec(saved)?)?;
    std::fs::rename(partial, file)?;
    Ok(())
}

fn read_saved(file: &Path) -> Option<Saved> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

fn process_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is ours, used and closed here.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0;
        let alive = GetExitCodeProcess(process, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(process);
        alive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of a level in one file the copy is its text; of a large world, the texts of its files.
    #[test]
    fn a_copy_names_the_assets_as_they_are_now() {
        let moved = [("models/car.glb".to_owned(), "cars/red.glb".to_owned())];
        let text = r#"(model: "models/car.glb", part: "models/car.glb#Mesh0", other: "models/car.glb2")"#;
        let now = r#"(model: "cars/red.glb", part: "cars/red.glb#Mesh0", other: "models/car.glb2")"#;
        assert_eq!(follow_moves_in_copy(text, &moved), now);
        let files = |text: &str| serde_json::to_string(&serde_json::json!({ "tiles": { "x0_y0": text } })).unwrap();
        assert_eq!(follow_moves_in_copy(&files(text), &moved), files(now));
    }
}
