//! Il livello c'è sempre. Chi usa l'editor non deve sapere che il livello vive
//! in un altro processo: se quello si chiude riparte da solo con la scena
//! com'era, e una compilazione lo sostituisce solo quando è riuscita.
//!
//! L'editor tiene una copia recente della scena: dopo ogni modifica (con un
//! breve ritardo), prima del Play e prima di un cambio di eseguibile. La copia
//! sta anche su disco (`.oxide/recovery/`), per quando a chiudersi è l'editor.

use super::*;
use oxide_protocol::editing::SceneCopy;
use std::path::Path;

/// Dopo l'ultima modifica si aspetta questo tempo prima di copiare la scena.
const COPY_DELAY: Duration = Duration::from_millis(800);
/// Troppi errori in poco tempo: ci si ferma e si mostra il motivo.
const CRASH_WINDOW: Duration = Duration::from_secs(90);
const CRASH_LIMIT: usize = 3;
/// Aprendo un progetto, quanto si aspetta la compilazione prima di mostrare il
/// livello con l'eseguibile dell'ultima volta.
const PREVIOUS_AFTER: Duration = Duration::from_secs(4);
/// Quanto resta un avviso nel viewport.
const NOTICE_TIME: Duration = Duration::from_secs(12);

/// A che punto è il codice del gioco rispetto a ciò che gira.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Code {
    #[default]
    UpToDate,
    /// I sorgenti sono cambiati dopo l'ultima compilazione.
    Changed,
    /// Con la percentuale, quando cargo la dice.
    Compiling(Option<u8>),
    /// Numero di errori (0: cargo non è nemmeno partito).
    Failed(usize),
}

/// Un avviso discreto sopra il viewport.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    /// Il livello è ripartito dopo un errore.
    Reloaded,
    /// L'editor si era chiuso con modifiche non salvate.
    Recovery,
}

/// La scena di un editor chiuso male, sul disco.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    /// Il processo dell'editor che l'ha scritta: se è vivo non è da recuperare.
    editor: u32,
    scene_path: Option<PathBuf>,
    data: String,
}

#[derive(Default)]
pub struct Level {
    pub code: Code,
    /// L'eseguibile che gira: si rilancia quello.
    pub(super) executable: Option<PathBuf>,
    copy: Option<Arc<str>>,
    /// `undo.changes()` della copia.
    copied: Option<u64>,
    last_change: Option<(u64, Instant)>,
    copying: bool,
    /// Cosa era selezionato al Play.
    pub(super) selection: Vec<u64>,
    /// Al prossimo collegamento si rimettono scena, selezione e camera.
    pub(super) restore: bool,
    /// Si sta rimettendo la scena nel livello appena partito.
    restoring: bool,
    /// C'è qualcosa da vedere: scena rimessa e shader compilati.
    shown: bool,
    pub(super) camera: Option<oxide_protocol::editing::CameraPose>,
    crashes: Vec<Instant>,
    notice: Option<(Notice, Instant)>,
    /// Quando cargo ha scritto l'eseguibile che gira.
    built: Option<std::time::SystemTime>,
    /// L'eseguibile dell'ultima volta che il progetto si è aperto.
    previous: Option<PathBuf>,
    last_build_file: Option<PathBuf>,
    compiling_since: Option<Instant>,
    watcher: Option<oxide_devloop::watch::SourceWatcher>,
    found: Option<Saved>,
    /// Il livello aperto l'ultima volta: si riapre appena il gioco è pronto.
    reopen: Option<PathBuf>,
}

impl Session {
    pub fn level(&self) -> &Level {
        &self.level
    }

    /// Il livello si può mostrare. Finché no, al suo posto c'è "Loading level…".
    pub fn level_shown(&self) -> bool {
        self.state.is_connected() && self.level.shown
    }

    /// Un processo nuovo: si aspetta che abbia qualcosa da mostrare.
    pub(super) fn hide_level(&mut self) {
        self.level.shown = false;
        self.level.restoring = false;
    }

    /// `ready`: il gioco ha finito di compilare gli shader. Vero se cambia.
    pub(super) fn show_level(&mut self, ready: bool) -> bool {
        let show = ready && !self.level.shown && !self.level.restoring;
        self.level.shown |= show;
        show
    }

    pub fn notice(&self) -> Option<&Notice> {
        // Il recupero cambia la scena: si propone quando non si gioca.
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

    /// Un progetto nuovo: niente del livello di prima vale ancora.
    pub(super) fn reset_level(&mut self, cx: &mut Context<Self>) {
        let state = ProjectState::global(cx).read(cx);
        let sources = state.current.as_ref().and_then(|open| open.game_dir.as_ref().ok());
        let last = state.root().map(last_build_file);
        self.level = Level {
            watcher: sources.and_then(|dir| oxide_devloop::watch::SourceWatcher::new(dir, &[]).ok()),
            previous: last
                .as_ref()
                .and_then(|file| std::fs::read_to_string(file).ok())
                .map(PathBuf::from)
                .filter(|executable| executable.is_file() && self.game_override.is_none()),
            last_build_file: last,
            // L'ultimo livello aperto, o quello con cui parte il gioco.
            reopen: state
                .root()
                .and_then(|root| std::fs::read_to_string(last_scene_file(root)).ok())
                .map(PathBuf::from)
                .filter(|scene| scene.is_file())
                .or_else(|| {
                    let open = state.current.as_ref()?;
                    Some(open.content_dir().join(state.start_level()?)).filter(|scene| scene.is_file())
                }),
            ..Default::default()
        };
        self.scene_path = None;
        self.look_for_saved_copy(cx);
    }

    // ---- Compilazione -------------------------------------------------------

    pub(super) fn compile_started(&mut self) {
        self.level.code = Code::Compiling(None);
        self.level.compiling_since = Some(Instant::now());
        if let Some(watcher) = &self.level.watcher {
            watcher.pending(Duration::ZERO);
        }
    }

    /// Quando è stato compilato ciò che gira, per non rilanciarlo uguale.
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
                if let Some(file) = &self.level.last_build_file {
                    let _ = std::fs::create_dir_all(file.parent().unwrap_or(file));
                    let _ = std::fs::write(file, built.executable.to_string_lossy().as_bytes());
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
                crate::toasts::Toast::error(tr("Compile failed")).text(error.text.clone()).show_log().show(cx);
                if self.game.is_none() && self.level.previous.is_none() {
                    self.state = GameState::Failed(tr("build failed").to_string());
                }
            }
        }
    }

    /// Aprendo un progetto: l'eseguibile dell'ultima volta, da usare se la
    /// compilazione si fa attendere o non riesce.
    pub(super) fn previous_executable(&mut self) -> Option<PathBuf> {
        let late = self.level.compiling_since.is_some_and(|since| since.elapsed() > PREVIOUS_AFTER);
        if self.game.is_some() || !(late || matches!(self.level.code, Code::Failed(_))) {
            return None;
        }
        // La copia può essere sparita intanto: la compilazione appena finita
        // toglie quelle vecchie quando prepara la sua.
        self.level.previous.take().filter(|executable| executable.is_file())
    }

    /// Passa a un altro eseguibile tenendo la scena.
    pub(super) fn switch_to(&mut self, executable: PathBuf, cx: &mut Context<Self>) {
        if self.game.is_none() {
            return self.launch(executable, cx);
        }
        self.switching = true;
        self.copy_scene(cx, move |this, cx| {
            this.level.restore = true;
            this.launch(executable, cx);
        });
    }

    pub(super) fn set_executable(&mut self, executable: &Path) {
        self.level.executable = Some(executable.to_path_buf());
    }

    /// Da chiamare a ogni giro: copia la scena quando serve, guarda i sorgenti.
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
        if self.state.is_connected() && !self.playing && !self.level.copying {
            let now = self.undo.changes();
            if self.level.copied != Some(now) {
                match self.level.last_change {
                    Some((seen, since)) if seen == now => {
                        if since.elapsed() >= COPY_DELAY {
                            self.copy_scene(cx, |_, _| {});
                        }
                    }
                    _ => self.level.last_change = Some((now, Instant::now())),
                }
            }
        }
        changed
    }

    /// La scena è cambiata senza passare dall'annulla (caricata, o scritta
    /// dalla control API): la copia va rifatta.
    pub fn scene_touched(&mut self) {
        self.level.copied = None;
        self.level.last_change = None;
    }

    /// La scena del livello appena partito è quella che crea il progetto.
    pub(super) fn scene_is_fresh(&mut self) {
        if self.level.copy.is_none() {
            self.level.copied = Some(self.undo.changes());
        }
    }

    /// Copia la scena adesso, se la copia non è già recente; poi `then`
    /// (anche se la copia non riesce: meglio quella di prima che niente).
    pub(super) fn copy_scene(&mut self, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        let changes = self.undo.changes();
        let Some(client) = self.client.clone().filter(|_| self.state.is_connected() && !self.playing) else {
            return then(self, cx);
        };
        if self.level.copied == Some(changes) {
            return then(self, cx);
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
                match result {
                    Ok(copy) => {
                        this.level.copy = Some(copy.data.into());
                        this.level.copied = Some(changes);
                    }
                    Err(err) => {
                        // Si riprova alla prossima modifica, non di continuo.
                        this.level.copied = Some(changes);
                        this.log.editor(super::Level::Warn, trf("The scene could not be copied for recovery: {error}", &[("error", &format!("{err:#}"))]));
                    }
                }
                then(this, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Il processo del livello si è chiuso da solo.
    pub(super) fn level_exited(&mut self, reason: String, clean: bool, cx: &mut Context<Self>) {
        // Uscire dal gioco mentre si gioca (il suo menu "Quit") non è un errore.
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

    /// "Try Again" quando il livello non si può mostrare.
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        match self.level.code {
            Code::Failed(_) | Code::Changed => self.compile(cx),
            _ => self.reload_level(cx),
        }
    }

    /// "Reload Level": il livello riparte con la scena com'è adesso.
    pub fn reload_level(&mut self, cx: &mut Context<Self>) {
        self.level.crashes.clear();
        let Some(executable) = self.level.executable.clone() else {
            return self.compile(cx);
        };
        self.copy_scene(cx, move |this, cx| {
            this.level.restore = true;
            this.launch(executable, cx);
        });
    }

    /// Rimette nel livello appena partito scena, selezione e camera di prima.
    pub(super) fn restore_level(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|_| std::mem::take(&mut self.level.restore)) else {
            self.scene_is_fresh();
            if let Some(scene) = self.level.reopen.take() {
                self.load_scene(scene, cx);
            }
            return;
        };
        // Finché la scena non è tornata non si copia quella appena creata.
        self.level.copied = Some(self.undo.changes());
        let copy = self.level.copy.clone();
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
                        Some(copy) => client.recover_scene(&SceneCopy { data: copy.to_string(), level }).map(|recovered| Some(recovered.entities)),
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
                    // La scena è quella che crea il progetto: gli id di prima non valgono.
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
                    }
                }
                this.refresh_entities(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Comincia il Play: annulla e selezione del livello si mettono da parte.
    pub(super) fn level_parked(&mut self) {
        if !self.playing {
            self.undo.park();
            self.level.selection = std::mem::take(&mut self.selection);
            self.selected = None;
        }
    }

    /// Finito il Play il livello è com'era; `map`: le entità ricreate.
    pub(super) fn level_back(&mut self, map: HashMap<u64, u64>, cx: &mut Context<Self>) {
        self.undo.unpark(&map);
        // La selezione la rimette il gioco: arriva con il prossimo poll.
        self.level.selection.clear();
        self.selection.clear();
        self.selected = None;
        self.details = None;
        self.refresh_entities(cx);
    }

    // ---- Copia su disco -----------------------------------------------------

    /// Il livello aperto è questo file: la prossima volta si riapre.
    pub fn scene_is_file(&mut self, path: PathBuf, cx: &App) {
        if let Some(root) = ProjectState::global(cx).read(cx).root() {
            let file = last_scene_file(root);
            let written = std::fs::create_dir_all(root.join(".oxide")).and_then(|()| std::fs::write(&file, path.to_string_lossy().as_bytes()));
            if let Err(err) = written {
                eprintln!("cannot write {}: {err}", file.display());
            }
        }
        self.level.reopen = None;
        self.scene_path = Some(path);
    }

    /// Una scena nuova non ha ancora un file.
    pub fn scene_is_new(&mut self) {
        self.level.reopen = None;
        self.scene_path = None;
    }

    fn recovery_file(&self, cx: &App) -> Option<PathBuf> {
        Some(ProjectState::global(cx).read(cx).root()?.join(".oxide").join("recovery").join("scene.json"))
    }

    /// La scena è salvata, o le modifiche si sono scartate.
    pub fn forget_saved_copy(&self, cx: &App) {
        if let Some(file) = self.recovery_file(cx)
            && read_saved(&file).is_some_and(|saved| saved.editor == std::process::id() || !process_alive(saved.editor))
        {
            let _ = std::fs::remove_file(file);
        }
    }

    /// All'apertura: c'è la scena di un editor che si è chiuso male?
    pub(super) fn look_for_saved_copy(&mut self, cx: &mut Context<Self>) {
        let saved = self.recovery_file(cx).and_then(|file| read_saved(&file));
        if let Some(saved) = saved.filter(|saved| saved.editor != std::process::id() && !process_alive(saved.editor)) {
            self.level.found = Some(saved);
            self.notify_user(Notice::Recovery);
        }
    }

    /// Il pulsante "Recover" dell'avviso.
    pub fn recover_saved_copy(&mut self, cx: &mut Context<Self>) {
        let Some(saved) = self.level.found.take() else { return };
        self.level.notice = None;
        self.run_brp(
            "Recover",
            cx,
            move |client| {
                let level = saved.scene_path.as_ref().map(|path| path.to_string_lossy().into_owned());
                client.recover_scene(&SceneCopy { data: saved.data, level }).map(|_| saved.scene_path)
            },
            |this, scene_path, cx| {
                match scene_path {
                    Some(path) => this.scene_is_file(path, cx),
                    None => this.scene_path = None,
                }
                this.undo.touch();
                this.scene_touched();
                // Le entità ritrovate restano selezionate nel gioco: anche lì no.
                this.set_selection(Vec::new(), cx);
                this.forget_world(cx);
                cx.notify();
            },
        );
    }
}

fn last_build_file(project: &Path) -> PathBuf {
    project.join(".oxide").join("last_level.txt")
}

fn last_scene_file(project: &Path) -> PathBuf {
    project.join(".oxide").join("last_scene.txt")
}

fn write_saved(file: &Path, saved: &Saved) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Prima di lato: un errore a metà non rovina la copia di prima.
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
    // SAFETY: l'handle è nostro, si usa e si chiude qui.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut code = 0;
        let alive = GetExitCodeProcess(process, &mut code).is_ok() && code == STILL_ACTIVE.0 as u32;
        let _ = CloseHandle(process);
        alive
    }
}
